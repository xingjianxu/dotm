#!/usr/bin/env bash
set -euo pipefail
umask 077

[[ $# == 1 && -f $1/current/ssh_config ]] || {
    echo 'Usage: pppoe-pd-module.sh /data/dotm/runs/<fresh-arch-vm-a-run>' >&2
    exit 2
}
config=$1/current/ssh_config
out=$(mktemp -d "$1/pppoe-pd-module.XXXXXXXX")
sources=$(cd "$(dirname "$0")" && pwd)
fixture=/run/dotm-pppoe-e2e
isp4=dotm-pppoe-e2e-isp4.service
isp6=dotm-pppoe-e2e-isp6.service
ppp=ppp@pd_lab.service
pd=dotm-pppoe-pd_lab-pd.service
pd_config=/etc/ppp/dotm-pd_lab-pd.conf
pd_gate=/etc/systemd/system/ppp@pd_lab.service.wants/$pd
wan=dotm-pppoe-isp
lan=dotm-pppoe-lan
prefix60=2001:db8:1234:5673
renumbered=2001:db8:1234:5683
prefix64=2001:db8:1234:5690
password=dotm-e2e-pd-fixture
printf 'Evidence directory %s\n' "$out"

remote() { timeout 180 ssh -T -o BatchMode=yes -o ConnectTimeout=5 -F "$config" "$@"; }
source "$sources/age-fixture.sh"
workspace=$(remote a 'mktemp -d /var/tmp/dotm-pppoe-pd.XXXXXXXX')
on_a() { remote a "cd '$workspace' && $1"; }
root_a() { local cmd; printf -v cmd '%q' "$1"; remote admin-a "sudo -n bash -o pipefail -c $cmd"; }
guest() { root_a "bash '$fixture/pd-guest.sh' $*"; }
pppoe() { root_a "bash '$fixture/guest.sh' $*"; }
installed=false
finish() {
    if "$installed"; then
        guest diagnostics > "$out/diagnostics.stdout" 2> "$out/diagnostics.stderr" || true
        guest cleanup > "$out/cleanup.stdout" 2> "$out/cleanup.stderr" || true
    fi
    on_a "rm -rf -- '$workspace'" || true
}
trap finish EXIT

record() {
    local expected=$1 label=$2 actual=0
    shift 2
    "$@" > "$out/$label.stdout" 2> "$out/$label.stderr" || actual=$?
    printf '%s\t%s\t%s\n' "$label" "$expected" "$actual" | tee -a "$out/status"
    if [[ $actual != "$expected" ]]; then
        printf 'Unexpected exit status for %s. See %s\n' "$label" "$out" >&2
        return 1
    fi
}

write_host() {
    local pd_settings=$1 firewall=$2
    on_a 'cat > hosts/lab.rb' <<RUBY
use_module "network/pppoe",
  name: "pd_lab", interface: "doe-wan", ifname: "doe-ppp", username: "dotm-e2e",
  password_secret: "@/secrets/pd-password.age", auth: :chap, ipv6: true,
  route_metric: 2000, holdoff: 1, lcp_echo_interval: 2, lcp_echo_failure: 3,
  lcp_echo_adaptive: false, service_name: "dotm-lab", ac_name: "dotm-isp",
  padi_timeout: 1, padi_attempts: 2,
  extra_config: ["lcp-restart 1", "noccp", "noipdefault"]$pd_settings
use_module "system/base",
  sysctl: { "net.ipv6.conf.all.forwarding" => 1 },
  extra_config: "-net/ipv6/conf/doe-ppp/accept_ra = 2"
use_module "network/dnsmasq", role: :router, pools: {
  lan: {interface: "doe-lan", ipv6: {prefix: :interface, mode: :ra_only}}
}
$firewall
RUBY
}

apply() { record 0 "$1" on_a 'dotm apply --host lab --json'; }
snapshot() { record 0 "$1" guest snapshot; }
keep_withdrawn_files() {
    record 0 disable-plan on_a 'dotm plan --host lab --json'
    record 0 disable-build on_a 'dotm build --host lab --json'
    local archive
    archive=$(python3 -c 'import json, sys; print(json.load(sys.stdin)["hosts"][0]["path"])' < "$out/disable-build.stdout")
    on_a "cat -- $(printf '%q' "$archive")" > "$out/disable.bundle"
    python3 - "$out" "$pd_config" "$pd_gate" > "$out/disable.frame" <<'PYFRAME'
import hashlib
import json
from pathlib import Path
import sys

out, config, gate = sys.argv[1:]
path = Path(out)
plan, = json.loads((path / "disable-plan.stdout").read_text())["hosts"]
bundle = (path / "disable.bundle").read_bytes()
digest = hashlib.sha256(bundle).hexdigest()
assert plan["bundle_sha256"] == digest
candidates = plan["delete_candidates"]
assert {config, gate} <= {item["path"] for item in candidates}, candidates
header = dict(frame_version=1, expect_sha256=digest, bundle_size=len(bundle), delete_decisions=[
    dict(path=item["path"], fingerprint=item["fingerprint"], action="keep")
    for item in candidates
])
sys.stdout.buffer.write(json.dumps(header).encode() + b"\n" + bundle)
PYFRAME
    record 0 disable-keep-files root_a 'dotm __target --mode apply --json' < "$out/disable.frame"
}
start_isp() { printf '%s\n' "$password" | record 0 "$1" pppoe isp chap; }
firewall_for() {
    cat <<RUBY
use_module "network/nftables", role: :gateway, input_policy: :drop, allow_input: {
    fixture_ssh: {interface: "eth0", protocol: :tcp, ports: 22},
    wan_dhcpv6: {interface: "doe-ppp", source: "fe80::/10", protocol: :udp, ports: 546}
  },
  ipv6_forward_policy: :drop, ipv6_forward: {
    lan_to_wan: {in_interface: "doe-lan", out_interface: "doe-ppp"},
    public_https: {in_interface: "doe-ppp", out_interface: "doe-lan",
                   destination: "$1::20", protocol: :tcp, ports: 443}
  }
RUBY
}

record 0 environment remote a \
    'sha256sum /usr/bin/dotm && pacman -Q dotm ppp rp-pppoe dhcpcd iproute2 dnsmasq nftables age python &&
     ruby --disable-gems -rerb -e "puts RUBY_VERSION" && uname -r'
grep -Eq '^3\.4\.[0-9]+$' "$out/environment.stdout"
root_a "test ! -e '$fixture' && install -d -o root -g root -m 0700 '$fixture'"
tar -C "$sources/pppoe" -cf - guest.sh pd-guest.sh isp6.py router-advertisement.py servers.py | root_a "tar -xf - -C '$fixture'"
installed=true
record 0 setup guest setup
record 0 age seed_age_fixture "$workspace" a
record 0 bind root_a 'dotm config set host lab'
printf '%s\n' "$password" | record 0 password on_a 'dotm secret encrypt secrets/pd-password.age'
start_isp isp

write_host '' ''
apply default
record 0 default-ipv4 pppoe uplink
record 0 default-wan-ra guest wan-ra
record 0 default-no-pd root_a "! systemctl is-active --quiet '$pd' && test ! -e '$pd_config' &&
    ! journalctl -b --no-pager -o cat -u '$isp6' | grep -q 'DHCPv6 type='"
record 0 default-no-delegated-address guest no-global

# Apply PD to an already connected PPP interface. The ISP initially has no PD lease.
write_host ', dhcpv6_pd: {downstream: {"doe-lan" => 3}, package: nil}' ''
apply enable-pd
record 0 solicit-no-prefix guest traffic 1 none
record 0 no-prefix-diagnostic root_a "journalctl -b --no-pager -o cat -u '$pd' | grep -F 'No Prefix Available'"
record 0 no-prefix-ipv4 pppoe uplink
record 0 no-prefix-wan-ra guest wan-ra
cmp <(tail -n 1 "$out/default-wan-ra.stdout") <(tail -n 1 "$out/no-prefix-wan-ra.stdout")
record 0 no-prefix-no-delegated-address guest no-global
record 0 pd-only-request root_a "journalctl -b --no-pager -o cat -u '$isp6' | grep -Eq 'options=([0-9]+,)*25(,| )' &&
    ! journalctl -b --no-pager -o cat -u '$isp6' | grep -Eq 'options=([0-9]+,)*(3|4)(,| )'"

record 0 offer-60 guest offer 2001:db8:1234:5670::/60
record 0 delegated-60 guest delegated "$prefix60"
record 0 renew-60 guest traffic 5 2001:db8:1234:5670::/60
snapshot before-repeat
apply repeat
snapshot after-repeat
cmp "$out/before-repeat.stdout" "$out/after-repeat.stdout"

record 0 pd-before-expiry-60 root_a "systemctl show '$pd' -p InvocationID"
record 0 ppp-before-expiry-60 root_a "systemctl show '$ppp' -p InvocationID -p MainPID"
record 0 stop-renewals-60 guest offer silent60
record 0 rebind-60 guest traffic 6 silent60
record 0 expired-prefix-60-gone guest no-prefix "$prefix60" 2001:db8:1234:5670::/60
record 0 expired-ra-60 guest lan-ra fd00:490 "$prefix60"
record 0 preserved-after-expiry-60 guest preserved
record 0 reoffer-60 guest offer 2001:db8:1234:5670::/60
record 0 restored-after-expiry-60 guest delegated "$prefix60"
record 0 pd-after-expiry-60 root_a "systemctl show '$pd' -p InvocationID"
record 0 ppp-after-expiry-60 root_a "systemctl show '$ppp' -p InvocationID -p MainPID"
cmp "$out/ppp-before-expiry-60.stdout" "$out/ppp-after-expiry-60.stdout"
if cmp -s "$out/pd-before-expiry-60.stdout" "$out/pd-after-expiry-60.stdout"; then
    echo "The DHCPv6-PD service did not restart after lease expiry" >&2
    exit 1
fi

record 0 offer-new-60 guest offer 2001:db8:1234:5680::/60
record 0 delegated-renumbered guest delegated "$renumbered"
record 0 old-60-gone guest no-prefix "$prefix60" 2001:db8:1234:5670::/60
record 0 renumbered-ra guest lan-ra "$renumbered" "$prefix60"
record 0 disconnect-60 root_a "systemctl stop '$isp4'"
record 0 ppp-down-60 pppoe down
record 0 disconnected-prefix-60-gone guest no-prefix "$renumbered" 2001:db8:1234:5680::/60
start_isp reconnect-60
record 0 reconnected-prefix-60 guest delegated "$renumbered"
record 0 send-no-prefix guest offer none
record 0 withdraw-no-prefix guest no-prefix "$renumbered" 2001:db8:1234:5680::/60
record 0 withdraw-no-prefix-ipv4 pppoe uplink
record 0 preserved-after-no-prefix guest preserved

record 0 offer-64 guest offer "$prefix64::/64"
record 0 ppp-before-pd-change root_a "systemctl show '$ppp' -p InvocationID -p MainPID"
write_host ', dhcpv6_pd: {downstream: {"doe-lan" => 0}}' "$(firewall_for "$prefix64")"
apply switch-to-64
record 0 ppp-after-pd-change root_a "systemctl show '$ppp' -p InvocationID -p MainPID"
cmp "$out/ppp-before-pd-change.stdout" "$out/ppp-after-pd-change.stdout"
record 0 delegated-64 guest delegated "$prefix64"
record 0 renew-64 guest traffic 5 "$prefix64::/64"
record 0 stop-renewals guest offer silent64
record 0 retry-expired guest traffic 6 silent64
record 0 expired-prefix-gone guest no-prefix "$prefix64"
record 0 expired-ra guest lan-ra fd00:490 "$prefix64"
record 0 preserved-after-expiry guest preserved
record 0 reoffer-64 guest offer "$prefix64::/64"
record 0 restored-after-expiry guest delegated "$prefix64"

record 0 disconnect root_a "systemctl stop '$isp4'"
record 0 ppp-down pppoe down
record 0 disconnected-prefix-gone guest no-prefix "$prefix64"
record 0 disconnected-preserved guest preserved
start_isp reconnect
record 0 reconnected-ipv4 pppoe uplink
record 0 reconnected-wan-ra guest wan-ra
record 0 reconnected-prefix guest delegated "$prefix64"

record 0 servers guest servers "$prefix64"
record 0 lan-to-wan guest probe "$lan" 2001:db8:260::1 443 "$prefix64::20"
record 0 wan-to-allowed-destination-and-port guest probe "$wan" "$prefix64::20" 443 2001:db8:260::2
record 3 wan-to-other-port guest probe "$wan" "$prefix64::20" 8443 2001:db8:260::2
record 3 wan-to-other-protocol guest probe "$wan" "$prefix64::20" 443 2001:db8:260::2 udp
record 3 wan-to-other-host guest probe "$wan" "$prefix64::21" 443 2001:db8:260::2
record 0 management-unchanged guest preserved
write_host ', dhcpv6_pd: nil' "$(firewall_for "$prefix64")"
keep_withdrawn_files
record 0 retained-config-stopped root_a "test -f '$pd_config' && test ! -L '$pd_gate' && ! systemctl is-active --quiet '$pd'"
record 0 disabled-prefix-gone guest no-prefix "$prefix64"
record 0 disabled-external-resources guest preserved
record 0 disabled-disconnect root_a "systemctl stop '$isp4'"
record 0 disabled-ppp-down pppoe down
start_isp disabled-reconnect
record 0 disabled-reconnected-ipv4 pppoe uplink
record 0 disabled-reconnected-wan-ra guest wan-ra
record 0 no-pd-after-disabled-reconnect root_a "test -f '$pd_config' && test ! -L '$pd_gate' && ! systemctl is-active --quiet '$pd'"
record 0 no-prefix-after-disabled-reconnect guest no-prefix "$prefix64"
printf 'PPPoE DHCPv6-PD acceptance passed. Reports in %s\n' "$out"
