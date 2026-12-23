#!/usr/bin/env bash
# Run as root in the disposable VM-B. The packaged daemon sees only these veths.
set -euo pipefail
fixture=$(cd "$(dirname "$0")" && pwd)
for ns in router left right upstream; do
    ip netns add "dm-$ns"
    ip -n "dm-$ns" link set lo up
done
link() {
    local peer=$1 subnet=$2
    ip -n dm-router link add "$peer" type veth peer name eth0 netns "dm-$peer"
    ip -n dm-router addr add "$subnet.1/24" dev "$peer"
    ip -n dm-router link set "$peer" up
    ip -n "dm-$peer" link set eth0 up
    ip -n "dm-$peer" addr add "$subnet.2/24" dev eth0
}
# A router must not configure its own advertised prefixes as client addresses.
ip netns exec dm-router sysctl -q -w net.ipv6.conf.all.forwarding=1
ip netns exec dm-router sysctl -q -w net.ipv6.conf.default.accept_ra=0
link left 10.143.1
link right 10.143.2
link upstream 10.143.3
ip -n dm-left link set eth0 address 02:00:00:00:14:31
ip -n dm-router addr add fd00:143:1::1/64 dev left nodad
ip -n dm-router addr add fd00:143:2::1/64 dev right nodad
# This address is routed, outside every directly connected interface prefix.
ip -n dm-right addr add 198.51.100.12/32 dev lo
ip -n dm-router route add 198.51.100.12/32 via 10.143.2.2
ip -n dm-upstream addr add 10.143.3.3/24 dev eth0
for address in 2 3; do
    systemd-run --quiet --unit="dotm-dnsmasq-upstream-$address" \
        -p NetworkNamespacePath=/run/netns/dm-upstream \
        /usr/bin/dnsmasq --keep-in-foreground --conf-file=/dev/null --no-resolv --no-hosts \
            --bind-interfaces --listen-address="10.143.3.$address" --pid-file= \
            --address="/example.test/192.0.2.$address"
done
install -d /run/systemd/system/dnsmasq.service.d
printf '%s\n' '[Service]' 'NetworkNamespacePath=/run/netns/dm-router' \
    > /run/systemd/system/dnsmasq.service.d/143-lab.conf
systemctl daemon-reload
for address in 2 3; do
    ip netns exec dm-router drill -Q @10.143.3."$address" upstream.example.test | grep -Fx "192.0.2.$address"
done
cp -p /etc/dnsmasq.conf.bak "$fixture/prior.conf"
