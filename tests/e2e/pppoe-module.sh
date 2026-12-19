#!/usr/bin/env bash
set -euo pipefail
umask 077

[[ $# == 1 && -f $1/current/ssh_config ]] || {
    echo 'Usage: pppoe-module.sh /data/dotm/runs/<fresh-arch-vm-a-run>' >&2
    exit 2
}
config=$1/current/ssh_config
out=$(mktemp -d "$1/pppoe-module.XXXXXXXX")
sources=$(cd "$(dirname "$0")" && pwd)
fixture=/run/dotm-pppoe-e2e
peer=/etc/ppp/peers/dotm_pppoe
backup=/etc/ppp/peers/.dotm_pppoe.bak
service=ppp@dotm_pppoe.service
ipv6_service=dotm-pppoe-ipv6.service
isp=dotm-pppoe-e2e-isp4.service
mss_config=/etc/ppp/dotm-mss.nft
mss_service=/etc/systemd/system/dotm-pppoe-mss.service
printf 'Evidence directory %s\n' "$out"

remote() { timeout 180 ssh -T -o BatchMode=yes -o ConnectTimeout=5 -F "$config" "$@"; }
source "$sources/age-fixture.sh"
workspace=$(remote a 'mktemp -d /var/tmp/dotm-pppoe.XXXXXXXX')
on_a() { remote a "cd '$workspace' && $1"; }
root_a() { remote admin-a "sudo -n $1"; }
guest() { root_a "bash '$fixture/guest.sh' $*"; }
installed=false
finish() {
    local status=$?
    if "$installed"; then
        guest diagnostics > "$out/diagnostics.stdout" 2> "$out/diagnostics.stderr" || true
        guest cleanup >> "$out/cleanup.stdout" 2> "$out/cleanup.stderr" || true
    fi
    on_a "rm -rf -- '$workspace'" || true
    return "$status"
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
    local auth=$1 enabled=$2 restart=$3 mtu=$4 ipv6=$5 pd=$6
    local dns=${7:-} maxfail=${8:-0} clamp=${9:-} ifname=${10:-doe-ppp}
    on_a 'cat > hosts/lab.rb' <<RUBY
use_module "network/pppoe",
  interface: "doe-wan", ifname: "$ifname", username_secret: "@/secrets/pppoe-user.age",
  password_secret: "@/secrets/pppoe-password.age", auth: :$auth,
  enabled: $enabled, restart_on_change: $restart,
  mtu: $mtu, mru: $mtu, persist: true, holdoff: 1, maxfail: $maxfail,
  lcp_echo_interval: 2, lcp_echo_failure: 3, lcp_echo_adaptive: false,
  service_name: "dotm-lab", ac_name: "dotm-isp", padi_timeout: 1, padi_attempts: 2,
  default_route: true, route_metric: 2000,
  ${dns:+use_peer_dns: $dns,} ${clamp:+clamp_mss: $clamp,}
  ipv6: $ipv6, prefix_delegation: $pd,
  extra_config: ["# E2E extension", "lcp-restart 1", "noccp", "noipdefault"]
RUBY
}

lan_configuration() {
    on_a 'cat >> hosts/lab.rb' <<'RUBY'
use_module "network/dnsmasq", role: :router, pools: {
  lan: {interface: "doe-lan", ipv6: {prefix: :interface, mode: :ra_only}}
}
RUBY
}

plan() { record "$1" "$2" on_a 'dotm plan --host lab --sudo --json'; }
apply() { record "$1" "$2" on_a 'dotm apply --host lab --sudo --json'; }
apply_withdrawals() {
    local label=$1 archive
    shift
    plan 0 "$label-plan"
    record 0 "$label-build" on_a 'dotm build --host lab'
    archive=$(python3 -c 'import json, sys; print(json.load(sys.stdin)["path"])' < "$out/$label-build.stdout")
    on_a "cat -- $(printf '%q' "$archive")" > "$out/$label.bundle"
    python3 - "$out/$label-plan.stdout" "$out/$label.bundle" "$@" > "$out/$label.frame" <<'PY'
import hashlib
import json
import sys
from pathlib import Path

host, = json.loads(Path(sys.argv[1]).read_text())["hosts"]
bundle = Path(sys.argv[2]).read_bytes()
digest = hashlib.sha256(bundle).hexdigest()
assert host["bundle_sha256"] == digest
candidates = host["delete_candidates"]
assert set(sys.argv[3:]) <= {item["path"] for item in candidates}, candidates
header = dict(frame_version=1, expect_sha256=digest, bundle_size=len(bundle), delete_decisions=[
    dict(path=item["path"], fingerprint=item["fingerprint"], action="delete")
    for item in candidates
])
sys.stdout.buffer.write(json.dumps(header).encode() + b"\n" + bundle)
PY
    record 0 "$label-apply" root_a 'dotm apply --bundle - --json' < "$out/$label.frame"
}
pid() { root_a "systemctl show '$service' -p MainPID --value"; }
link_mtu() { root_a 'ip -json link show dev doe-ppp' | python3 -c 'import json, sys; print(json.load(sys.stdin)[0]["mtu"])'; }
snapshot() { record 0 "$1" guest snapshot; }

with_password() {
    local value=$1
    shift
    printf '%s\r\n' "$value" | "$@"
}

restart_isp() {
    local label=$1
    shift
    record 0 "$label-disconnect" root_a "systemctl stop '$isp'"
    record 0 "$label-down" guest down
    with_password "$new_password" record 0 "$label-isp" guest isp chap "$@"
    record 0 "$label-uplink" guest uplink
}

rotated_marker=dotm-e2e-pppoe-rotated
initial_marker=dotm-e2e-pppoe-initial
old_password="$initial_marker "'# \"w\a with spaces '
new_password="$rotated_marker "' \quote"# 新 '
record 0 environment remote a \
    'sha256sum /usr/bin/dotm && pacman -Q dotm ppp rp-pppoe dhcpcd dnsmasq iproute2 networkmanager age python nftables tcpdump &&
     ruby --disable-gems -rerb -e "puts RUBY_VERSION" && uname -r'
grep -Eq '^3\.4\.[0-9]+$' "$out/environment.stdout"
root_a "install -d -o root -g root -m 0700 '$fixture'"
tar -C "$sources/pppoe" -cf - guest.sh isp6.py dns_events.py tcp_probe.py | root_a "tar -xf - -C '$fixture'"
installed=true
printf '# Original peer before dotm takeover\n' | record 0 fixture guest setup
record 0 age seed_age_fixture "$workspace" a
record 0 bind root_a 'dotm config set host lab'
printf '%s\n' 'dotm-e2e' | record 0 username on_a 'dotm secret set secrets/pppoe-user.age'
with_password "$old_password" record 0 password on_a 'dotm secret set secrets/pppoe-password.age'
with_password "$old_password" record 0 isp-pap guest isp pap 192.0.2.53 192.0.2.54

write_host pap true false 1492 false nil
on_a 'cat >> hosts/lab.rb' <<'RUBY'
file "/etc/ppp/peers/dotm_pppoe", content: force("plugin pppoe.so\nnot-a-valid-pppd-option\n")
RUBY
apply 1 invalid-peer
grep -Fq 'validation failed' "$out/invalid-peer.stdout" "$out/invalid-peer.stderr"
record 0 original-preserved root_a "bash -ec 'cmp $peer $fixture/prior-peer && test ! -e $backup'"

write_host pap true false 1492 false nil
plan 0 pap-plan
apply 0 pap-apply
record 0 primary-service root_a "systemctl is-enabled '$service'"
record 0 pap-uplink guest uplink
record 0 native-pppd-without-dns guest native-pppd none
record 0 pap-server-log root_a "journalctl -b --no-pager -u '$isp'"
grep -Ei 'authenticated with PAP|PAP peer authentication succeeded' "$out/pap-server-log.stdout"
record 0 peer-ownership root_a "stat -c '%U:%G:%a' '$peer'"
grep -Fx 'root:root:600' "$out/peer-ownership.stdout"
record 0 backup root_a "bash -ec 'test -f $backup && dotm decrypt $backup | cmp $fixture/prior-peer -'"
record 0 native-options root_a "grep -Ex 'lcp-restart 1|noccp|noipdefault' '$peer'"
test "$(wc -l < "$out/native-options.stdout")" -eq 3
record 0 routes guest routes
grep -E 'default .*dev doe-ppp .*metric 2000' "$out/routes.stdout"
grep -E 'default .*dev eth0 ' "$out/routes.stdout"
record 0 management-default guest management
record 0 mss-default-off guest mss-off

snapshot repeat-before
apply 0 repeat
snapshot repeat-after
cmp "$out/repeat-before.stdout" "$out/repeat-after.stdout"

printf '%s\n' "$initial_marker" "extra line" | record 0 invalid-password on_a 'dotm secret set secrets/pppoe-password.age'
apply 3 invalid-password-apply
grep -Fq 'ppp_word' "$out/invalid-password-apply.stdout" "$out/invalid-password-apply.stderr"
snapshot invalid-password-after
cmp "$out/repeat-after.stdout" "$out/invalid-password-after.stdout"
with_password "$old_password" record 0 password-restored on_a 'dotm secret set secrets/pppoe-password.age'

first_pid=$(pid)
write_host pap true false 1422 false nil
apply 0 no-immediate-restart
test "$(pid)" = "$first_pid"
test "$(link_mtu)" = 1492
write_host pap true true 1440 false nil
apply 0 immediate-restart
record 0 immediate-uplink guest uplink
test "$(pid)" != "$first_pid"
test "$(link_mtu)" = 1440
snapshot explicit-repeat-before
apply 0 explicit-repeat
snapshot explicit-repeat-after
cmp "$out/explicit-repeat-before.stdout" "$out/explicit-repeat-after.stdout"

retry_pid=$(pid)
record 0 disconnect root_a "systemctl stop '$isp'"
record 0 disconnected guest down
with_password "$old_password" record 0 isp-pap-restart guest isp pap
record 0 redial guest uplink
test "$(pid)" = "$retry_pid"

write_host pap false false 1492 false nil
apply 0 manually-stopped
record 0 manually-down guest down
with_password "$new_password" record 0 isp-chap guest isp chap
with_password "$new_password" record 0 rotated-password on_a 'dotm secret set secrets/pppoe-password.age'
record 0 isp6 guest isp6
record 0 offered-56 guest prefix 2001:db8:5600:100::/56
write_host chap true false 1492 true '{interface: "doe-lan", prefix_length: 56, subnet_id: 3}'
lan_configuration
apply 0 dual-stack
record 0 chap-uplink guest uplink
record 0 chap-server-log root_a "journalctl -b --no-pager -u '$isp'"
grep -Ei 'authenticated with CHAP|CHAP peer authentication succeeded' "$out/chap-server-log.stdout"
record 0 ipv6-uplink guest ipv6
record 0 lan-56 guest lan 2001:db8:5600:103
record 0 renew-56 guest renew
record 0 lan-56-renewed guest lan 2001:db8:5600:103

record 0 offered-60 guest prefix 2001:db8:6000:120::/60
record 0 renumber-60 guest lan 2001:db8:6000:123
record 0 old-56-removed guest no-prefix 2001:db8:5600:103
record 0 offered-64 guest prefix 2001:db8:6400:101::/64
write_host chap true true 1492 true '{interface: "doe-lan", prefix_length: 64, subnet_id: 0}'
lan_configuration
apply 0 restart-64
record 0 lan-64 guest lan 2001:db8:6400:101
record 0 old-60-removed guest no-prefix 2001:db8:6000:123

record 0 offer-no-prefix guest prefix
record 0 old-64-removed guest no-prefix 2001:db8:6400:101
record 0 no-prefix-ipv4 guest uplink

record 0 offered-64-again guest prefix 2001:db8:6400:101::/64
record 0 lan-64-again guest lan 2001:db8:6400:101
record 0 pd-disconnect root_a "systemctl stop '$isp'"
record 0 pd-down guest down
record 0 disconnected-prefix-cleanup guest no-prefix 2001:db8:6400:101
with_password "$new_password" record 0 isp-chap-restart guest isp chap
record 0 pd-redial guest uplink
record 0 renewed-prefix-after-redial guest lan 2001:db8:6400:101
record 0 management-dual-stack guest management

# Compare TCP probes across the live PPP link and an unrelated low-MTU outlet.
record 0 mss-test-routes guest mss-routes
record 0 mss-unclamped guest mss-probe forwarded 1460
write_host chap true false 1492 true '{interface: "doe-lan", prefix_length: 64, subnet_id: 0}' '' 0 true
lan_configuration
plan 0 mss-plan
apply 0 mss-apply
record 0 mss-live guest mss-snapshot
grep -Fq 'ActiveState=active' "$out/mss-live.stdout"
grep -Fq 'UnitFileState=enabled' "$out/mss-live.stdout"
record 0 mss-forwarded guest mss-probe forwarded 1452
record 0 mss-syn-ack guest mss-probe synack 1460
record 0 mss-local guest mss-probe local 1460
record 0 mss-other-outlet guest mss-probe other 1460
record 0 mss-ipv6 guest mss-probe ipv6 1460
apply 0 mss-repeat
record 0 mss-repeat-snapshot guest mss-snapshot
cmp "$out/mss-live.stdout" "$out/mss-repeat-snapshot.stdout"

mss_pid=$(pid)
write_host chap true false 1492 true '{interface: "doe-lan", prefix_length: 64, subnet_id: 0}' '' 0 true doe-mss-next
lan_configuration
apply 0 mss-update-outlet
test "$(pid)" = "$mss_pid"
record 0 mss-updated guest mss-snapshot
grep -Fq 'doe-mss-next' "$out/mss-updated.stdout"
record 0 mss-old-outlet guest mss-probe forwarded 1460
write_host chap true false 1492 true '{interface: "doe-lan", prefix_length: 64, subnet_id: 0}' '' 0 true
lan_configuration
apply 0 mss-restore-outlet
record 0 mss-restored-outlet guest mss-probe forwarded 1452
write_host chap true false 1492 true '{interface: "doe-lan", prefix_length: 64, subnet_id: 0}' '' 0 false
lan_configuration
apply 0 mss-stop
record 0 mss-stopped guest mss-off
apply_withdrawals mss-withdraw "$mss_config" "$mss_service"
record 0 mss-files-removed root_a "bash -ec 'test ! -e $mss_config && test ! -e $mss_service'"
record 0 mss-withdrawn-traffic guest mss-probe forwarded 1460

write_host chap true false 1492 true '{interface: "doe-lan", prefix_length: 64, subnet_id: 0}' '' 0 true
lan_configuration
apply 0 mss-before-direct-withdrawal
record 0 mss-direct-withdrawal-baseline guest mss-probe forwarded 1452
write_host chap true false 1492 true '{interface: "doe-lan", prefix_length: 64, subnet_id: 0}' '' 0 false
lan_configuration
apply_withdrawals mss-direct-withdrawal "$mss_config" "$mss_service"
record 0 mss-direct-withdrawal-off guest mss-off
record 0 mss-direct-withdrawal-files root_a "bash -ec 'test ! -e $mss_config && test ! -e $mss_service'"
record 0 mss-direct-withdrawal-traffic guest mss-probe forwarded 1460
record 0 mss-restored-routes guest mss-routes-cleanup

# The packaged PPP hooks may replace the VM's resolv.conf when no resolvconf binary
# is installed. Stop the link and verify the original management resolver returns.
record 0 dns-native-before guest dns-native-files
record 0 dns-background-isp-stop root_a "systemctl stop '$isp'"
record 0 dns-background-down guest down
with_password "$new_password" record 0 dns-isp guest isp chap 192.0.2.53 192.0.2.54
write_host chap true true 1492 false nil :system
printf '%s\n' 'systemd.disable "dnsmasq.service", scope: :system' | on_a 'cat >> hosts/lab.rb'
apply_withdrawals isp-dns /etc/ppp/dotm-ipv6.conf
record 0 ipv6-service-removed guest ipv6-down
record 0 disabled-ipv6-prefix-removed guest no-prefix 2001:db8:6400:101
record 0 isp-dns-uplink guest uplink
record 0 native-pppd-system-dns guest native-pppd system
record 0 negotiated-dns guest dns-system 192.0.2.53 192.0.2.54
dns_pid=$(pid)
restart_isp dns-system-redial 192.0.2.57 192.0.2.58
test "$(pid)" = "$dns_pid"
record 0 negotiated-dns-redial guest dns-system 192.0.2.57 192.0.2.58
restart_isp dns-system-one 192.0.2.55 0.0.0.0
test "$(pid)" = "$dns_pid"
record 0 negotiated-dns-single guest dns-system 192.0.2.55
restart_isp dns-system-no-dns
test "$(pid)" = "$dns_pid"
record 0 dns-system-no-dns-management guest management-wait
record 0 dns-system-local-hook-setup guest local-ip-up-setup
restart_isp dns-system-return 192.0.2.57 192.0.2.58
record 0 dns-system-returned guest dns-system 192.0.2.57 192.0.2.58
record 0 dns-system-local-hook-once guest local-ip-up-once

write_host chap false false 1492 false nil true
apply 0 stop-dns
record 0 dns-restored guest management
write_host chap true true 1492 false nil true
apply 0 legacy-system
record 0 legacy-system-uplink guest uplink
record 0 negotiated-dns-legacy guest dns-system 192.0.2.57 192.0.2.58
write_host chap false false 1492 false nil :system
apply 0 stop-legacy-dns
record 0 legacy-dns-restored guest management
record 0 dns-bind-fails-closed guest bind-failure

record 0 watch-dns guest dns-watch-start
write_host chap true true 1492 false nil '"/run/pppoe-dns.conf"'
plan 0 dns-file-plan
apply 0 dns-file
record 0 dns-file-uplink guest uplink
record 0 native-pppd-file-dns guest native-pppd file
record 0 dns-file-pair guest dns-file 192.0.2.57 192.0.2.58
grep -Fx 'root:root:644' "$out/dns-file-pair.stdout"
record 0 dns-file-management guest management
dns_pid=$(pid)

record 0 dns-file-disconnect root_a "systemctl stop '$isp'"
record 0 dns-file-down guest down
record 0 dns-file-removed guest dns-absent
# With only one ms-dns option pppd offers it twice. A second, zero address
# makes the ISP reject the secondary option instead.
with_password "$new_password" record 0 dns-file-isp-one guest isp chap 192.0.2.55 0.0.0.0
record 0 dns-file-redial-uplink guest uplink
test "$(pid)" = "$dns_pid"
record 0 dns-file-one guest dns-file 192.0.2.55
record 0 dns-file-one-management guest management
restart_isp dns-file-no-dns
test "$(pid)" = "$dns_pid"
record 0 dns-file-no-stale-addresses guest dns-absent
record 0 dns-file-no-dns-management guest management
restart_isp dns-file-return 192.0.2.56 0.0.0.0
test "$(pid)" = "$dns_pid"
record 0 dns-file-returned guest dns-file 192.0.2.56

write_host chap true false 1492 false nil :none
apply 0 dns-file-withdraw-without-restart
test "$(pid)" = "$dns_pid"
record 0 dns-file-withdrawn-without-restart guest dns-absent
record 0 old-pppd-keeps-private-bind guest native-pppd file
restart_isp dns-withdrawn-same-pppd 192.0.2.56 192.0.2.57
test "$(pid)" = "$dns_pid"
record 0 dns-file-not-republished guest dns-absent
record 0 dns-withdrawn-management guest management
write_host chap true true 1492 false nil '"/run/pppoe-dns.conf"'
apply 0 dns-file-resume
record 0 dns-file-resume-uplink guest uplink
record 0 dns-file-resumed guest dns-file 192.0.2.56 192.0.2.57
record 0 dns-file-overwritten-externally guest dns-external

write_host chap true true 1492 false nil :none
apply 0 dns-none
record 0 dns-none-uplink guest uplink
record 0 dns-none-management guest management
record 0 dns-file-external-preserved guest dns-file 203.0.113.53
record 0 dns-file-external-cleanup guest dns-external-cleanup
dns_pid=$(pid)
write_host chap true true 1492 false nil false
apply 0 dns-legacy-none
test "$(pid)" = "$dns_pid"
restart_isp dns-legacy-none-redial 192.0.2.59 192.0.2.60
record 0 dns-legacy-none-management guest management
record 0 dns-legacy-none-no-output guest dns-absent
record 0 watch-dns-report guest dns-watch-report
# Linking a completed temporary file emits create. Renaming it emits moved-to.
# Writing the destination directly would also emit close-write.
test "$(grep -Ec '^(create|moved-to) /run/pppoe-dns\.conf$' "$out/watch-dns-report.stdout")" -eq 5
test "$(grep -Fxc 'delete /run/pppoe-dns.conf' "$out/watch-dns-report.stdout")" -eq 4
test "$(wc -l < "$out/watch-dns-report.stdout")" -eq 9
record 0 dns-native-after guest dns-native-files
cmp "$out/dns-native-before.stdout" "$out/dns-native-after.stdout"

record 0 unavailable-isp root_a "systemctl stop '$isp'"
write_host chap true true 1492 false nil false 2
apply 0 retry-limit-apply
record 0 retry-exhausted guest failed
write_host chap false false 1492 false nil
apply 0 enablement-cleared

# Exercise Arch's packaged registration hook with openresolv present. Its
# subscriber writes a fixture file so the VM's management DNS stays available.
record 0 openresolv-install root_a 'pacman -S --needed --noconfirm openresolv'
record 0 openresolv-setup guest openresolv-setup
with_password "$new_password" record 0 openresolv-isp guest isp chap 192.0.2.53 192.0.2.54
write_host chap true true 1492 false nil :system
apply 0 openresolv-apply
record 0 openresolv-uplink guest uplink
record 0 openresolv-pair guest openresolv-dns 192.0.2.53 192.0.2.54
dns_pid=$(pid)
restart_isp openresolv-one 192.0.2.55 0.0.0.0
test "$(pid)" = "$dns_pid"
record 0 openresolv-single guest openresolv-dns 192.0.2.55
restart_isp openresolv-no-dns
test "$(pid)" = "$dns_pid"
record 0 openresolv-no-stale-dns guest openresolv-absent
restart_isp openresolv-restored 192.0.2.56 192.0.2.57
test "$(pid)" = "$dns_pid"
record 0 openresolv-return guest openresolv-dns 192.0.2.56 192.0.2.57
write_host chap false false 1492 false nil :system
apply 0 openresolv-stop
record 0 openresolv-unregistered guest openresolv-absent
record 0 openresolv-management guest management

record 0 connection-log root_a "journalctl -b --no-pager -u '$service' -u '$ipv6_service'"
root_a "bash -ec '! grep -aFq \"$initial_marker\" /var/lib/dotm/state.db && ! grep -aFq \"$rotated_marker\" /var/lib/dotm/state.db'"
if grep -Fl -e "$initial_marker" -e "$rotated_marker" -- "$out"/*.stdout "$out"/*.stderr; then
    echo 'Credential appeared in a report or runtime log' >&2
    exit 1
fi

# Remove the module and accept its deletion candidates through the actual framed
# target interface. Explicitly disable the unit before removing its configuration.
on_a 'cat > hosts/lab.rb' <<'RUBY'
systemd.disable "ppp@dotm_pppoe.service", scope: :system
systemd.disable "dnsmasq.service", scope: :system
RUBY
apply_withdrawals withdrawal "$peer"
record 0 restore root_a "bash -ec 'test ! -e $peer && ! systemctl is-enabled --quiet $service &&
    dotm decrypt $backup -o $peer && cmp $peer $fixture/prior-peer'"
record 0 withdrawn-down guest down

printf 'PPPoE module acceptance passed. Reports in %s\n' "$out"
