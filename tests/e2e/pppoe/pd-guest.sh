#!/usr/bin/env bash
# Runs in a fresh Arch VM-A. Both simulated networks live inside the VM.
set -euo pipefail
export LC_ALL=C
umask 077
fixture=/run/dotm-pppoe-e2e
internet=dotm-pppoe-isp
lan=dotm-pppoe-lan
isp6=dotm-pppoe-e2e-isp6.service
ppp=ppp@pd_lab.service
pd=dotm-pppoe-pd_lab-pd.service
wan=doe-ppp
lan_link=doe-lan

wait_until() {
    local deadline=$((SECONDS + $1))
    shift
    until "$@"; do
        if (( SECONDS >= deadline )); then
            printf 'Timed out waiting for %q\n' "$*" >&2
            return 1
        fi
        sleep 0.25
    done
}

setup() {
    ip netns add "$internet"
    ip netns add "$lan"
    for ns in "$internet" "$lan"; do ip -n "$ns" link set lo up; done
    ip link add doe-wan type veth peer name eth0 netns "$internet"
    ip link add "$lan_link" type veth peer name eth0 netns "$lan"
    ip link set doe-wan up
    ip link set "$lan_link" up
    ip -n "$internet" link set eth0 up
    ip -n "$lan" link set eth0 up
    ip -n "$internet" addr add 2001:db8:260::1/128 dev lo nodad
    ip -n "$internet" addr add 2001:db8:260::2/128 dev lo nodad
    ip -6 addr add fd00:490::1/64 dev "$lan_link" nodad
    ip -6 route add fd00:491::/64 dev "$lan_link" proto static
    install -d "$fixture/isp"
    : > "$fixture/isp/options"
    printf 'none\n' > "$fixture/prefix"
    sha256sum /etc/resolv.conf > "$fixture/resolver.before"
    systemd-run --quiet --collect --unit="$isp6" \
        -p "NetworkNamespacePath=/run/netns/$internet" \
        /usr/bin/python "$fixture/isp6.py" doe-isp-ppp "$fixture/prefix"
}

ppp_route() {
    ip -6 route show default dev "$wan" | grep -F 'proto ra'
}

wan_address() {
    ip -6 -o address show dev "$wan" scope global |
        grep -F "inet6 2001:db8:490:feed:" | grep -vE "tentative|deprecated" |
        awk '{print $4}'
}

lan_address() {
    ip -6 -o address show dev "$lan_link" scope global |
        grep -F "inet6 $1::1/64 " | grep -v 'tentative\|deprecated'
}

lan_route() {
    ip -6 route show "$1::/64" dev "$lan_link" | grep -F "$1::/64"
}

client_address() {
    ip -n "$lan" -6 -o address show scope global dev eth0 |
        grep -F "inet6 $1:" | grep -v 'tentative\|deprecated'
}

client_default() {
    ip -n "$lan" -6 route show default dev eth0 | grep -F 'via fe80:'
}

no_prefix() {
    if ip -6 -o address show dev "$lan_link" scope global | grep -Fq "inet6 $1:"; then
        return 1
    fi
    ! lan_route "$1" && [[ -z $(ip -6 route show exact "${2:-$1::/64}") ]]
}

upstream_route() {
    ip -n "$internet" link show doe-isp-ppp
}

snapshot() {
    systemctl show "$ppp" "$pd" -p InvocationID -p MainPID
    ip -6 -o address show dev "$lan_link" | sed -E 's/valid_lft .*$//'
    ip -6 route show dev "$lan_link" | sed -E 's/ expires [^ ]+//g'
}

preserved() {
    ip -6 -o addr show dev "$lan_link" | grep -F 'inet6 fd00:490::1/64 '
    ip -6 route show fd00:491::/64 dev "$lan_link" | grep -F 'proto static'
    sha256sum -c "$fixture/resolver.before"
}

request_logged() {
    case "$1" in
        1|3|5|6) ;;
        *) return 2 ;;
    esac
    journalctl -b --no-pager -o cat -u "$isp6" | grep -E "DHCPv6 type=$1 .* offer=$2$"
}

router_advertisement() {
    ip netns exec "$lan" python "$fixture/router-advertisement.py" "$@"
}

probe() {
    ip netns exec "$1" python - "$2" "$3" "$4" "${5:-tcp}" <<'PY'
import socket
import sys

host, port, source, protocol = sys.argv[1:]
kind = socket.SOCK_STREAM if protocol == "tcp" else socket.SOCK_DGRAM
try:
    with socket.socket(socket.AF_INET6, kind) as conn:
        conn.settimeout(2)
        conn.bind((source, 0))
        conn.connect((host, int(port)))
        if protocol == "udp":
            conn.sendall(b"probe")
        assert conn.recv(64) == b"dotm IPv6 test\n"
except TimeoutError:
    sys.exit(3)
PY
}

case $1 in
    setup) setup ;;
    offer) printf '%s\n' "$2" > "$fixture/.prefix"; mv "$fixture/.prefix" "$fixture/prefix" ;;
    traffic) wait_until 35 request_logged "$2" "$3" ;;
    wan-ra)
        wait_until 18 ppp_route
        wait_until 15 wan_address
        ;;
    delegated)
        wait_until 45 lan_address "$2"
        wait_until 5 lan_route "$2"
        wait_until 35 client_address "$2"
        wait_until 10 client_default
        ;;
    no-prefix) shift; wait_until 45 no_prefix "$@" ;;
    lan-ra) shift; wait_until 30 router_advertisement "$@" ;;
    no-global) [[ -z $(ip -6 -o address show dev "$lan_link" scope global | grep -vF 'inet6 fd00:490::') ]] ;;
    servers)
        wait_until 15 upstream_route
        ip -n "$internet" -6 route replace "$2::/64" dev doe-isp-ppp
        ip -n "$lan" -6 addr replace "$2::20/64" dev eth0 nodad
        ip -n "$lan" -6 addr replace "$2::21/64" dev eth0 nodad
        systemd-run --quiet --collect --unit=dotm-pd-test-wan \
            -p "NetworkNamespacePath=/run/netns/$internet" \
            /usr/bin/python "$fixture/servers.py" tcp:443
        systemd-run --quiet --collect --unit=dotm-pd-test-lan \
            -p "NetworkNamespacePath=/run/netns/$lan" \
            /usr/bin/python "$fixture/servers.py" tcp:443 tcp:8443 udp:443
        ;;
    probe) shift; probe "$@" ;;
    preserved) preserved ;;
    snapshot) snapshot ;;
    diagnostics)
        ip -br addr
        ip -6 route show
        ip -n "$lan" -6 addr show
        ip -n "$lan" -6 route show
        journalctl -b --no-pager -n 180 -u "$ppp" -u "$pd" -u "$isp6" -u dnsmasq.service -u nftables.service
        ;;
    cleanup)
        for unit in "$ppp" "$pd" "$isp6" dotm-pppoe-e2e-isp4.service dotm-pd-test-wan dotm-pd-test-lan dnsmasq.service nftables.service; do
            systemctl stop "$unit" 2>/dev/null || true
        done
        ip link del doe-wan 2>/dev/null || true
        ip link del "$lan_link" 2>/dev/null || true
        ip netns del "$internet" 2>/dev/null || true
        ip netns del "$lan" 2>/dev/null || true
        rm -rf -- "$fixture"
        ;;
    *) exit 2 ;;
esac
