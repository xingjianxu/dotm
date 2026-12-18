#!/usr/bin/env bash
# Runs as root only on the disposable router VM.
set -euo pipefail
umask 077
fixture=/run/dotm-router-dns-e2e
lan=dns273-lan
wan=dns273-wan
client=dns273-client
isp=dns273-isp
ppp=dns273-ppp
guard=/etc/dotm-nftables/local-redirect-health
health=dotm-dae-dns-health

wait_for() {
    local deadline=$((SECONDS + $1))
    shift
    until "$@"; do
        (( SECONDS < deadline )) || {
            printf 'Timed out waiting for %s\n' "$*" >&2
            return 1
        }
        sleep 0.2
    done
}

prepare() {
    cp -P -- /etc/resolv.conf "$fixture/resolv.before"
    systemctl is-enabled systemd-resolved.service > "$fixture/resolved-enabled.before" || true
    systemd-run --quiet --collect --wait --pipe --unit=dns273-networkd-takeover \
        /usr/bin/bash "$fixture/guest.sh" freeze-networkd
    install -d /run/NetworkManager/conf.d
    printf '[keyfile]\nunmanaged-devices=*,except:interface-name:%s\n' "$lan" \
        > /run/NetworkManager/conf.d/20-dotm-router-dns-e2e.conf
    for ns in "$client" "$isp"; do
        ip netns add "$ns"
        ip -n "$ns" link set lo up
    done
    ip link add "$lan" type veth peer name eth0 netns "$client"
    ip link add "$wan" type veth peer name eth0 netns "$isp"
    ip link set "$lan" up
    ip link set "$wan" up
    ip addr add 10.73.0.1/24 dev "$lan"
    ip -n "$client" link set eth0 address 04:7c:16:b5:3f:1f
    ip -n "$client" link set eth0 up
    ip -n "$client" addr add 10.73.0.10/24 dev eth0
    ip -n "$client" route add default via 10.73.0.1
    ip -n "$isp" link set eth0 up
    for address in 53 54 55; do
        ip -n "$isp" addr add "192.0.2.$address/32" dev lo
    done
    install -d "$fixture/ppp"
    : > "$fixture/ppp/options"
    printf '%s\n' 'fixture dns273-isp dotm-273-test-only *' > "$fixture/ppp/pap-secrets"
    systemd-run --quiet --collect --unit=dns273-upstream \
        -p "NetworkNamespacePath=/run/netns/$isp" \
        /usr/bin/python "$fixture/fixture.py" isp
}

recover_device_sandbox() {
    local unit=$1 since=$2 report
    case "$unit" in dnsmasq.service|systemd-resolved.service) ;; *) return 2 ;; esac
    local dropin="/run/systemd/system/$unit.d/99-dns273-lab-kernel.conf"
    test ! -e "$dropin"
    report=$(journalctl -b --no-pager -u "$unit" --since="@$since")
    grep -Fq 'status=226/NAMESPACE' <<< "$report"
    grep -F 'Failed to set up mount namespacing: /dev: Inappropriate ioctl for device' <<< "$report"
    # The pinned disposable VM kernel and systemd fail this mount setup
    # before exec. Exercise the packaged service with only that test sandbox
    # option relaxed. The package's unit file stays untouched.
    systemctl stop "$unit"
    systemctl reset-failed "$unit"
    install -d "$(dirname "$dropin")"
    printf '%s\n' '[Service]' 'PrivateDevices=no' > "$dropin"
    systemctl daemon-reload
}

restore_resolver() {
    local unit=systemd-resolved.service since enabled
    cp -P --remove-destination -- "$fixture/resolv.before" /etc/resolv.conf
    enabled=$(cat "$fixture/resolved-enabled.before")
    case "$enabled" in
        enabled) systemctl enable "$unit" ;;
        disabled) : ;;
        *) printf 'Unsupported initial resolver enablement: %s\n' "$enabled" >&2; return 1 ;;
    esac
    since=$(date +%s)
    if ! systemctl start "$unit"; then
        recover_device_sandbox "$unit" "$since"
        systemctl start "$unit"
    fi
    nmcli general reload conf
    test -L /etc/resolv.conf
    cmp <(readlink /etc/resolv.conf) <(readlink "$fixture/resolv.before")
    systemctl is-active "$unit"
}

freeze_networkd() {
    local link
    local -a links
    mapfile -t links < <(ip -4 -o address show scope global | awk '{print $2}' | sort -u)
    ip -4 address save > "$fixture/management-addresses"
    ip -4 route save table main > "$fixture/management-routes"
    # The detached unit restores the lab SSH routes even while networkd drops
    # its configuration. Only the disposable VM's management links are saved.
    systemctl stop --no-block 'systemd-networkd*.socket'
    systemctl stop systemd-networkd.service
    for link in "${links[@]}"; do ip link set "$link" up; done
    ip -4 address restore < "$fixture/management-addresses"
    ip -4 route restore < "$fixture/management-routes"
    ! systemctl is-active --quiet systemd-networkd.service
}

start_isp() {
    local plugin
    cat > "$fixture/ppp/pppoe-options" <<EOF
name dns273-isp
require-pap
mtu 1492
mru 1492
noipv6
nodefaultroute
noproxyarp
ifname dns273-server
ms-dns $1
EOF
    plugin=$(pacman -Qlq ppp | grep '/pppoe\.so$')
    systemd-run --quiet --collect --unit=dns273-isp \
        -p "NetworkNamespacePath=/run/netns/$isp" -p "BindPaths=$fixture/ppp:/etc/ppp" \
        /usr/bin/pppoe-server -F -I eth0 -C dns273-isp -S dns273-lab -L 192.0.2.1 -R 192.0.2.2 \
        -N 1 -O /etc/ppp/pppoe-options -k -g "$plugin"
}

ppp_dns_is() { grep -Fx "nameserver $1" /run/pppoe-dns.conf 2>/dev/null; }
ppp_up() {
    wait_for 30 ppp_dns_is "$1"
    ip route replace 192.0.2.0/24 dev "$ppp"
    ip -4 -brief addr show dev "$ppp"
}

ppp_down() {
    test ! -e /run/pppoe-dns.conf && ! ip link show dev "$ppp" >/dev/null 2>&1
}

query() {
    local origin=$1 protocol=$2 host=$3 name=$4 expected=$5
    local -a command=(/usr/bin/dig +time=2 +tries=1 +short)
    if [[ $origin == client ]]; then
        command=(ip netns exec "$client" "${command[@]}")
    fi
    if [[ $protocol == tcp ]]; then command+=(+tcp); fi
    "${command[@]}" "@$host" "$name" A | grep -Fx "$expected"
}

lease() {
    ip -n "$client" link set eth0 down
    ip -n "$client" link set eth0 address "$1"
    ip -n "$client" link set eth0 up
    ip -n "$client" route replace default via 10.73.0.1
    ip netns exec "$client" busybox udhcpc -i eth0 -f -q -n -t 4 -T 1 \
        -O 51 -O 119 -s "$fixture/lease.sh"
}

nat_probe() {
    ip netns exec "$client" curl --noproxy '*' -fsS --max-time 4 \
        http://192.0.2.55:18088/source | grep -Fx '192.0.2.2'
}

gate() {
    local actual=0
    "$guard" status dns_entry || actual=$?
    if [[ $actual != "$1" ]]; then
        printf 'Expected health guard status %s, got %s\n' "$1" "$actual" >&2
        return 1
    fi
}

start_check() {
    # Manually drive rounds while the timer is paused, within systemd's normal
    # start rate limit. Five checks per ten seconds arrive faster than the timer.
    sleep 2.5
    systemctl start "$health.service"
}

existing_flows() (
    local marker="$fixture/conntrack-${BASHPID}" child
    ip netns exec "$client" /usr/bin/python "$fixture/fixture.py" connections "$marker" &
    child=$!
    trap 'kill "$child" 2>/dev/null || true' EXIT
    wait_for 4 test -f "$marker.ready"
    "$guard" disable dns_entry
    touch "$marker.resume"
    wait "$child"
    query client udp 10.73.0.1 "new-${BASHPID}.exercise.proxy.test" 192.0.2.101
    query client tcp 10.73.0.1 "new-tcp-${BASHPID}.exercise.proxy.test" 192.0.2.101
)

case ${1:-} in
    prepare) prepare ;;
    freeze-networkd) freeze_networkd ;;
    recover-device-sandbox) recover_device_sandbox "$2" "$3" ;;
    restore-resolver) restore_resolver ;;
    isp) start_isp "$2" ;;
    ppp-up) ppp_up "$2" ;;
    ppp-down) wait_for 25 ppp_down ;;
    query) query "${@:2}" ;;
    lease) lease "$2" ;;
    nat-probe) nat_probe ;;
    gate) gate "$2" ;;
    wait-gate) wait_for "$2" gate "$3" ;;
    check) start_check ;;
    existing-flows) existing_flows ;;
    diagnostics)
        systemctl show -p ActiveState -p SubState -p Result "dae.service" "$health.service" \
            "$health.timer" ppp@dotm_pppoe.service dotm-nftables-local-redirect.service || true
        nft -j list table ip dotm_local_redirect || true
        nft list table ip dotm_nat || true
        nft list table ip dotm_pppoe_mss || true
        journalctl -b --no-pager -u dnsmasq.service -u "$health.service" \
            -u "$health.timer" -u dotm-nftables-local-redirect.service -u dns273-isp.service || true
        ;;
    *) exit 2 ;;
esac
