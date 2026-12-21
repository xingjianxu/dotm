#!/usr/bin/env bash
# Run as root in a disposable Arch VM. Simulated ISP uses a separate netns.
set -euo pipefail
umask 077
export LC_ALL=C

fixture=/run/dotm-pppoe-e2e
ppp=ppp@pppoe.service
isp4=dotm-pppoe-e2e-isp4.service
internet=dotm-pppoe-isp
peer=/etc/ppp/peers/pppoe
ppp_link=doe-ppp
veth=doe-wan

snapshot_resolv() {
    stat -c '%F' /etc/resolv.conf
    sha256sum /etc/resolv.conf
}
nm_address() {
    ip -4 -o address show dev doe-nm | grep -F 'inet 198.18.26.1/24 '
}
management_nm() {
    nmcli -g GENERAL.STATE,GENERAL.CONNECTION device show doe-nm
    nm_address
    nmcli -t -f UUID,DEVICE connection show --active | grep -F ":doe-nm"
}
nm_ready() {
    local state
    state=$(nmcli -g GENERAL.STATE,GENERAL.CONNECTION device show doe-nm) || return 1
    [[ $state == $'100 (connected)\ndotm-pppoe-e2e' ]] && nm_address >/dev/null
}
wait_until() {
    local deadline=$((SECONDS + $1))
    shift
    until "$@"; do
        if (( SECONDS >= deadline )); then
            printf 'Timed out waiting for %q ' "$@" >&2
            echo >&2
            return 1
        fi
        sleep 0.25
    done
}
ppp_address() {
    ip -4 -o address show dev "$ppp_link" 2>/dev/null |
        grep -Eq 'inet 192\.0\.2\.2 peer 192\.0\.2\.1(/32)? '
}
ppp_ipv6_link_local() {
    ip -6 -o address show scope link dev "$ppp_link" 2>/dev/null | grep -Fq 'inet6 fe80::'
}
setup() {
    test ! -e "$peer"
    ip netns add "$internet"
    ip -n "$internet" link set lo up
    ip link add "$veth" type veth peer name eth0 netns "$internet"
    ip link set "$veth" up
    ip -n "$internet" link set eth0 up

    # Only the ISP's systemd service sees this private /etc/ppp.
    install -d "$fixture/isp"
    : > "$fixture/isp/options"
    install -D -m 0600 /dev/stdin "$fixture/prior-peer"
    install -D -o root -g root -m 0600 "$fixture/prior-peer" "$peer"
    cp -a -- /etc/resolv.conf "$fixture/original-resolv.conf"
    snapshot_resolv > "$fixture/resolv.before"
    # Keep the VM's networkd-managed SSH interface outside NetworkManager.
    if systemctl is-active --quiet NetworkManager.service; then
        echo 'The disposable VM must start with NetworkManager stopped' >&2
        return 1
    fi
    install -d /run/NetworkManager/conf.d
    cat > /run/NetworkManager/conf.d/95-dotm-pppoe-e2e.conf <<'NM'
[main]
dns=none
rc-manager=unmanaged
[keyfile]
unmanaged-devices=*,except:interface-name:doe-nm
NM
    systemctl start NetworkManager.service
    nmcli connection add type dummy ifname doe-nm con-name dotm-pppoe-e2e \
        connection.autoconnect no ipv4.method manual ipv4.addresses 198.18.26.1/24 \
        ipv4.never-default yes ipv6.method disabled
    nmcli --wait 10 connection up dotm-pppoe-e2e
    wait_until 10 nm_ready
    management_nm > "$fixture/nm.before"
    ip route show table main | grep -v "dev $ppp_link " > "$fixture/management.before"
}
start_isp() {
    local protocol=$1
    shift
    case "$protocol" in
        pap|chap) ;;
        *) return 2 ;;
    esac
    systemctl stop "$isp4" 2>/dev/null || true
    if ! systemctl is-active --quiet "$isp4"; then
        systemctl reset-failed "$isp4" 2>/dev/null || true
    fi
    python -c '
import sys
from pathlib import Path
password = sys.stdin.read().rstrip("\r\n")
escaped = password.replace("\\", "\\\\").replace(chr(34), "\\" + chr(34))
for protocol in ("pap", "chap"):
    path = Path(sys.argv[1], protocol + "-secrets")
    path.write_text(f"dotm-e2e dotm-isp {chr(34)}{escaped}{chr(34)} *\n")
' "$fixture/isp"
    cat > "$fixture/isp/pppoe-server-options" <<EOF
name dotm-isp
require-$protocol
mtu 1492
mru 1492
ipv6 ::1,::2
+ipv6
nodefaultroute
noproxyarp
ifname doe-isp-ppp
hide-password
EOF
    for dns in "$@"; do
        printf 'ms-dns %s\n' "$dns" >> "$fixture/isp/pppoe-server-options"
    done
    local plugin
    plugin=$(pacman -Qlq ppp | grep '/pppoe\.so$')
    systemd-run --quiet --collect --unit="$isp4" \
        -p "NetworkNamespacePath=/run/netns/$internet" \
        -p "BindPaths=$fixture/isp:/etc/ppp" \
        /usr/bin/pppoe-server -F -I eth0 -C dotm-isp -S dotm-lab -L 192.0.2.1 -R 192.0.2.2 \
        -N 1 -O /etc/ppp/pppoe-server-options -k -g "$plugin"
}

expect_dns() {
    local path=$1
    shift
    local prefix=${path##*/}
    for address in "$@"; do
        printf 'nameserver %s\n' "$address"
    done > "$fixture/$prefix.expected"
    system_nameservers() {
        grep '^nameserver ' "$path" | cmp -s "$fixture/$prefix.expected" -
    }
    wait_until 10 system_nameservers
    cat "$path"
}

native_pppd() {
    local instance=${1:-pppoe}
    local unit="ppp@${instance}.service"
    local packaged pid
    packaged=$(sed -n 's/^ExecStart=//p' /usr/lib/systemd/system/ppp@.service)
    [[ -n $packaged ]]
    systemctl show "$unit" -p ExecStart --value | grep -F "argv[]=${packaged//%I/$instance} ;"
    systemctl show "$unit" -p Type --value | grep -Fx notify
    pid=$(systemctl show "$unit" -p MainPID --value)
    [[ $pid =~ ^[1-9][0-9]*$ ]]
    [[ ! -e /etc/ppp/dotm-dns.sh && ! -e /etc/ppp/dotm-ipv6.conf && ! -e /etc/ppp/dotm-mss.nft ]]
    [[ ! -e /etc/systemd/system/dotm-pppoe-dns-input.service ]]
    [[ ! -e /etc/systemd/system/dotm-pppoe-ipv6.service ]]
    [[ ! -e /etc/systemd/system/dotm-pppoe-mss.service ]]
}

configure_openresolv() {
    cp -a /etc/resolvconf.conf "$fixture/resolvconf.before"
    cat > /etc/resolvconf.conf <<CONF
resolv_conf="$fixture/openresolv.conf"
state_dir="$fixture/openresolv"
CONF
}

expect_openresolv() {
    printf 'nameserver %s\n' "$@" > "$fixture/openresolv.expected"
    openresolv_nameservers() {
        resolvconf -l "$ppp_link" | grep '^nameserver ' | cmp -s "$fixture/openresolv.expected" -
    }
    wait_until 10 openresolv_nameservers
    resolvconf -l "$ppp_link"
    grep '^nameserver ' "$fixture/openresolv.conf" | cmp "$fixture/openresolv.expected" -
}

diagnostics() {
    ip -n "$internet" -br address || true
    ip -n "$internet" route show || true
    ip -br address
    ip route show
    ip -6 route show
    # Only simulated passwords appear in this disposable fixture.
    journalctl --no-pager -n 250 -u "$ppp" -u ppp@unicom_pppoe.service -u "$isp4"
}
cleanup() {
    for unit in "$ppp" ppp@unicom_pppoe.service "$isp4"; do
        systemctl stop "$unit" 2>/dev/null || true
    done
    if [[ -f /run/NetworkManager/conf.d/95-dotm-pppoe-e2e.conf ]]; then
        nmcli connection delete dotm-pppoe-e2e 2>/dev/null || true
        systemctl stop NetworkManager.service
        ip link delete doe-nm 2>/dev/null || true
        rm -f /run/NetworkManager/conf.d/95-dotm-pppoe-e2e.conf
    fi
    if [[ -f $fixture/resolv.before ]] && ! snapshot_resolv | cmp -s "$fixture/resolv.before" -; then
        cp -a --remove-destination -- "$fixture/original-resolv.conf" /etc/resolv.conf
    fi
    if [[ -f $fixture/resolvconf.before ]]; then
        cp -a "$fixture/resolvconf.before" /etc/resolvconf.conf
    fi
    ip link delete "$veth" 2>/dev/null || true
    ip netns delete "$internet" 2>/dev/null || true
    rm -rf -- "$fixture"
}

case "$1" in
    setup) setup ;;
    isp) shift; start_isp "$@" ;;
    uplink)
        wait_until 45 ppp_address
        wait_until 10 ping -I "$ppp_link" -w 3 -c 2 192.0.2.1
        ;;
    ipv6-link-local)
        wait_until 15 ppp_ipv6_link_local
        ip -6 -o address show scope link dev "$ppp_link"
        ;;
    ipv6-absent)
        no_ipv6() { ! ppp_ipv6_link_local; }
        wait_until 15 no_ipv6
        ;;
    down)
        link_down() { ! ppp_address; }
        wait_until 15 link_down
        ;;
    snapshot)
        stat -c '%i %y %a' "$peer"
        systemctl show "$ppp" -p InvocationID -p MainPID
        ;;
    routes)
        ip -4 route show default
        ;;
    management)
        snapshot_resolv | cmp "$fixture/resolv.before" -
        management_nm | cmp "$fixture/nm.before" -
        ip route show table main | grep -v "dev $ppp_link " | cmp "$fixture/management.before" -
        ;;
    dns-native-files)
        if command -v resolvconf; then
            echo 'This fixture exercises Arch PPP with the native resolv.conf fallback' >&2
            exit 1
        fi
        sha256sum /etc/ppp/ip-{up,down} /etc/ppp/ip-{up,down}.d/00-dns.sh
        ;;
    dns-system) shift; expect_dns /etc/resolv.conf "$@" ;;
    dns-file)
        shift
        dns_file=/run/dotm-pppoe-dns.conf
        servers=()
        while [[ $# -gt 0 ]]; do
            if [[ $1 == -- ]]; then
                dns_file=$2
                shift 2
                break
            fi
            servers+=("$1")
            shift
        done
        expect_dns "$dns_file" "${servers[@]}"
        stat -c '%U:%G:%a' "$dns_file" | grep -Fx 'root:root:644'
        test ! -e /etc/ppp/resolv.conf
        ;;
    dns-file-absent)
        dns_file=${2:-/run/dotm-pppoe-dns.conf}
        dns_file_gone() { [[ ! -e $dns_file ]]; }
        wait_until 10 dns_file_gone
        ;;
    native-pppd) shift; native_pppd "$@" ;;
    openresolv-setup) configure_openresolv ;;
    openresolv-dns) shift; expect_openresolv "$@" ;;
    openresolv-absent)
        openresolv_unregistered() { [[ -z $(resolvconf -i "$ppp_link" 2>/dev/null) ]]; }
        wait_until 10 openresolv_unregistered
        ;;
    diagnostics) diagnostics ;;
    cleanup) cleanup ;;
    *) exit 2 ;;
esac
