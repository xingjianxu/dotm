#!/usr/bin/env bash
set -euo pipefail
source "$(dirname "$0")/original-fixture.sh"
umask 077

[[ $# == 1 && -f $1/current/ssh_config ]] || {
    echo 'Usage: pppoe-module.sh /data/dotm/runs/<fresh-arch-vm-a-run>' >&2
    exit 2
}
config=$1/current/ssh_config
out=$(mktemp -d "$1/pppoe-module.XXXXXXXX")
sources=$(cd "$(dirname "$0")" && pwd)
fixture=/run/dotm-pppoe-e2e
peer=/etc/ppp/peers/pppoe
dns_up_hook=/etc/ppp/ip-up.d/50-dotm-pppoe-dns.sh
dns_down_hook=/etc/ppp/ip-down.d/50-dotm-pppoe-dns.sh
dropin=/etc/systemd/system/ppp@pppoe.service.d/50-dotm-pppoe.conf
backup=/etc/ppp/peers/.pppoe.bak
service=ppp@pppoe.service
isp=dotm-pppoe-e2e-isp4.service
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
    local auth=$1 enabled=$2 restart=$3 mtu=$4 ipv6=$5
    local dns=${6:-} maxfail=${7:-0} ifname=${8:-doe-ppp} name=${9:-}
    on_a 'cat > hosts/lab.rb' <<RUBY
use_module "network/pppoe",
  ${name:+name: \"$name\",}
  interface: "doe-wan", ifname: "$ifname", username_secret: "@/secrets/pppoe-user.age",
  password_secret: "@/secrets/pppoe-password.age", auth: :$auth,
  enabled: $enabled, restart_on_change: $restart,
  mtu: $mtu, mru: $mtu, persist: true, holdoff: 1, maxfail: $maxfail,
  lcp_echo_interval: 2, lcp_echo_failure: 3, lcp_echo_adaptive: false,
  service_name: "dotm-lab", ac_name: "dotm-isp", padi_timeout: 1, padi_attempts: 2,
  default_route: true, route_metric: 2000,
  ${dns:+use_peer_dns: $dns,}
  ipv6: $ipv6,
  extra_config: ["# E2E extension", "lcp-restart 1", "noccp", "noipdefault"]
RUBY
}

plan() { record "$1" "$2" on_a 'dotm plan --host lab --json'; }
apply() { record "$1" "$2" on_a 'dotm apply --host lab --json'; }
apply_withdrawals() {
    local label=$1 archive
    shift
    plan 0 "$label-plan"
    record 0 "$label-build" on_a 'dotm build --json --host lab'
    archive=$(python3 -c 'import json, sys; print(json.load(sys.stdin)["hosts"][0]["path"])' < "$out/$label-build.stdout")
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
    record 0 "$label-apply" root_a 'dotm __target --mode apply --json' < "$out/$label.frame"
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
    'sha256sum /usr/bin/dotm && pacman -Q dotm ppp rp-pppoe iproute2 networkmanager age python &&
     ruby --disable-gems -rerb -e "puts RUBY_VERSION" && uname -r'
grep -Eq '^3\.4\.[0-9]+$' "$out/environment.stdout"
root_a "install -d -o root -g root -m 0700 '$fixture'"
tar -C "$sources/pppoe" -cf - guest.sh | root_a "tar -xf - -C '$fixture'"
installed=true
printf '# Original peer before dotm takeover\n' | record 0 fixture guest setup
record 0 age seed_age_fixture "$workspace" a
record 0 bind root_a 'dotm config set host lab'
printf '%s\n' 'dotm-e2e' | record 0 username on_a 'dotm secret encrypt secrets/pppoe-user.age'
with_password "$old_password" record 0 password on_a 'dotm secret encrypt secrets/pppoe-password.age'
with_password "$old_password" record 0 isp-pap guest isp pap 192.0.2.53 192.0.2.54

write_host pap true false 1492 false
on_a 'cat >> hosts/lab.rb' <<'RUBY'
file "/etc/ppp/peers/pppoe", content: force("plugin pppoe.so\nnot-a-valid-pppd-option\n")
RUBY
apply 1 invalid-peer
grep -Fq 'validation failed' "$out/invalid-peer.stdout" "$out/invalid-peer.stderr"
record 0 original-preserved root_a "bash -ec 'cmp $peer $fixture/prior-peer && test ! -e $backup'"

write_host pap true false 1492 false
plan 0 pap-plan
apply 0 pap-apply
backup=$(fixture_original_payload "$out/pap-apply.stdout" "$peer")
record 0 primary-service root_a "systemctl is-enabled '$service'"
record 0 pap-uplink guest uplink
record 0 native-pppd-without-dns guest native-pppd
record 0 pap-server-log root_a "journalctl -b --no-pager -u '$isp'"
grep -Ei 'authenticated with PAP|PAP peer authentication succeeded' "$out/pap-server-log.stdout"
record 0 peer-ownership root_a "stat -c '%U:%G:%a' '$peer'"
grep -Fx 'root:root:600' "$out/peer-ownership.stdout"
record 0 backup root_a "bash -ec 'test -f $backup && dotm secret decrypt $backup | cmp $fixture/prior-peer -'"
record 0 native-options root_a "grep -Ex 'lcp-restart 1|noccp|noipdefault' '$peer'"
test "$(wc -l < "$out/native-options.stdout")" -eq 3
record 0 routes guest routes
grep -E 'default .*dev doe-ppp .*metric 2000' "$out/routes.stdout"
grep -E 'default .*dev eth0 ' "$out/routes.stdout"
record 0 management-default guest management

snapshot repeat-before
apply 0 repeat
snapshot repeat-after
cmp "$out/repeat-before.stdout" "$out/repeat-after.stdout"

printf '%s\n' "$initial_marker" "extra line" | record 0 invalid-password on_a 'dotm secret encrypt secrets/pppoe-password.age'
apply 3 invalid-password-apply
grep -Fq 'ppp_word' "$out/invalid-password-apply.stdout" "$out/invalid-password-apply.stderr"
snapshot invalid-password-after
cmp "$out/repeat-after.stdout" "$out/invalid-password-after.stdout"
with_password "$old_password" record 0 password-restored on_a 'dotm secret encrypt secrets/pppoe-password.age'

first_pid=$(pid)
write_host pap true false 1422 false
apply 0 no-immediate-restart
test "$(pid)" = "$first_pid"
test "$(link_mtu)" = 1492
write_host pap true true 1440 false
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

write_host pap false false 1492 false
apply 0 manually-stopped
record 0 manually-down guest down

with_password "$new_password" record 0 isp-chap guest isp chap
with_password "$new_password" record 0 rotated-password on_a 'dotm secret encrypt secrets/pppoe-password.age'
write_host chap true false 1492 true
apply 0 ipv6cp-enabled
record 0 chap-uplink guest uplink
record 0 chap-server-log root_a "journalctl -b --no-pager -u '$isp'"
grep -Ei 'authenticated with CHAP|CHAP peer authentication succeeded' "$out/chap-server-log.stdout"
record 0 ipv6cp-peer-option root_a "grep -Fx '+ipv6' '$peer'"
record 0 ipv6cp-link-local guest ipv6-link-local
record 0 management-ipv6cp guest management

write_host chap true true 1492 false
apply 0 ipv6cp-disabled
record 0 ipv6cp-disabled-uplink guest uplink
record 0 ipv6cp-disabled-option root_a "grep -Fx 'noipv6' '$peer'"
record 0 ipv6cp-absent guest ipv6-absent

# Exercise Arch's packaged DNS hooks (fallback to /etc/resolv.conf when resolvconf is absent).
record 0 dns-native-before guest dns-native-files
restart_isp dns-system-isp 192.0.2.53 192.0.2.54
write_host chap true true 1492 false :system
apply 0 isp-dns
record 0 isp-dns-uplink guest uplink
record 0 native-pppd-system-dns guest native-pppd
record 0 negotiated-dns guest dns-system 192.0.2.53 192.0.2.54
write_host chap false false 1492 false :system
apply 0 stop-dns
record 0 dns-restored guest management

write_host chap true true 1492 false true
apply 0 legacy-system
record 0 legacy-system-uplink guest uplink
record 0 negotiated-dns-legacy guest dns-system 192.0.2.53 192.0.2.54
write_host chap false false 1492 false :system
apply 0 stop-legacy-dns
record 0 legacy-dns-restored guest management

# Exercise use_peer_dns: :file with minimal native ip-{up,down}.d hooks.
write_host chap true true 1492 false :file
apply 0 dns-file
record 0 dns-file-uplink guest uplink
record 0 dns-file-hooks root_a "stat -c '%U:%G:%a' '$dns_up_hook' '$dns_down_hook'"
test "$(grep -Fxc 'root:root:755' "$out/dns-file-hooks.stdout")" -eq 2
record 0 dns-file-initial guest dns-file 192.0.2.53 192.0.2.54
record 0 dns-file-management guest management
restart_isp dns-file-rotate-isp 192.0.2.55
record 0 dns-file-rotated guest dns-file 192.0.2.55
record 0 dns-file-rotated-management guest management
write_host chap false false 1492 false :file
apply 0 dns-file-stop
record 0 dns-file-down guest down
record 0 dns-file-cleared guest dns-file-absent
record 0 dns-file-stop-management guest management

with_password "$new_password" record 0 dns-file-restore-isp guest isp chap 192.0.2.53 192.0.2.54
write_host chap true true 1492 false :none
apply_withdrawals dns-none "$dns_up_hook" "$dns_down_hook"
record 0 dns-none-hooks-gone root_a "bash -ec 'test ! -e $dns_up_hook && test ! -e $dns_down_hook'"
record 0 dns-none-uplink guest uplink
record 0 dns-none-management guest management
dns_pid=$(pid)
write_host chap true true 1492 false false
apply 0 dns-legacy-none
test "$(pid)" = "$dns_pid"
record 0 dns-legacy-none-management guest management
record 0 dns-native-after guest dns-native-files
cmp "$out/dns-native-before.stdout" "$out/dns-native-after.stdout"

# Exercise Arch's packaged registration hook with openresolv present.
record 0 openresolv-install root_a 'pacman -S --needed --noconfirm openresolv'
record 0 openresolv-setup guest openresolv-setup
write_host chap true true 1492 false :system
apply 0 openresolv-apply
record 0 openresolv-uplink guest uplink
record 0 openresolv-pair guest openresolv-dns 192.0.2.53 192.0.2.54
write_host chap false false 1492 false :system
apply 0 openresolv-stop
record 0 openresolv-unregistered guest openresolv-absent
record 0 openresolv-management guest management

record 0 connection-log root_a "journalctl -b --no-pager -u '$service'"
root_a "bash -ec '! grep -aFq \"$initial_marker\" /var/lib/dotm/state/state.db && ! grep -aFq \"$rotated_marker\" /var/lib/dotm/state/state.db'"
if grep -Fl -e "$initial_marker" -e "$rotated_marker" -- "$out"/*.stdout "$out"/*.stderr; then
    echo 'Credential appeared in a report or runtime log' >&2
    exit 1
fi

# Remove the module and accept its deletion candidates through the actual framed
# target interface. Explicitly disable the unit before removing its configuration.
on_a 'cat > hosts/lab.rb' <<'RUBY'
systemd.disable "ppp@pppoe.service", scope: :system
RUBY
apply_withdrawals withdrawal "$peer" "$dropin"
record 0 restore root_a "bash -ec 'test ! -e $peer && test ! -e $dropin && ! systemctl is-enabled --quiet $service &&
    dotm secret decrypt $backup -o $peer && cmp $peer $fixture/prior-peer'"
record 0 withdrawn-down guest down

# Exercise custom name: "unicom_pppoe" with use_peer_dns: :file and verify clean withdrawal.
record 0 clear-openresolv-ppp-resolv root_a 'rm -f /etc/ppp/resolv.conf'
custom_peer=/etc/ppp/peers/unicom_pppoe
custom_dropin=/etc/systemd/system/ppp@unicom_pppoe.service.d/50-dotm-pppoe.conf
custom_dns_up_hook=/etc/ppp/ip-up.d/50-dotm-unicom_pppoe-dns.sh
custom_dns_down_hook=/etc/ppp/ip-down.d/50-dotm-unicom_pppoe-dns.sh
custom_dns_file=/run/dotm-unicom_pppoe-dns.conf
custom_service=ppp@unicom_pppoe.service
write_host chap true true 1492 false :file 0 doe-ppp unicom_pppoe
apply 0 custom-name-apply
record 0 custom-name-enabled root_a "systemctl is-enabled '$custom_service'"
record 0 custom-name-uplink guest uplink
record 0 custom-name-native-pppd guest native-pppd unicom_pppoe
record 0 custom-name-dns guest dns-file 192.0.2.53 192.0.2.54 -- "$custom_dns_file"
record 0 custom-name-preserves-default-peer root_a "cmp '$peer' '$fixture/prior-peer'"
write_host chap false false 1492 false :file 0 doe-ppp unicom_pppoe
apply 0 custom-name-stop
record 0 custom-name-down guest down
record 0 custom-name-dns-cleared guest dns-file-absent "$custom_dns_file"
on_a 'cat > hosts/lab.rb' <<'RUBY'
systemd.disable "ppp@unicom_pppoe.service", scope: :system
RUBY
apply_withdrawals custom-name-withdrawal "$custom_peer" "$custom_dropin" "$custom_dns_up_hook" "$custom_dns_down_hook"
record 0 custom-name-withdrawn root_a "bash -ec 'test ! -e $custom_peer && test ! -e $custom_dropin &&
    test ! -e $custom_dns_up_hook && test ! -e $custom_dns_down_hook && ! systemctl is-enabled --quiet $custom_service'"

printf 'PPPoE module acceptance passed. Reports in %s\n' "$out"
