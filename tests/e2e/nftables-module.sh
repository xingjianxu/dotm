#!/usr/bin/env bash
set -euo pipefail
source "$(dirname "$0")/original-fixture.sh"
umask 077

[[ $# == 1 && -f $1/current/ssh_config ]] || {
    echo 'Usage: nftables-module.sh /data/dotm/runs/<fresh-dual-run>' >&2
    exit 2
}
config=$1/current/ssh_config
out=$(mktemp -d "$1/nftables-module.XXXXXXXX")
printf 'Evidence directory %s\n' "$out"
remote() { timeout 90 ssh -T -F "$config" "$@"; }
root_b() {
    local command
    printf -v command '%q' "$1"
    remote admin-b "sudo -n /usr/bin/bash -o pipefail -c $command"
}
workspace=$(remote a 'mktemp -d /var/tmp/dotm-nftables.XXXXXXXX')
on_a() { remote a "cd '$workspace' && $1"; }
record() {
    local expected=$1 label=$2 actual=0
    shift 2
    "$@" > "$out/$label.stdout" 2> "$out/$label.stderr" || actual=$?
    printf '%s\t%s\t%s\n' "$label" "$expected" "$actual" | tee -a "$out/status"
    if [[ $actual != "$expected" ]]; then
        cat "$out/$label.stdout" "$out/$label.stderr" >&2
        return 1
    fi
}

apply() { record 0 "$1" on_a 'dotm apply --host lab --json'; }
preview() { record 0 "$1" on_a 'dotm plan --host lab --json'; }
write_host() { on_a 'cat > hosts/lab.rb'; }
probe() {
    local expected=$1 label=$2 namespace=$3 dest=$4 port=$5 peer=${6-} source=${7-}
    local prefix=
    if [[ $namespace != host ]]; then prefix="ip netns exec $namespace "; fi
    record "$expected" "$label" root_b "${prefix}python /var/tmp/dotm-nft-test/client.py '$dest' '$port' '$source'"
    if [[ -n $peer ]]; then cmp "$out/$label.stdout" <(printf '%s\n' "$peer"); fi
}

target_only='! command -v git && ! findmnt -rn -t 9p,virtiofs'
record 0 a-version remote a 'sha256sum /usr/bin/dotm && pacman -Q dotm && ruby --disable-gems -rerb -e "puts RUBY_VERSION"'
record 0 b-version remote b "$target_only && sha256sum /usr/bin/dotm && pacman -Q dotm nftables systemd && uname -r"
diff <(head -n 1 "$out/a-version.stdout") <(head -n 1 "$out/b-version.stdout")
on_a 'mkdir hosts features'
record 0 b-fixture root_b 'bash -s' <<'GUEST'
set -euo pipefail
install -d -m 0755 /var/tmp/dotm-nft-test
cd /var/tmp/dotm-nft-test
dotm config set host lab
cp -p /etc/nftables.conf prior.nft
sha256sum /usr/lib/systemd/system/nftables.service > vendor.sha
cat > client.py <<'PY'
import socket
import sys

address, port, source = sys.argv[1:]
try:
    with socket.create_connection((address, int(port)), timeout=2,
                                  source_address=(source, 0) if source else None) as conn:
        print(conn.makefile().readline().strip())
except OSError as error:
    sys.exit(str(error))
PY
cat > server.py <<'PY'
import ipaddress
import selectors
import socket
import sys

selector = selectors.DefaultSelector()
for port in sys.argv[1:]:
    sock = socket.socket(socket.AF_INET6, socket.SOCK_STREAM)
    sock.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
    sock.setsockopt(socket.IPPROTO_IPV6, socket.IPV6_V6ONLY, 0)
    sock.bind(("::", int(port)))
    sock.listen()
    selector.register(sock, selectors.EVENT_READ)
while True:
    for key, _ in selector.select():
        conn, peer = key.fileobj.accept()
        with conn:
            address = ipaddress.IPv6Address(peer[0])
            conn.sendall(f"{address.ipv4_mapped or address}\n".encode())
PY
cat > topology.sh <<'TOPOLOGY'
set -euo pipefail
ip netns add nft-lan
ip netns add nft-guest
ip netns add nft-wan
ip netns add nft-edge
ip link add ln-dotm type veth peer name ln-peer netns nft-lan
ip link add gs-dotm type veth peer name gs-peer netns nft-guest
ip link add wn-dotm type veth peer name wn-peer netns nft-wan
ip link add ed-dotm type veth peer name ed-peer netns nft-edge
ip addr add 10.201.0.1/24 dev ln-dotm
ip addr add 10.201.1.1/24 dev ln-dotm
ip addr add 10.201.2.1/24 dev gs-dotm
ip addr add 198.18.0.1/24 dev wn-dotm
ip addr add 198.18.0.3/24 dev wn-dotm
ip addr add 198.18.1.1/24 dev ed-dotm
ip addr add 2001:db8:1::1/64 dev ln-dotm nodad
ip addr add 2001:db8:2::1/64 dev wn-dotm nodad
ip link set ln-dotm up
ip link set gs-dotm up
ip link set wn-dotm up
ip link set ed-dotm up
ip -n nft-lan link set lo up
ip -n nft-wan link set lo up
ip -n nft-lan link set ln-peer up
ip -n nft-guest link set lo up
ip -n nft-guest link set gs-peer up
ip -n nft-wan link set wn-peer up
ip -n nft-edge link set lo up
ip -n nft-edge link set ed-peer up
ip -n nft-lan addr add 10.201.0.2/24 dev ln-peer
ip -n nft-lan addr add 10.201.1.2/24 dev ln-peer
ip -n nft-guest addr add 10.201.2.2/24 dev gs-peer
ip -n nft-wan addr add 198.18.0.2/24 dev wn-peer
ip -n nft-edge addr add 198.18.1.2/24 dev ed-peer
ip -n nft-edge addr add 198.18.1.3/24 dev ed-peer
ip -n nft-lan addr add 2001:db8:1::2/64 dev ln-peer nodad
ip -n nft-wan addr add 2001:db8:2::2/64 dev wn-peer nodad
ip -n nft-lan route add default via 10.201.0.1
ip -n nft-guest route add default via 10.201.2.1
ip -n nft-wan route add 10.201.0.0/16 via 198.18.0.1
ip -n nft-edge route add 10.201.0.0/16 via 198.18.1.1
ip -n nft-lan -6 route add default via 2001:db8:1::1
ip -n nft-wan -6 route add 2001:db8:1::/64 via 2001:db8:2::1
nft add table inet nft_test_external
nft add chain inet nft_test_external sentinel
systemd-run --quiet --unit=dotm-nft-test-host python /var/tmp/dotm-nft-test/server.py 18080 18081 18082
systemd-run --quiet --unit=dotm-nft-test-lan ip netns exec nft-lan python /var/tmp/dotm-nft-test/server.py 18100 18101
systemd-run --quiet --unit=dotm-nft-test-guest ip netns exec nft-guest python /var/tmp/dotm-nft-test/server.py 18100
systemd-run --quiet --unit=dotm-nft-test-wan ip netns exec nft-wan python /var/tmp/dotm-nft-test/server.py 18100
systemd-run --quiet --unit=dotm-nft-test-edge ip netns exec nft-edge python /var/tmp/dotm-nft-test/server.py 18100
for _ in {1..20}; do
    if python /var/tmp/dotm-nft-test/client.py ::1 18080 '' &&
       ip netns exec nft-lan python /var/tmp/dotm-nft-test/client.py ::1 18100 '' &&
       ip netns exec nft-guest python /var/tmp/dotm-nft-test/client.py ::1 18100 '' &&
       ip netns exec nft-wan python /var/tmp/dotm-nft-test/client.py ::1 18100 '' &&
       ip netns exec nft-edge python /var/tmp/dotm-nft-test/client.py ::1 18100 ''; then exit 0; fi
    sleep 0.2
done
exit 1
TOPOLOGY
bash topology.sh
GUEST

write_host <<'RUBY'
use_module "network/nftables", role: :host,
  allow_input: {
    ssh: { protocol: :tcp, ports: 22 },
    dhcp: { protocol: :udp, ports: 68 },
    test: { protocol: :tcp, ports: 18080, interface: "ln-dotm" }
  },
  extra_config: "add rule inet dotm_filter input_extra iifname \"ln-dotm\" tcp dport 18082 counter accept comment \"extension # listener\" # test"
RUBY
record 0 host-build on_a 'dotm build --host lab'
preview host-plan
apply host-apply
payload=$(fixture_original_payload "$out/host-apply.stdout" /etc/nftables.conf)
record 0 b-new-ssh remote a 'ssh -T -o ControlMaster=no -o ControlPath=none lab true'
record 0 host-active root_b 'systemctl is-enabled nftables.service && systemctl is-active nftables.service && nft list table inet nft_test_external'
record 0 package-loader root_b 'test "$(systemctl show -p FragmentPath --value nftables.service)" = /usr/lib/systemd/system/nftables.service && test ! -e /etc/systemd/system/dotm-nftables.service'
probe 0 input-v4-allowed nft-lan 10.201.0.1 18080 10.201.0.2
probe 0 input-v6-allowed nft-lan 2001:db8:1::1 18080 2001:db8:1::2
probe 1 input-v4-denied nft-lan 10.201.0.1 18081
probe 1 input-v6-denied nft-lan 2001:db8:1::1 18081
probe 1 input-other-interface nft-wan 198.18.0.1 18080
probe 0 input-extra nft-lan 10.201.0.1 18082 10.201.0.2
probe 0 input-loopback host ::1 18081 ::1
check_idempotent() {
    apply "$1"
    python3 - "$out/$1.stdout" <<'PY'
import json
import sys

host, = json.load(open(sys.argv[1]))["hosts"]
assert all(change["change"] == "unchanged" for change in host["changes"]), host
assert not host["actions"], host
PY
}
check_idempotent idempotent

snapshot="sha256sum /etc/nftables.conf '$payload' && nft -s list ruleset && systemctl show -p ActiveEnterTimestampMonotonic nftables.service"
record 0 original-snapshot root_b "$snapshot"
write_host <<'RUBY'
use_module "network/nftables", role: :host,
  extra_config: "add rule inet dotm_filter input_extra tcp dport"
RUBY
record 0 bad-build on_a 'dotm build --host lab'
preview bad-plan
record 1 bad-apply on_a 'dotm apply --host lab --json'
python3 - "$out/bad-apply.stdout" <<'PYTHON'
import json
import sys

host, = json.load(open(sys.argv[1]))["hosts"]
assert any(issue["path"] == "/etc/nftables.conf"
           and "file validation failed" in issue["message"] for issue in host["errors"]), host
PYTHON
record 0 after-bad-snapshot root_b "$snapshot"
cmp "$out/original-snapshot.stdout" "$out/after-bad-snapshot.stdout"

on_a 'cat > features/routing.rb' <<'RUBY'
use_module "system/base", sysctl: {
  "net.ipv4.ip_forward" => true,
  "net.ipv6.conf.all.forwarding" => true
}
RUBY
write_host <<'RUBY'
use_feature "routing"
use_module "network/nftables", role: :gateway
RUBY
preview default-router-plan
apply default-router-apply
probe 0 routed-lan-to-guest nft-lan 10.201.2.2 18100 10.201.0.2
probe 0 routed-guest-to-lan nft-guest 10.201.0.2 18100 10.201.2.2
probe 0 routed-lan-to-wan nft-lan 198.18.0.2 18100 10.201.0.2
probe 0 routed-wan-to-lan nft-wan 10.201.0.2 18100 198.18.0.2

write_host <<'RUBY'
use_feature "routing"
use_module "network/nftables", role: :gateway, forward_policy: :drop,
  ipv6_forward_policy: :accept,
  extra_config: 'add rule inet dotm_filter ipv6_forward_extra tcp dport 18101 drop'
RUBY
apply ipv6-accept
record 0 ipv6-accept-chain root_b 'nft list chain inet dotm_filter ipv6_forward'
probe 0 ipv6-accept-out nft-lan 2001:db8:2::2 18100 2001:db8:1::2
probe 0 ipv6-accept-in nft-wan 2001:db8:1::2 18100 2001:db8:2::2
probe 1 ipv6-extra-drop nft-wan 2001:db8:1::2 18101
probe 1 ipv6-accept-keeps-ipv4-drop nft-wan 10.201.0.2 18100
check_idempotent ipv6-accept-idempotent

write_host <<'RUBY'
use_feature "routing"
use_module "network/nftables", role: :gateway, ipv6_forward_policy: :drop,
  ipv6_forward: { out: { in_interface: "ln-dotm", out_interface: "wn-dotm" } },
  extra_config: 'add rule inet dotm_filter ipv6_forward_extra tcp dport 18101 accept'
RUBY
apply ipv6-drop
probe 0 ipv6-whitelist-out nft-lan 2001:db8:2::2 18100 2001:db8:1::2
probe 1 ipv6-drop-in nft-wan 2001:db8:1::2 18100
probe 0 ipv6-extra-accept nft-wan 2001:db8:1::2 18101 2001:db8:2::2
probe 0 ipv6-drop-keeps-ipv4-accept nft-wan 10.201.0.2 18100 198.18.0.2

write_host <<'RUBY'
use_feature "routing"
use_module "network/nftables", role: :gateway, ipv6_forward_policy: :unmanaged
RUBY
apply ipv6-unmanaged
record 1 ipv6-no-chain root_b 'nft list chain inet dotm_filter ipv6_forward'
record 1 ipv6-no-extra-chain root_b 'nft list chain inet dotm_filter ipv6_forward_extra'
probe 0 ipv6-unmanaged-in nft-wan 2001:db8:1::2 18100 2001:db8:2::2

record 0 external-forward-drop root_b 'bash -s' <<'GUEST'
nft -f - <<'NFT'
table inet filter {
  chain forward {
    type filter hook forward priority filter + 10; policy drop;
    iifname != "wn-dotm" accept
    ct state { established, related } accept
  }
}
NFT
GUEST
probe 1 external-drop-before-reload nft-wan 10.201.0.2 18100

write_host <<'RUBY'
use_feature "routing"
use_module "network/nftables", role: :gateway,
  source_nat: {
    internet: { in_interface: ["gs-dotm", "ln-dotm"], out_interface: ["wn-dotm", "ed-dotm"] }
  },
  port_forward: {
    web: { in_interface: "ed-dotm", protocol: :tcp, port: 18443, to_address: "10.201.0.2", to_port: 18100 }
  },
  extra_config: 'add rule inet dotm_filter forward_extra ip daddr 198.18.1.3 drop'
RUBY
apply default-nat-apply
record 0 external-drop-after-reload root_b 'nft list chain inet filter forward | grep -F "policy drop"'
probe 1 external-drop-still-effective nft-wan 10.201.0.2 18100
probe 0 nat-lan-wan nft-lan 198.18.0.2 18100 198.18.0.1
probe 0 nat-guest-wan nft-guest 198.18.0.2 18100 198.18.0.1
probe 0 nat-lan-edge nft-lan 198.18.1.2 18100 198.18.1.1
probe 0 nat-guest-edge nft-guest 198.18.1.2 18100 198.18.1.1
probe 0 nat-guest-other-egress nft-guest 10.201.0.2 18100 10.201.2.2
probe 0 nat-other-ingress nft-edge 10.201.2.2 18100 198.18.1.2
probe 0 dnat-with-default-policy nft-edge 198.18.1.1 18443 198.18.1.2
probe 1 default-forward-extra nft-guest 198.18.1.3 18100
record 0 default-omits-whitelist root_b '! grep -E "ct label|ct state new accept" /etc/nftables.conf'
check_idempotent default-idempotent
record 0 external-forward-drop-removed root_b 'nft destroy table inet filter'
probe 0 default-dnat-config-wan-to-lan nft-wan 10.201.0.2 18100 198.18.0.2

on_a 'cat > features/firewall.rb' <<'RUBY'
use_feature "routing"
use_module "network/nftables", role: :gateway, mss_clamp: "wn-dotm",
  forward: {
    internal: { interfaces: ["gs-dotm", "ln-dotm"] },
    management: { in_interface: ["gs-dotm"], out_interface: "ed-dotm" }
  },
  source_nat: {
    dynamic: { in_interface: "ln-dotm", out_interface: "wn-dotm", source: "10.201.0.0/24" },
    static: { in_interface: "ln-dotm", out_interface: "wn-dotm", source: "10.201.1.0/24", snat_to: "198.18.0.3" },
    edge: { in_interface: "ln-dotm", out_interface: "ed-dotm", source: "10.201.0.2", destination: "198.18.1.2" }
  },
  port_forward: {
    service: { in_interface: "wn-dotm", protocol: :tcp, port: 18443, destination: "198.18.0.1",
               to_address: "10.201.0.2", to_port: 18100 },
    any_local: { in_interface: "wn-dotm", protocol: :tcp, port: 18444,
                 to_address: "10.201.0.2", to_port: 18100 }
  },
  local_redirect: {
    fixed: { in_interface: "ln-dotm", destination: "10.201.0.1", protocol: :tcp, port: 18500,
             to_port: 18082, local_output: true }
  }
RUBY
write_host <<'RUBY'
use_feature "firewall"
use_module "network/nftables", forward_policy: :drop
RUBY
preview gateway-plan
apply gateway-apply
record 0 gateway-tables root_b 'nft list table ip dotm_nat && nft list table inet dotm_filter && nft list table inet nft_test_external && sysctl net.ipv4.ip_forward'
record 0 gateway-mss-chain root_b 'nft -j list chain inet dotm_filter forward_mangle'
python3 - "$out/gateway-mss-chain.stdout" <<'PY'
import json
import sys

entries = json.load(open(sys.argv[1]))["nftables"]
rules = [entry["rule"]["expr"] for entry in entries if "rule" in entry]
assert len(rules) == 2, rules
rewrite = {"mangle": {"key": {"tcp option": {"name": "maxseg", "field": "size"}},
                      "value": {"rt": {"key": "mtu"}}}}
for direction in ("iifname", "oifname"):
    match = {"match": {"op": "==", "left": {"meta": {"key": direction}}, "right": "wn-dotm"}}
    assert any(match in rule and rewrite in rule for rule in rules), rules
PY
probe 0 masquerade nft-lan 198.18.0.2 18100 198.18.0.1 10.201.0.2
probe 0 whitelist-lan-to-guest nft-lan 10.201.2.2 18100 10.201.0.2
probe 0 whitelist-guest-to-lan nft-guest 10.201.0.2 18100 10.201.2.2
probe 0 whitelist-one-way nft-guest 198.18.1.2 18100 10.201.2.2
probe 1 whitelist-one-way-reverse nft-edge 10.201.2.2 18100
probe 0 snat nft-lan 198.18.0.2 18100 198.18.0.3 10.201.1.2
probe 0 edge-narrow nft-lan 198.18.1.2 18100 198.18.1.1 10.201.0.2
probe 1 edge-other-destination nft-lan 198.18.1.3 18100 '' 10.201.0.2
probe 1 edge-other-source nft-lan 198.18.1.2 18100 '' 10.201.1.2
probe 0 dnat nft-wan 198.18.0.1 18443 198.18.0.2
probe 1 dnat-other-destination nft-wan 198.18.0.3 18443
probe 1 ipv4-direct-forward-denied nft-wan 10.201.0.2 18100
probe 0 dnat-any-local-destination nft-wan 198.18.0.3 18444 198.18.0.2
record 0 b-foreign-dnat root_b 'bash -s' <<'GUEST'
set -euo pipefail
ip -n nft-wan route add 198.18.10.2/32 via 198.18.0.1
nft -f - <<'NFT'
table ip nft_test_external_nat {
  chain prerouting {
    type nat hook prerouting priority dstnat - 10; policy accept;
    iifname "wn-dotm" ip daddr 198.18.10.2 tcp dport 18444 counter dnat to 10.201.0.2:18100
  }
}
NFT
GUEST
probe 1 foreign-dnat-denied nft-wan 198.18.10.2 18444
record 0 foreign-dnat-match root_b 'nft list table ip nft_test_external_nat | grep -E "counter packets [1-9][0-9]*"'
probe 0 ipv6-forward nft-wan 2001:db8:1::2 18100 2001:db8:2::2
probe 0 gateway-input-unmanaged nft-lan 10.201.0.1 18081 10.201.0.2
probe 0 fixed-redirect-lan nft-lan 10.201.0.1 18500 10.201.0.2
probe 0 fixed-redirect-local host 10.201.0.1 18500 10.201.0.1
record 1 fixed-redirect-no-dynamic-table root_b 'nft list table ip dotm_local_redirect'

write_host <<'RUBY'
use_feature "firewall"
use_module "network/nftables", forward_policy: :drop, source_nat: {
  edge: { in_interface: ["ln-dotm", "gs-dotm"], out_interface: "ed-dotm", destination: "198.18.1.3" }
}
RUBY
apply edge-interface-pair
probe 0 edge-pair nft-lan 198.18.1.3 18100 198.18.1.1 10.201.1.2
probe 0 edge-pair-second-ingress nft-guest 198.18.1.3 18100 198.18.1.1
probe 1 edge-reverse-initiation nft-edge 10.201.0.2 18100
check_idempotent edge-idempotent

before_boot=$(remote b 'cat /proc/sys/kernel/random/boot_id')
root_b 'systemctl reboot --no-block'
after_boot=
for _ in {1..90}; do
    after_boot=$(ssh -o ConnectTimeout=2 -T -F "$config" b 'cat /proc/sys/kernel/random/boot_id' 2>/dev/null) || true
    [[ -n $after_boot && $after_boot != "$before_boot" ]] && break
    sleep 1
done
[[ -n $after_boot && $after_boot != "$before_boot" ]]
record 0 b-after-reboot root_b 'systemctl is-active nftables.service && nft list table ip dotm_nat && sysctl -n net.ipv4.ip_forward | grep -Fx 1'
record 0 b-rebuild-topology root_b 'bash /var/tmp/dotm-nft-test/topology.sh'
probe 0 dnat-after-reboot nft-wan 198.18.0.1 18443 198.18.0.2
probe 0 edge-after-reboot nft-lan 198.18.1.3 18100 198.18.1.1 10.201.1.2
probe 0 whitelist-after-reboot nft-guest 198.18.1.2 18100 10.201.2.2
probe 1 whitelist-reverse-after-reboot nft-edge 10.201.2.2 18100

write_host <<'RUBY'
use_feature "firewall"
use_module "network/nftables", forward_policy: :drop, forward: { management: nil },
  source_nat: { edge: nil }, port_forward: { service: nil }, mss_clamp: nil
RUBY
apply rule-withdrawal
record 1 withdrawn-mss-chain root_b 'nft list chain inet dotm_filter forward_mangle'
probe 1 withdrawn-dnat nft-wan 198.18.0.1 18443
probe 1 withdrawn-edge nft-lan 198.18.1.3 18100
probe 1 withdrawn-one-way nft-guest 198.18.1.2 18100
probe 0 retained-group nft-lan 10.201.2.2 18100 10.201.0.2
probe 0 masquerade-after-rule-withdrawal nft-lan 198.18.0.2 18100 198.18.0.1 10.201.0.2

write_host <<'RUBY'
use_feature "firewall"
use_module "network/nftables", forward_policy: :unmanaged, forward: { management: nil, internal: nil },
  source_nat: { edge: nil }, port_forward: { service: nil }
RUBY
apply unmanaged-with-mss
record 0 unmanaged-mss-chain root_b 'nft list chain inet dotm_filter forward_mangle'
record 1 unmanaged-no-forward-chain root_b 'nft list chain inet dotm_filter forward'
record 1 unmanaged-no-extra-chain root_b 'nft list chain inet dotm_filter forward_extra'
probe 0 unmanaged-direct-forward nft-wan 10.201.0.2 18100 198.18.0.2
probe 0 unmanaged-masquerade nft-lan 198.18.0.2 18100 198.18.0.1
probe 0 unmanaged-dnat nft-wan 198.18.0.3 18444 198.18.0.2
record 0 unmanaged-omits-dnat-label root_b '! grep -F "ct label" /etc/nftables.conf'

on_a "sed -i 's/port_forward: { service: nil }$/port_forward: { service: nil }, mss_clamp: nil/' hosts/lab.rb"
apply unmanaged-without-mss
record 1 unmanaged-no-filter-table root_b 'nft list table inet dotm_filter'

write_host <<'RUBY'
use_feature "routing"
use_module "network/nftables", role: :gateway, forward_policy: :drop,
  forward: { invalid: { interfaces: ["ln-dotm", "ln*"] } }
RUBY
record 2 invalid-forward-build on_a 'dotm build --host lab'
grep -F 'literal Linux interface name' "$out/invalid-forward-build.stderr"
write_host <<'RUBY'
use_feature "routing"
use_module "network/nftables", role: :gateway,
  source_nat: {
    broad: { in_interface: ["gs-dotm", "ln-dotm"], out_interface: ["ed-dotm", "wn-dotm"] },
    narrow: { in_interface: "ln-dotm", out_interface: "wn-dotm", source: "10.201.0.2" }
  }
RUBY
record 2 overlapping-nat-build on_a 'dotm build --host lab'
grep -F 'overlapping source NAT matches' "$out/overlapping-nat-build.stderr"

record 0 stop-and-disable root_b 'systemctl disable --now nftables.service && nft destroy table inet dotm_filter && nft destroy table ip dotm_nat'
record 1 no-filter-table root_b 'nft list table inet dotm_filter'
record 1 no-nat-table root_b 'nft list table ip dotm_nat'
record 0 sentinel-after-stop root_b 'nft list chain inet nft_test_external sentinel'
write_host <<'RUBY'
use_module "system/base", sysctl: {
  "net.ipv4.ip_forward" => false,
  "net.ipv6.conf.all.forwarding" => false
}
RUBY
preview withdrawal-plan
record 0 withdrawal-build on_a 'dotm build --json --host lab'
archive=$(python3 -c 'import json, sys; print(json.load(sys.stdin)["hosts"][0]["path"])' < "$out/withdrawal-build.stdout")
on_a "cat -- $(printf '%q' "$archive")" > "$out/withdrawal.bundle"
python3 - "$out/withdrawal-plan.stdout" "$out/withdrawal.bundle" > "$out/withdrawal.frame" <<'PY'
import hashlib
import json
import sys
from pathlib import Path

host, = json.loads(Path(sys.argv[1]).read_text())["hosts"]
bundle = Path(sys.argv[2]).read_bytes()
digest = hashlib.sha256(bundle).hexdigest()
assert digest == host["bundle_sha256"]
candidates = host["delete_candidates"]
assert {entry["path"] for entry in candidates} == {
    "/etc/nftables.conf", "/etc/systemd/system/nftables.service.d/50-dotm-config.conf",
}, candidates
decisions = [dict(path=entry["path"], action="delete", fingerprint=entry["fingerprint"])
             for entry in candidates]
header = dict(frame_version=1, expect_sha256=digest, bundle_size=len(bundle), delete_decisions=decisions)
sys.stdout.buffer.write(json.dumps(header).encode() + b"\n" + bundle)
PY
record 0 withdrawal-apply root_b '/usr/bin/dotm __target --mode apply --json' < "$out/withdrawal.frame"
record 0 restore-backup root_b "bash -s -- '$payload'" <<'GUEST'
set -euo pipefail
test ! -e /etc/nftables.conf
test ! -e /etc/systemd/system/nftables.service.d/50-dotm-config.conf
test "$(sysctl -n net.ipv4.ip_forward)" = 0
cd /var/tmp/dotm-nft-test
cmp prior.nft "$1"
nft -c -f "$1"
cp -p "$1" /etc/nftables.conf
sha256sum -c vendor.sha
nft list chain inet nft_test_external sentinel
GUEST
record 0 b-target-only remote b "$target_only"
