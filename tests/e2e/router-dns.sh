#!/usr/bin/env bash
set -Eeuo pipefail
umask 077

if [[ $# != 1 || ! -f $1/current/ssh_config ]]; then
    printf '%s\n' 'Usage: router-dns.sh /data/dotm/runs/<fresh-dual-run>' >&2
    exit 2
fi
config=$1/current/ssh_config
sources=$(cd "$(dirname "$0")" && pwd)
out=$(mktemp -d "$1/router-dns.XXXXXXXX")
fixture=/run/dotm-router-dns-e2e
guard=/etc/dotm-nftables/local-redirect-health
redirect=dotm-nftables-local-redirect.service
prefix=dns273

remote() { timeout 180 ssh -T -o BatchMode=yes -o ConnectTimeout=5 -F "$config" "$@"; }
root_a() { remote admin-a "sudo -n $1"; }
root_b() { remote admin-b "sudo -n $1"; }
on_a() { remote a "cd '$workspace' && $1"; }
guest() { root_b "bash '$fixture/guest.sh' $*"; }
record() {
    local expected=$1 label=$2 actual=0
    shift 2
    "$@" > "$out/$label.stdout" 2> "$out/$label.stderr" || actual=$?
    printf '%s\t%s\t%s\n' "$label" "$expected" "$actual" | tee -a "$out/status"
    if (( expected != actual )); then
        cat "$out/$label.stdout" "$out/$label.stderr" >&2
        return 1
    fi
}
apply() { record "$1" "$2" on_a 'dotm apply --host lab --sudo --json'; }
configure_router() {
    local status=0 since
    since=$(remote b 'date +%s')
    on_a 'dotm apply --host lab --sudo --json' > "$out/configure.stdout" \
        2> "$out/configure.stderr" || status=$?
    if (( status == 0 )); then
        printf 'configure\t0\t0\n' | tee -a "$out/status"
        return
    fi
    if (( status != 1 )) || ! grep -Fq 'unit dnsmasq.service (system): systemctl start:' "$out/configure.stderr"; then
        cat "$out/configure.stderr" >&2
        return "$status"
    fi
    printf 'configure-stock-dnsmasq\t1\t1\n' | tee -a "$out/status"
    record 0 fixture-dnsmasq-sandbox guest recover-device-sandbox dnsmasq.service "$since"
    # Retry the same full bundle. Reapplying the smaller bootstrap bundle here
    # would retire its pending reload and restart actions.
    apply 0 configure-retry
}
gate() { record 0 "$1" guest gate "$2"; }
authorize() { record 0 "$1" root_b "$guard enable dns_entry 10.73.0.1 1053"; }
query() {
    local label=$1 address=$2 protocol=$3 name=$4 expected=$5
    record 0 "$label" guest query "$address" "$protocol" 10.73.0.1 "$name" "$expected"
}

printf 'Evidence directory %s\n' "$out"
workspace=
prepared=false
finish() {
    local result=$?
    trap - EXIT
    if "$prepared"; then
        guest diagnostics > "$out/diagnostics.stdout" 2> "$out/diagnostics.stderr" || true
    fi
    root_a "systemctl stop $prefix-proxy.service" >> "$out/cleanup.log" 2>&1 || true
    if [[ -n $workspace ]]; then
        on_a "rm -rf -- '$workspace'" >> "$out/cleanup.log" 2>&1 || true
    fi
    exit "$result"
}
trap finish EXIT
trap 'printf "router DNS acceptance failed at line %s. Evidence %s\n" "$LINENO" "$out" >&2' ERR

record 0 version-a remote a 'systemd-detect-virt --vm && uname -r && sha256sum /usr/bin/dotm &&
    pacman -Q dotm && ruby --disable-gems -rerb -e "puts RUBY_VERSION"'
record 0 version-b remote b 'systemd-detect-virt --vm && uname -r && sha256sum /usr/bin/dotm &&
    pacman -Q dotm && ! command -v ruby && ! findmnt -rn -t 9p,virtiofs'
grep -Fx kvm "$out/version-a.stdout" "$out/version-b.stdout"
grep -Eq '^3\.4\.[0-9]+$' "$out/version-a.stdout"
diff -u <(sed -n '3p' "$out/version-a.stdout") <(sed -n '3p' "$out/version-b.stdout")
record 0 deps root_b 'pacman -S --noconfirm --needed dae dnsmasq nftables networkmanager bind busybox python ppp rp-pppoe'
record 0 native-versions remote b 'pacman -Q dae dnsmasq nftables networkmanager bind busybox python ppp rp-pppoe'
record 0 safe-target root_b "bash -ec 'test ! -e /etc/dotm/age/keys.txt;
    test ! -e $fixture; test ! -e /run/pppoe-dns.conf; test -L /etc/resolv.conf;
    if systemctl is-active --quiet dae NetworkManager dnsmasq; then exit 1; fi'"
root_b "install -d -m 0700 '$fixture'"
tar -C "$sources/router-dns" -cf - . | root_b "tar -xf - -C '$fixture'"
root_b "chmod 0700 '$fixture/lease.sh'"
prepared=true
record 0 target-fixtures guest prepare

workspace=$(remote a 'mktemp -d /var/tmp/dotm-router-dns.XXXXXXXX')
proxy_ip=$(remote b "ssh -G dotm-control 2>/dev/null | awk '\$1 == \"hostname\" {print \$2}'")
[[ $proxy_ip =~ ^[0-9]+(\.[0-9]+){3}$ ]]
source "$sources/age-fixture.sh"
record 0 fixture-key seed_age_fixture "$workspace" b
record 0 target-name root_b 'dotm config set host lab'
record 0 proxy-fixture on_a 'cat > fixture.py' < "$sources/router-dns/fixture.py"
record 0 start-proxy root_a "systemd-run --quiet --collect --unit=$prefix-proxy --uid=runner \
    /usr/bin/python '$workspace/fixture.py' proxy '$proxy_ip'"
printf 'socks5://%s:18087\n' "$proxy_ip" | record 0 proxy-secret on_a 'dotm secret set secrets/proxy.age'
printf '%s\n' 'dotm-273-test-only' | record 0 ppp-secret on_a 'dotm secret set secrets/ppp.age'

record 0 stage-lan-declaration on_a 'cat > base.rb; printf "%s\n" "include_file \"base.rb\"" > hosts/lab.rb' <<'RUBY'
use_module "system/base", sysctl: {
  "net.ipv4.ip_forward" => true,
  "net/ipv6/conf/dns273-lan/forwarding" => true,
  "net.ipv4.conf.all.send_redirects" => false,
  "net/ipv4/conf/dns273-lan/send_redirects" => false
}
use_module "network/networkmanager", connections: {
  lan: {interface: "dns273-lan", type: :ethernet,
        ipv4: {method: :manual, addresses: "10.73.0.1/24", never_default: true},
        ipv6: {method: :disabled}}
}
RUBY
apply 0 stage-lan
record 0 staged-forwarding root_b "bash -ec 'test \"\$(sysctl -n net.ipv4.ip_forward)\" -eq 1;
    test \"\$(cat /proc/sys/net/ipv6/conf/dns273-lan/forwarding)\" -eq 1;
    test \"\$(cat /proc/sys/net/ipv4/conf/dns273-lan/send_redirects)\" -eq 0'"

record 0 workspace on_a 'cat > hosts/lab.rb' <<RUBY
include_file "base.rb"
use_module "network/networkmanager", static_nameservers: "10.73.0.1"
systemd.disable "systemd-resolved.service", scope: :system
use_module "network/pppoe", interface: "dns273-wan", ifname: "dns273-ppp",
  username: "fixture", password_secret: "@/secrets/ppp.age",
  auth: :pap, holdoff: 1, lcp_echo_interval: 2, lcp_echo_failure: 3, lcp_echo_adaptive: false,
  padi_timeout: 1, padi_attempts: 2, service_name: "dns273-lab", ac_name: "dns273-isp",
  ipv6: false, default_route: false, use_peer_dns: "/run/pppoe-dns.conf", clamp_mss: true
use_module "network/dnsmasq", role: :router, resolv_file: "/run/pppoe-dns.conf",
  cache_size: 4096, dhcp_authoritative: true, domain: "lan", domain_search: ["lan", "local", "example.test"],
  hosts: { "router.lan" => "10.73.0.1" }, pools: {lan: {
    interface: "dns273-lan", ipv4: {
      subnet: "10.73.0.0/24", start: "10.73.0.50", end: "10.73.0.220",
      lease_time: "24h", gateway: "10.73.0.1", dns_servers: "10.73.0.1",
      reservations: { "04:7c:16:b5:3f:1f" => { address: "10.73.0.30", hostname: "wks-hl" } }
    }
  }}
use_module "network/nftables", role: :gateway,
  source_nat: {lan_to_ppp: {in_interface: "dns273-lan", out_interface: "dns273-ppp", source: "10.73.0.0/24"}},
  local_redirect: {dns_entry: {in_interface: "dns273-lan", destination: "10.73.0.1",
    protocol: :tcp_udp, port: 53, to_port: 1053, local_output: true, health_timeout: 20}}
use_module "network/dae", node_secrets: "@/secrets/proxy.age", policy: :fixed,
  lan_interface: "dns273-lan", wan_interface: "dns273-ppp", fallback: :direct,
  routing_rules: [
    "pname(dnsmasq) && dport(53) -> must_direct",
    "dip(10.73.0.1) && dport(53) -> must_direct",
    "dip($proxy_ip, 192.0.2.0/24) -> must_direct",
    "dip(198.51.100.61) && dport(15354) -> proxy",
  ],
  dns: {
    bind: {address: "10.73.0.1", port: 1053, protocol: :tcp_udp},
    upstreams: {primary: "udp://127.0.0.1:53", proxied: "tcp://198.51.100.61:15354"},
    request: {rules: ["qname(suffix:exercise.proxy.test) -> proxied"], fallback: :primary}
  }
RUBY
record 0 build on_a 'dotm build --host lab --json'
record 0 ports on_a 'dotm ports --host lab --json'
record 0 plan on_a 'dotm plan --host lab --sudo --json'
configure_router
record 0 no-dae-health-artifacts root_b "bash -ec '
    test ! -e /etc/dae/dotm-dns-health.py
    test ! -e /etc/tmpfiles.d/50-dotm-dae-dns-health.conf
    test ! -e /run/dotm-dae-dns-health
    for unit in dotm-dae-dns-health.service dotm-dae-dns-health.timer; do
        test \"\$(systemctl show -P LoadState \"\$unit\")\" = not-found
    done
'"
record 0 no-isp-yet root_b 'test ! -e /run/pppoe-dns.conf'
gate without-isp 1
record 2 wrong-health-destination root_b "$guard enable dns_entry 10.73.0.1 2053"
gate unmatched-health-did-not-arm 1
record 0 resolver root_b "bash -ec 'test ! -L /etc/resolv.conf; grep -Fx \"nameserver 10.73.0.1\" /etc/resolv.conf;
    if systemctl is-active --quiet systemd-resolved; then exit 1; fi;
    nmcli general reload dns-rc;
    grep -Fx \"nameserver 10.73.0.1\" /etc/resolv.conf'"
query fallback-local-udp local udp router.lan 10.73.0.1
query fallback-lan-tcp client tcp router.lan 10.73.0.1
record 0 static-lease guest lease 04:7c:16:b5:3f:1f
grep -Fx 'address=10.73.0.30' "$out/static-lease.stdout"
query lease-hostname client udp wks-hl.lan 10.73.0.30
record 0 dynamic-lease guest lease 02:00:00:00:27:03
python3 - "$out/dynamic-lease.stdout" "$out/static-lease.stdout" <<'PY'
from ipaddress import ip_address
from pathlib import Path
import sys

for file in sys.argv[1:]:
    result = dict(line.split("=", 1) for line in Path(file).read_text().splitlines())
    if "dynamic" in file:
        assert ip_address("10.73.0.50") <= ip_address(result["address"]) <= ip_address("10.73.0.220"), result
    assert result["router"] == result["dns"] == "10.73.0.1", result
    assert result["domain"] == "lan" and result["lease"] == "86400", result
    assert result["search"].split() == ["lan", "local", "example.test"], result
PY

record 0 dnsmasq-before-isp root_b 'systemctl show -P MainPID dnsmasq.service'
grep -Ex '[1-9][0-9]*' "$out/dnsmasq-before-isp.stdout"
record 0 start-isp guest isp 192.0.2.53
record 0 ppp-dns-first guest ppp-up 192.0.2.53
record 0 dnsmasq-after-first-publication root_b 'systemctl show -P MainPID dnsmasq.service'
cmp "$out/dnsmasq-before-isp.stdout" "$out/dnsmasq-after-first-publication.stdout"
query first-isp-answer client tcp first-isp.upstream.test 192.0.2.101

# Exercise nftables' independent health authorization interface explicitly.
authorize enable-redirect
record 0 explicit-health-destination root_b "$guard status dns_entry 10.73.0.1 1053"
query redirected-lan-udp client udp redirected-lan-udp.exercise.proxy.test 192.0.2.99
query redirected-lan-tcp client tcp redirected-lan-tcp.exercise.proxy.test 192.0.2.99
query redirected-local-udp local udp redirected-local-udp.exercise.proxy.test 192.0.2.99
query redirected-local-tcp local tcp redirected-local-tcp.exercise.proxy.test 192.0.2.99
query redirected-default-upstream client udp default-upstream.upstream.test 192.0.2.101
record 0 nat-while-redirected guest nat-probe
record 0 mss-rule root_b 'nft list table ip dotm_pppoe_mss'
authorize enable-before-flow-test
record 0 existing-flows guest existing-flows
for protocol in UDP TCP; do
    grep -Fx "$protocol after: proxied" "$out/existing-flows.stdout"
done
gate withdrawn-for-new-flows 1
record 0 nat-without-redirect guest nat-probe

authorize enable-before-reload
record 0 base-nft-reload root_b 'systemctl reload dotm-nftables.service'
gate base-nft-keeps-gate 0
record 0 redirect-reload root_b "systemctl reload '$redirect'"
gate redirect-reload-gate-empty 1
record 0 nat-after-redirect-reload guest nat-probe
authorize enable-before-expiry
record 0 gate-expired guest wait-gate 24 1
query expired-fallback client udp expired.exercise.proxy.test 192.0.2.101

record 0 drop-ppp root_b "systemctl stop '$prefix-isp.service'"
record 0 ppp-dns-absent guest ppp-down
query local-during-ppp-outage client udp router.lan 10.73.0.1
record 0 change-isp-dns guest isp 192.0.2.54
record 0 ppp-dns-replaced guest ppp-up 192.0.2.54
record 0 dnsmasq-after-new-publication root_b 'systemctl show -P MainPID dnsmasq.service'
cmp "$out/dnsmasq-before-isp.stdout" "$out/dnsmasq-after-new-publication.stdout"
query changed-isp-answer client tcp changed-isp.upstream.test 192.0.2.102
record 0 nat-after-redial guest nat-probe

record 0 before-repeat root_b 'systemctl show -p InvocationID dae.service dnsmasq.service dotm-nftables-local-redirect.service'
apply 0 unchanged
record 0 after-repeat root_b 'systemctl show -p InvocationID dae.service dnsmasq.service dotm-nftables-local-redirect.service'
cmp "$out/before-repeat.stdout" "$out/after-repeat.stdout"
record 0 force-invalid on_a 'cat >> hosts/lab.rb' <<'RUBY'
file "/etc/dnsmasq.conf", content: force("unrecognized-dnsmasq-setting\n")
RUBY
apply 1 native-rejection
grep -Fq 'validation failed' "$out/native-rejection.stdout" "$out/native-rejection.stderr"
record 0 after-rejection root_b 'systemctl show -p InvocationID dae.service dnsmasq.service dotm-nftables-local-redirect.service'
cmp "$out/before-repeat.stdout" "$out/after-rejection.stdout"
authorize enable-after-rejection
query previous-still-serving client udp invalid-keeps-previous.exercise.proxy.test 192.0.2.99

record 0 withdrawal-input on_a 'cat > hosts/lab.rb' <<'RUBY'
include_file "base.rb"
use_module "network/nftables", role: :gateway,
  source_nat: {lan_to_ppp: {in_interface: "dns273-lan", out_interface: "dns273-ppp", source: "10.73.0.0/24"}},
  local_redirect: { dns_entry: nil }
systemd.disable "dae.service", scope: :system
RUBY
record 0 withdrawal-plan on_a 'dotm plan --host lab --sudo --json'
record 0 withdrawal-build on_a 'dotm build --host lab --json'
archive=$(python3 -c 'import json, sys; print(json.load(sys.stdin)["path"])' < "$out/withdrawal-build.stdout")
on_a "cat -- $(printf '%q' "$archive")" > "$out/withdrawal.bundle"
python3 - "$out/withdrawal-plan.stdout" "$out/withdrawal.bundle" > "$out/withdrawal.frame" <<'PY'
import hashlib
import json
from pathlib import Path
import sys

report, = json.loads(Path(sys.argv[1]).read_text())["hosts"]
bundle = Path(sys.argv[2]).read_bytes()
digest = hashlib.sha256(bundle).hexdigest()
assert report["bundle_sha256"] == digest
remove = {
    "/etc/NetworkManager/conf.d/50-dotm-static-dns.conf",
    "/etc/dotm-nftables/local-redirect-health",
    "/etc/dotm-nftables/local-redirect.nft",
    "/etc/resolv.conf",
}
assert remove <= {row["path"] for row in report["delete_candidates"]}, report
decisions = [
    dict(path=row["path"], fingerprint=row["fingerprint"], action="delete" if row["path"] in remove else "keep")
    for row in report["delete_candidates"]
]
header = dict(frame_version=1, expect_sha256=digest, bundle_size=len(bundle), delete_decisions=decisions)
sys.stdout.buffer.write(json.dumps(header).encode() + b"\n" + bundle)
PY
record 0 withdrawal-apply root_b 'dotm apply --bundle - --json' < "$out/withdrawal.frame"
record 0 withdrawal-state root_b "bash -ec 'test ! -e $guard;
    if systemctl is-active --quiet $redirect; then exit 1; fi;
    tables=\$(nft list tables);
    if grep -Fxq \"table ip dotm_local_redirect\" <<< \"\$tables\"; then exit 1; fi;
    nft list table ip dotm_nat; test ! -e /etc/resolv.conf;
    test ! -e /etc/NetworkManager/conf.d/50-dotm-static-dns.conf'"
record 0 nat-after-withdrawal guest nat-probe
record 0 resolver-recovery guest restore-resolver
