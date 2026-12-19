#!/usr/bin/env bash
set -euo pipefail
umask 077

if [[ $# != 1 || ! -f $1/current/ssh_config ]]; then
    echo 'Usage: fail2ban-module.sh /data/dotm/runs/<fresh-dual-run>' >&2
    exit 2
fi

config=$1/current/ssh_config
out=$(mktemp -d "$1/fail2ban-module.XXXXXXXX")
printf 'Evidence directory %s\n' "$out"
jail=/etc/fail2ban/jail.d/50-dotm-sshd.local
ports=/run/fail2ban/dotm-sshd-ports.local

remote() { timeout 180 ssh -T -o BatchMode=yes -o ConnectTimeout=5 -F "$config" "$@"; }
root_b() { remote admin-b "sudo -n bash -c $(printf '%q' "$*")"; }
record() {
    local expected=$1 label=$2 actual=0
    shift 2
    "$@" > "$out/$label.stdout" 2> "$out/$label.stderr" || actual=$?
    printf '%s\t%s\t%s\n' "$label" "$expected" "$actual" | tee -a "$out/status"
    if (( actual != expected )); then
        cat "$out/$label.stdout" "$out/$label.stderr" >&2
        return 1
    fi
}

workspace=$(remote a 'mktemp -d /var/tmp/dotm-fail2ban.XXXXXXXX')
on_a() { remote a "cd '$workspace' && $1"; }
apply() { on_a 'dotm apply --host lab --sudo --json'; }
target_only() { remote b "! command -v ruby && ! command -v git && test ! -e '$workspace' && ! findmnt -rn -t 9p,virtiofs"; }
record 0 target-before target_only
record 0 a-version remote a 'sha256sum /usr/bin/dotm && pacman -Q dotm && ruby --disable-gems -rerb -e "puts RUBY_VERSION"'
record 0 b-version remote b 'sha256sum /usr/bin/dotm && pacman -Q dotm openssh && uname -r'
diff <(head -n 1 "$out/a-version.stdout") <(head -n 1 "$out/b-version.stdout")
record 0 b-clean root_b "dotm config set host lab && ! pacman -Q fail2ban && test ! -e '$jail'"

target=$(remote a 'ssh -G lab 2>/dev/null | awk '\''$1 == "hostname" { print $2 }'\''')
route=$(remote a "ip -4 route get '$target'")
allowed=$(awk '{ for (i=1; i<NF; i++) if ($i == "src") { print $(i+1); exit } }' <<< "$route")
interface=$(awk '{ for (i=1; i<NF; i++) if ($i == "dev") { print $(i+1); exit } }' <<< "$route")
subnet=${target%.*}
[[ $target =~ ^192\.168\.[0-9]+\.11$ && $allowed == "$subnet.10" && $interface =~ ^[a-zA-Z0-9_.-]+$ ]]
tester=$subnet.50
remote admin-a "sudo -n ip address add '$tester/24' dev '$interface'"

on_a 'mkdir hosts features; cat > features/management.rb' <<RUBY
use_module "network/fail2ban", sshd: {ignore_ips: "$allowed", max_retry: 2}
RUBY
on_a "printf '%s\n' 'use_module \"network/fail2ban\"' > hosts/lab.rb"
record 0 service-only apply
record 0 service-only-state root_b "bash -s -- '$jail'" <<'GUEST'
set -euo pipefail
systemctl is-enabled fail2ban.service
systemctl is-active fail2ban.service
[[ ! -e $1 ]]
for attempt in {1..20}; do
    if fail2ban-client ping >/dev/null 2>&1; then break; fi
    sleep .25
done
fail2ban-client status
GUEST
grep -E 'Number of jail:[[:space:]]+0' "$out/service-only-state.stdout"

record 0 legacy-fixture root_b "bash -s -- '$jail'" <<'GUEST'
set -euo pipefail
printf '# Test fixture before management\n[sshd]\nenabled = false\n' > "$1"
cp -p "$1" /var/tmp/issue130-original.local
GUEST

write_host() {
    local jail_options=$1 sshd_ports=${2-} sshd_call=
    if [[ -n $sshd_ports ]]; then
        sshd_call="use_module \"network/sshd\", ports: $sshd_ports"
    fi
    on_a 'cat > hosts/lab.rb' <<RUBY
use_feature "management"
use_module "network/fail2ban", sshd: {$jail_options},
  extra_config: "bantime.increment = true"
$sshd_call
RUBY
}
assert_ports() {
    root_b "grep -Fx 'dotm_sshd_ports = $1' '$ports'"
}
assert_native_reload() {
    root_b "bash -s -- '$ports'" <<'GUEST'
set -euo pipefail
[[ ! -e $1 ]]
if systemctl show -p ExecStartPre --value fail2ban.service | grep -Fq 'dotm-sshd.sh'; then exit 1; fi
systemctl show -p ExecReload --value fail2ban.service | grep -F 'argv[]=/usr/bin/fail2ban-client reload'
GUEST
}
table() { root_b 'nft list table inet f2b-table'; }
assert_rule() {
    local rules
    for attempt in {1..20}; do
        if rules=$(table 2>/dev/null) && grep -Fq "$tester" <<< "$rules" &&
            grep -E "$1" <<< "$rules" | grep -F 'saddr @addr-set-sshd'; then
            return 0
        fi
        sleep .25
    done
    table
    return 1
}

write_host 'enabled: true'
record 0 auto-build on_a 'dotm build --host lab'
record 0 auto-plan on_a 'dotm plan --host lab --sudo --json'
record 0 auto-apply apply
record 0 auto-default-port assert_ports 22
record 0 auto-state root_b "pacman -Q fail2ban nftables && cmp '$jail.bak' /var/tmp/issue130-original.local && stat -c '%a %U:%G' '$jail' && fail2ban-client status sshd"
grep -Fx '644 root:root' "$out/auto-state.stdout"
record 0 auto-extra root_b "/usr/bin/fail2ban-client -d | grep -E 'bantime\.increment.*True'"
record 0 auto-restart root_b 'systemctl restart fail2ban.service'
record 0 auto-restart-port assert_ports 22

record 0 included-ports root_b "bash -s -- '$target'" <<'GUEST'
set -euo pipefail
printf 'Port 22\nPort 2222\nListenAddress 0.0.0.0\nListenAddress %s:2223\n' "$1" > /etc/ssh/sshd_config.d/41-dotm-fail2ban-fixture.conf
/usr/bin/sshd -t
systemctl reload sshd.service
systemctl reload fail2ban.service
GUEST
record 0 auto-included-ports assert_ports 22,2222,2223

failed_logins() {
    local address=$1
    on_a "for attempt in 1 2 3; do
        if ssh -b '$address' -p 2222 -l dotm-f2b-invalid -o BatchMode=yes -o ConnectTimeout=3 \
            -o StrictHostKeyChecking=no -o UserKnownHostsFile=/dev/null lab true; then exit 1; fi
    done"
}
record 0 ignored-auth-failures failed_logins "$allowed"
record 0 isolated-auth-failures failed_logins "$tester"
record 0 ban-observed root_b "bash -s -- '$tester' '$allowed'" <<'GUEST'
set -euo pipefail
for attempt in {1..40}; do
    if fail2ban-client get sshd banip | grep -Fx "$1" && nft list table inet f2b-table | grep -F "$1"; then
        break
    fi
    sleep .25
done
fail2ban-client get sshd banip | grep -Fx "$1"
! fail2ban-client get sshd banip | grep -F "$2"
GUEST
record 0 auto-multiport-rule assert_rule 'tcp dport \{ 22, 2222, 2223 \}'

connect() {
    local source=$1 destination_port=$2
    on_a "python -c 'import socket; socket.create_connection((\"$target\", $destination_port), 2, (\"$source\", 0)).close()'"
}
record 0 still-manageable connect "$allowed" 2222
record 1 blocked-by-nft connect "$tester" 2222

write_host 'enabled: true' '[22, 2224]'
record 0 paired-sshd-apply apply
record 0 auto-refresh assert_ports 22,2224
record 0 ban-kept-through-refresh assert_rule 'tcp dport \{ 22, 2224 \}'
record 1 new-port-blocked connect "$tester" 2224
record 0 new-port-manageable connect "$allowed" 2224

snapshot() {
    root_b "sha256sum '$jail' '$ports' && stat -c '%i %Y' '$jail' '$ports' &&
        find /etc/fail2ban/jail.d -name '50-dotm-sshd.local.bak*' -print &&
        systemctl show -p MainPID fail2ban.service && nft list table inet f2b-table"
}

write_host 'enabled: true, max_retry: 3' '[22, 2224]'
record 0 before-invalid snapshot
record 0 invalid-ssh-fixture root_b 'bash -s' <<'GUEST'
set -euo pipefail
cp -p /etc/ssh/sshd_config /var/tmp/issue130-sshd.conf
printf '\nInvalidDotmTestOption yes\n' >> /etc/ssh/sshd_config
GUEST
record 1 invalid-ssh-apply apply
grep -Fq 'Cannot read effective sshd configuration' "$out/invalid-ssh-apply.stdout"
record 0 after-invalid-ssh snapshot
cmp "$out/before-invalid.stdout" "$out/after-invalid-ssh.stdout"
record 0 restore-ssh-fixture root_b 'cp -p /var/tmp/issue130-sshd.conf /etc/ssh/sshd_config'
record 0 invalid-jail-fixture root_b 'bash -s' <<'GUEST'
set -euo pipefail
printf '[sshd]\nfilter = dotm-invalid-test-filter\n' > /etc/fail2ban/jail.d/99-dotm-invalid.local
GUEST
record 1 invalid-jail-apply apply
grep -Fq 'Fail2Ban rejected the effective configuration' "$out/invalid-jail-apply.stdout"
record 0 after-invalid-jail snapshot
cmp "$out/before-invalid.stdout" "$out/after-invalid-jail.stdout"
root_b 'rm /etc/fail2ban/jail.d/99-dotm-invalid.local'

write_host 'enabled: true, ports: 2224' '[22, 2224]'
record 0 explicit-apply apply
record 0 explicit-state root_b "grep -Fx 'port = 2224' '$jail' && test ! -e '$ports'"
record 0 explicit-native-reload-config assert_native_reload
record 0 explicit-rule assert_rule 'tcp dport 2224\b'
record 0 other-port-reachable connect "$tester" 22
record 1 explicit-port-blocked connect "$tester" 2224
record 0 explicit-native-reload root_b 'systemctl reload fail2ban.service'
record 0 explicit-native-reload-keeps-ban assert_rule 'tcp dport 2224\b'

record 0 before-repeat root_b "stat -c '%i %Y' '$jail' && systemctl show -p MainPID fail2ban.service"
record 0 repeat-apply apply
record 0 after-repeat root_b "stat -c '%i %Y' '$jail' && systemctl show -p MainPID fail2ban.service"
cmp "$out/before-repeat.stdout" "$out/after-repeat.stdout"
python3 - "$out/repeat-apply.stdout" <<'PYTHON'
import json
import sys

host, = json.load(open(sys.argv[1]))["hosts"]
assert not host["actions"], host
assert all(change["change"] == "unchanged" for change in host["changes"]), host
PYTHON

write_host 'enabled: true, ports: 22' '[22, 2224]'
record 0 explicit-change-apply apply
record 0 explicit-change-keeps-ban assert_rule 'tcp dport 22\b'
record 0 formerly-blocked-port-reachable connect "$tester" 2224
record 1 changed-port-blocked connect "$tester" 22

write_host 'enabled: true' '[22, 2224]'
record 0 auto-restore-apply apply
record 0 auto-restore-ports assert_ports 22,2224
record 0 auto-restore-reload-config root_b "systemctl show -p ExecReload --value fail2ban.service | grep -F 'dotm-sshd.sh reload'"
record 0 auto-restore-keeps-ban assert_rule 'tcp dport \{ 22, 2224 \}'

record 0 unban root_b "fail2ban-client set sshd unbanip '$tester'"
record 0 unbanned-connect connect "$tester" 2224
record 0 ban-before-disable root_b "fail2ban-client set sshd banip '$tester'"
write_host 'enabled: false' '[22, 2224]'
record 0 disable-apply apply
record 0 disable-state root_b "systemctl is-active fail2ban.service && ! fail2ban-client status sshd && ! nft list table inet f2b-table"
record 0 disabled-native-reload-config assert_native_reload
record 0 disabled-native-reload root_b 'systemctl reload fail2ban.service'
record 0 disabled-connect connect "$tester" 2224

on_a 'cat > hosts/lab.rb' <<'RUBY'
use_module "network/sshd", ports: [22, 2224]
systemd.disable "fail2ban.service", scope: :system
RUBY
record 0 withdrawal-plan on_a 'dotm plan --host lab --sudo --json'
record 0 withdrawal-build on_a 'dotm build --host lab'
archive=$(python3 -c 'import json, sys; print(json.load(sys.stdin)["path"])' < "$out/withdrawal-build.stdout")
on_a "cat -- $(printf '%q' "$archive")" > "$out/withdrawal.bundle"
python3 - "$out/withdrawal-plan.stdout" "$out/withdrawal.bundle" > "$out/withdrawal.frame" <<'PYTHON'
import hashlib
import json
import sys
from pathlib import Path

host, = json.load(open(sys.argv[1]))["hosts"]
blob = Path(sys.argv[2]).read_bytes()
digest = hashlib.sha256(blob).hexdigest()
assert digest == host["bundle_sha256"]
candidates = host["delete_candidates"]
assert {candidate["path"] for candidate in candidates} == {
    "/etc/fail2ban/jail.d/50-dotm-sshd.local",
    "/etc/fail2ban/jail.d/dotm-sshd.sh",
    "/etc/systemd/system/fail2ban.service.d/50-dotm-sshd.conf",
}, candidates
decisions = [dict(path=candidate["path"], action="delete", fingerprint=candidate["fingerprint"])
             for candidate in candidates]
header = dict(frame_version=1, expect_sha256=digest, bundle_size=len(blob), delete_decisions=decisions)
sys.stdout.buffer.write(json.dumps(header).encode() + b"\n" + blob)
PYTHON
record 0 withdrawal-apply root_b '/usr/bin/dotm apply --bundle - --json' < "$out/withdrawal.frame"
record 0 restore-before-management root_b "bash -s -- '$jail' '$ports'" <<'GUEST'
set -euo pipefail
[[ ! -e $1 && ! -e $2 && ! -e /etc/fail2ban/jail.d/dotm-sshd.sh ]]
[[ ! -e /etc/systemd/system/fail2ban.service.d/50-dotm-sshd.conf ]]
! systemctl is-enabled fail2ban.service
! systemctl is-active fail2ban.service
cmp "$1.bak" /var/tmp/issue130-original.local
install -m 0644 "$1.bak" "$1"
fail2ban-client -t
systemctl start fail2ban.service
systemctl is-active fail2ban.service
for attempt in {1..20}; do
    if fail2ban-client ping >/dev/null 2>&1; then break; fi
    sleep .25
done
fail2ban-client status
! fail2ban-client status sshd
GUEST
record 0 target-after target_only
printf 'Fail2Ban module acceptance passed. Evidence directory %s\n' "$out"
