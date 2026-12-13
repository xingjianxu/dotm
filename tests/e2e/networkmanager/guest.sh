#!/usr/bin/env bash
set -euo pipefail
umask 077

fixture=/run/dotm-e2e-networkmanager
keyfiles=/etc/NetworkManager/system-connections
spare=$keyfiles/50-dotm-spare.nmconnection
wifi=$keyfiles/50-dotm-radio.nmconnection
peer_namespace=dotm-nm-peer
dhcp_namespace=dotm-nm-dhcp
wifi_namespace=dotm-nm-ap

management() {
    [[ -s $fixture/management-interfaces ]]
    local interface
    while read -r interface; do
        ip -4 -br address show dev "$interface"
    done < "$fixture/management-interfaces"
    ip -4 route show default
}

setup() {
    # Every link present before setup belongs to the management infrastructure.
    # Restrict NM to the dnm* links created below and preserve the resolver.
    [[ ! -e "$fixture" && ! -e "$spare" && ! -e "$wifi" ]]
    if pacman -Q networkmanager >/dev/null 2>&1; then
        echo 'The test requires a fresh target without NetworkManager' >&2
        return 1
    fi
    systemctl is-active systemd-networkd.service
    install -d -m 0700 "$fixture"
    ip -o link show | awk -F ': ' '$2 != "lo" {split($2, link, "@"); print link[1]}' \
        > "$fixture/management-interfaces"
    install -d -m 0755 /run/NetworkManager/conf.d "$keyfiles"
    cat > /run/NetworkManager/conf.d/99-dotm-e2e-isolation.conf <<'CONF'
[main]
dns=none
rc-manager=unmanaged
no-auto-default=*

[keyfile]
unmanaged-devices=*,except:interface-name:dnm*

[device-dotm-e2e]
match-device=interface-name:dnm*
managed=1
wifi.backend=wpa_supplicant
CONF

    cat > "$spare" <<'CONF'
[connection]
id=dnm-previous-spare
uuid=2916ce16-14c5-4e9c-a458-ecbf53e2b7bf
type=wifi
interface-name=dnmspare
autoconnect=false

[wifi]
ssid=dotm-arch-wifi-retired
mode=infrastructure

[wifi-security]
key-mgmt=wpa-psk
psk=dotm-retired-spare-wifi

[ipv4]
method=auto

[ipv6]
method=disabled
CONF
    cp -p "$spare" "$fixture/spare"
    printf 'older backup kept intact\n' > "$keyfiles/.50-dotm-spare.nmconnection.bak"

    cat > "$wifi" <<'CONF'
[connection]
id=dnm-previous-wifi
uuid=20f53582-3505-4ca1-abbf-29a321f32394
type=wifi
interface-name=dnmwifi
autoconnect=false

[wifi]
ssid=dotm-arch-wifi
mode=infrastructure

[wifi-security]
key-mgmt=wpa-psk
psk=dotm-retired-arch-wifi

[ipv4]
method=disabled

[ipv6]
method=disabled
CONF
    cp -p "$wifi" "$fixture/wifi"
    dotm config set host lab
    dotm key init -i /etc/dotm/age/keys.txt
}

prepare_network() {
    # The guest relinquishes its NAT lease when networkd stops. Cache the
    # packages first, then preserve the existing IPv4 addresses and routes.
    pacman -Sw --needed --noconfirm networkmanager dnsmasq hostapd iw
    pacman -S --needed --noconfirm dnsmasq hostapd iw
    ip -4 address save > "$fixture/management-addresses"
    ip -4 route save table main > "$fixture/management-routes"
    systemctl mask --runtime --now systemd-networkd.socket systemd-networkd.service
    ip -4 address restore < "$fixture/management-addresses"
    ip -4 route restore < "$fixture/management-routes"
    [[ $(systemctl show -P ActiveState systemd-networkd.service) == inactive ]]
    ip netns add "$peer_namespace"
    ip -n "$peer_namespace" link add peerbr type bridge
    ip -n "$peer_namespace" link set lo up
    ip -n "$peer_namespace" link set peerbr up
    for port in a b; do
        ip link add "dnm$port" type veth peer name "peer$port" netns "$peer_namespace"
        ip link set "dnm$port" up
        ip -n "$peer_namespace" link set "peer$port" master peerbr
        ip -n "$peer_namespace" link set "peer$port" up
    done
    ip -n "$peer_namespace" link add link peerbr name peerbr.17 type vlan id 17
    ip -n "$peer_namespace" link set peerbr.17 up
    ip -n "$peer_namespace" address add 10.201.17.1/24 dev peerbr.17
    ip -n "$peer_namespace" -6 address add fd00:201:17::1/64 dev peerbr.17 nodad
    ip -n "$peer_namespace" address add 198.51.100.17/32 dev lo
    ip -n "$peer_namespace" -6 address add 2001:db8:201::17/128 dev lo nodad

    ip netns add "$dhcp_namespace"
    ip link add dnmdhcp type veth peer name dhcp0 netns "$dhcp_namespace"
    ip -n "$dhcp_namespace" link set lo up
    ip -n "$dhcp_namespace" link set dhcp0 up
    ip -n "$dhcp_namespace" address add 10.201.50.1/24 dev dhcp0
    systemd-run --quiet --unit=dotm-e2e-nm-dhcp --property=NetworkNamespacePath=/run/netns/"$dhcp_namespace" \
        /usr/bin/dnsmasq --keep-in-foreground --conf-file=/dev/null --port=0 \
        --interface=dhcp0 --bind-interfaces --dhcp-range=10.201.50.20,10.201.50.25,255.255.255.0,5m \
        --dhcp-leasefile="$fixture/dhcp-leases"

    # stdin contains the raw 64-hex WPA key derived from the test passphrase.
    local psk ap client ap_phy
    read -r psk
    [[ $psk =~ ^[0-9a-f]{64}$ ]]
    [[ ! -d /sys/class/ieee80211 || -z $(ls -A /sys/class/ieee80211) ]]
    modprobe mac80211_hwsim radios=2
    udevadm settle
    mapfile -t radios < <(iw dev | awk '$1 == "Interface" {print $2}' | sort)
    [[ ${#radios[@]} == 2 ]]
    ap=${radios[0]}
    client=${radios[1]}
    ap_phy=$(iw dev "$ap" info | awk '$1 == "wiphy" {print "phy"$2}')
    [[ $ap_phy =~ ^phy[0-9]+$ ]]
    ip netns add "$wifi_namespace"
    iw phy "$ap_phy" set netns name "$wifi_namespace"
    ip -n "$wifi_namespace" link set "$ap" down
    ip link set "$client" down
    ip link set "$client" name dnmwifi
    ip -n "$wifi_namespace" link set "$ap" name ap0
    ip -n "$wifi_namespace" link set lo up
    ip -n "$wifi_namespace" address add 10.201.60.1/24 dev ap0
    cat > "$fixture/hostapd.conf" <<CONF
interface=ap0
driver=nl80211
ctrl_interface=$fixture/hostapd
ssid=dotm-arch-wifi
hw_mode=g
channel=1
wpa=2
wpa_key_mgmt=WPA-PSK
rsn_pairwise=CCMP
wpa_psk=$psk
CONF
    systemd-run --quiet --unit=dotm-e2e-nm-ap --property=NetworkNamespacePath=/run/netns/"$wifi_namespace" \
        /usr/bin/hostapd "$fixture/hostapd.conf"
    for attempt in {1..30}; do
        if ip netns exec "$wifi_namespace" hostapd_cli -p "$fixture/hostapd" -i ap0 status 2>/dev/null |
            grep -Fxq state=ENABLED; then
            return
        fi
        sleep 1
    done
    journalctl -b --no-pager -u dotm-e2e-nm-ap.service >&2
    return 1
}

wait_dhcp() {
    for attempt in {1..45}; do
        if ip -4 -o address show dev dnmdhcp | grep -Eq ' 10\.201\.50\.(20|21|22|23|24|25)/24 ' &&
           ping -n -I dnmdhcp -W 1 -c 1 10.201.50.1; then
            return
        fi
        sleep 1
    done
    ip address show dev dnmdhcp
    nmcli device status
    return 1
}

check_lan() {
    ip -4 -o address show dev dnmbr | grep -F '10.201.17.2/24'
    ip -4 -o address show dev dnmbr | grep -F '10.201.17.3/24'
    for attempt in {1..10}; do
        if ip -6 -o address show dev dnmbr -tentative | grep -Fq 'fd00:201:17::2/64'; then
            break
        fi
        sleep 1
    done
    ip -6 -o address show dev dnmbr -tentative | grep -F 'fd00:201:17::2/64'
    ip -4 route show 198.51.100.17/32 dev dnmbr | grep 'via 10\.201\.17\.1.*metric 175'
    ip -6 route show 2001:db8:201::17/128 dev dnmbr | grep 'via fd00:201:17::1.*metric 176'
    [[ -z $(ip -4 route show default dev dnmbr) ]]
    [[ -z $(ip -6 route show default dev dnmbr) ]]
    nmcli --get-values IP4.DNS device show dnmbr | grep -Fx '10.201.17.1'
    nmcli --escape no --get-values IP6.DNS device show dnmbr | grep -Fx 'fd00:201:17::1'
    ping -n -I dnmbr -w 10 -c 1 198.51.100.17
    ping -n -6 -I dnmbr -w 10 -c 1 2001:db8:201::17
}

failover() {
    local active next
    active=$(cat /sys/class/net/dnmbond/bonding/active_slave)
    case "$active" in
        dnma) next=dnmb ;;
        dnmb) next=dnma ;;
        *) echo "Unexpected active bond port $active" >&2; return 1 ;;
    esac
    ip -n "$peer_namespace" link set "peer${active#dnm}" down
    for attempt in {1..15}; do
        if [[ $(cat /sys/class/net/dnmbond/bonding/active_slave) == "$next" ]] &&
           ping -n -I dnmbr -W 1 -c 1 10.201.17.1; then
            ip -n "$peer_namespace" link set "peer${active#dnm}" up
            return
        fi
        sleep 1
    done
    ip -n "$peer_namespace" link set "peer${active#dnm}" up
    return 1
}

case "$1" in
    setup) setup ;;
    management) management ;;
    prepare-network) prepare_network ;;
    wait-dhcp) wait_dhcp ;;
    check-lan) check_lan ;;
    failover) failover ;;
    *) exit 2 ;;
esac
