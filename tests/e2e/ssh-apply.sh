#!/usr/bin/env bash
set -euo pipefail

# Run on the KVM host after installing the same Arch package on both fresh guests.
[[ $# == 1 && -f $1/current/ssh_config && -f $1/current/ready.json ]] || {
    echo 'Usage: ssh-apply.sh /data/dotm/runs/<fresh-dual-run>' >&2
    exit 2
}
run=$1
out=$run/ssh-acceptance
mkdir "$out"
config=$run/current/ssh_config
remote() { ssh -T -F "$config" "$@"; }
address() { python3 -c 'import json,sys; print(json.load(sys.stdin)["addresses"][sys.argv[1]])' "$1" < "$run/current/ready.json"; }
value() { python3 -c 'import json,sys; print(json.load(sys.stdin)["hosts"][0][sys.argv[1]])' "$1"; }
control=$(address a)
target=$(address b)
repo=$(remote a 'mktemp -d /var/tmp/dotm-ssh.XXXXXXXX')
name=.dotm-issue8-config
state=/var/lib/dotm/state.db
b_sudoers=/etc/sudoers.d/zz-dotm-ssh-acceptance
cleanup() {
    remote admin-b "sudo -n rm -f '$b_sudoers'" || return
    remote a 'ssh -T -O exit lab 2>/dev/null || true; mv -f ~/.ssh/config.issue8-original ~/.ssh/config 2>/dev/null || true'
}
trap cleanup EXIT
on_a() { remote a "cd '$repo' && $1"; }
assert_code() {
    local expected=$1 label=$2 status=0
    shift 2
    "$@" > "$out/$label.json" 2> "$out/$label.err" || status=$?
    if [[ $status != "$expected" ]]; then
        cat "$out/$label.json" "$out/$label.err" >&2
        printf 'Expected exit %s for %s, got %s\n' "$expected" "$label" "$status" >&2
        return 1
    fi
}
sql_b() { remote admin-b "sqlite3 -readonly -batch '$state' '$1'"; }
snapshot_b() {
    remote admin-b "sha256sum '$state'; sudo -n stat -c '%U:%a:%i:%Y' /srv/home/alice/'$name'; sudo -n sha256sum /srv/home/alice/'$name'"
}

[[ $(remote a 'sha256sum /usr/bin/dotm') == "$(remote b 'sha256sum /usr/bin/dotm')" ]]
[[ $(sql_b 'SELECT count(*) FROM host_binding') == 0 ]]
[[ $(sql_b 'SELECT count(*) FROM apply_runs') == 0 ]]
remote admin-a 'sudo -n /usr/bin/dotm config set host lab'
remote admin-b "sudo -n tee '$b_sudoers' >/dev/null && sudo -n chmod 0440 '$b_sudoers' && sudo -n visudo -cf '$b_sudoers'" <<'SUDOERS'
Defaults:runner logfile="/var/log/dotm-ssh-acceptance.log", loglinelen=0
SUDOERS
on_a 'mkdir hosts && cat > hosts/lab.rb' <<'RUBY'
default_user 'alice'
file '~/.dotm-issue8-config', content: 'from the same package', mode: 0o600
RUBY
assert_code 0 a-build on_a 'dotm build --host lab'
digest=$(python3 -c 'import json,sys; print(json.load(sys.stdin)["sha256"])' < "$out/a-build.json")
assert_code 0 a-preview on_a 'dotm plan --sudo --json'
assert_code 0 a-apply on_a 'dotm apply --sudo --json'
[[ $(value bundle_sha256 < "$out/a-apply.json") == "$digest" ]]
[[ $(remote admin-a "sudo -n cat /home/alice/'$name'") == 'from the same package' ]]

# The alias now points to A, and an OpenSSH control master is already connected there.
remote a "cp ~/.ssh/config ~/.ssh/config.issue8-original && sed -i '/^Host lab$/{n;s/HostName .*/HostName $control/;a\\    ControlPath ~/.ssh/dotm-issue8-%n.sock
}' ~/.ssh/config"
remote a 'ssh -T -MNf -o HostKeyAlias=dotm-control lab > ~/.ssh/dotm-issue8-master.log 2>&1 || { cat ~/.ssh/dotm-issue8-master.log >&2; exit 1; }'
[[ $(remote a 'ssh -T -G lab | sed -n "s/^hostname //p"') == "$control" ]]
[[ $(remote a 'ssh -T lab cat /proc/sys/kernel/hostname') == dotm-control ]]
printf 'Confirmed stale OpenSSH master for lab is connected to A.\n'

on_a 'cat > hosts.rb' <<RUBY
puts 'SSH address evaluated on the initiating machine'
host 'lab', ip: '$target'
RUBY
assert_code 0 b-plan-ip on_a "dotm plan --host lab --sudo --bundle '$digest' --json"
[[ $(value bundle_sha256 < "$out/b-plan-ip.json") == "$digest" ]]
[[ $(value will_bind < "$out/b-plan-ip.json") == True ]]
rg -F 'SSH address evaluated on the initiating machine' "$out/b-plan-ip.err"
rg -F "/srv/home/alice/$name" "$out/b-plan-ip.json"
sudo_log_before=$(remote admin-b 'sudo -n sha256sum /var/log/dotm-ssh-acceptance.log')
assert_code 3 b-unprivileged-plan on_a 'dotm plan --host lab --json'
[[ $(value bundle_sha256 < "$out/b-unprivileged-plan.json") == "$digest" ]]
assert_code 3 b-unprivileged-apply on_a 'dotm apply --host lab --json'
[[ $(remote admin-b 'sudo -n sha256sum /var/log/dotm-ssh-acceptance.log') == "$sudo_log_before" ]]
[[ $(value status < "$out/b-unprivileged-apply.json") == incomplete ]]
[[ $(sql_b 'SELECT count(*) FROM host_binding') == 0 ]]
[[ $(sql_b 'SELECT count(*) FROM apply_runs') == 0 ]]
remote admin-b "sudo -n test ! -e /srv/home/alice/'$name'"

remote a 'ssh -T -O exit lab'
on_a 'rm hosts.rb'
assert_code 1 wrong-alias on_a 'dotm plan --host lab --json'
rg -i 'Host key verification failed|REMOTE HOST IDENTIFICATION HAS CHANGED' "$out/wrong-alias.err"
remote a 'cp ~/.ssh/config.issue8-original ~/.ssh/config'
assert_code 0 b-plan-alias on_a 'dotm plan --host lab --sudo --json'
on_a 'dotm apply --host lab --sudo' > "$out/b-apply.txt" 2> "$out/b-apply.err"
python3 - "$name" "$digest" "$out/b-apply.txt" <<'PYTHON'
from pathlib import Path
import re
import sys

name, digest, path = sys.argv[1:]
text = Path(path).read_text()
lines = text.splitlines()
planned = next(i for i, line in enumerate(lines) if line.lstrip().startswith(f"+ /srv/home/alice/{name}"))
completed = next(i for i, line in enumerate(lines) if "Apply succeeded" in line)
assert planned < completed, text
assert re.search(rf"Bundle SHA-256:\s+{re.escape(digest)}\b", text), text
PYTHON
assert_code 0 b-apply-alias on_a 'dotm apply --host lab --sudo --json'
[[ $(value bundle_sha256 < "$out/b-plan-alias.json") == "$digest" ]]
[[ $(value bundle_sha256 < "$out/b-apply-alias.json") == "$digest" ]]
[[ $(remote admin-b "sudo -n cat /srv/home/alice/'$name'") == 'from the same package' ]]
[[ $(remote admin-b "sudo -n stat -c '%U:%a' /srv/home/alice/'$name'") == 'alice:600' ]]
[[ $(sql_b 'SELECT host FROM host_binding') == lab ]]
[[ $(sql_b 'SELECT bundle_sha256 FROM last_success') == "$digest" ]]
remote admin-b "sudo -n cat /var/log/dotm-ssh-acceptance.log" > "$out/b-sudo.log"
rg 'COMMAND=/usr/bin/dotm apply --bundle - --json$' "$out/b-sudo.log"
on_a 'dotm plan --host lab --sudo --verbose' > "$out/b-plan.txt" 2> "$out/b-plan.err"
rg -F "$digest" "$out/b-plan.txt"
rg -F "/srv/home/alice/$name" "$out/b-plan.txt"
printf 'A local and B remote used one package digest %s with distinct home directories.\n' "$digest"
snapshot_b > "$out/b-before-refusals"

# Build a new package with an update. A valid apply would change B's file and state.
on_a "sed -i 's/from the same package/pending update/' hosts/lab.rb"
for scenario in truncated oversized undersized digest; do
    assert_code 4 "b-$scenario" on_a "bash -s -- '$scenario'" <<'A_SCRIPT'
set -euo pipefail
archive=$(dotm build --host lab | ruby -rjson -e 'puts JSON.parse(STDIN.read).fetch("path")')
ruby -rjson -rdigest - "$archive" "$1" <<'RUBY' | ssh -T -- lab sudo -n -- /usr/bin/dotm apply --bundle - --json
bytes = File.binread(ARGV.fetch(0))
size = bytes.bytesize
sha = Digest::SHA256.hexdigest(bytes)
case ARGV.fetch(1)
when 'truncated' then bytes = bytes.byteslice(0, size - 1)
when 'oversized' then size += 1
when 'undersized' then size -= 1
when 'digest' then sha = '0' * 64
end
puts JSON.generate(frame_version: 1, expect_sha256: sha, bundle_size: size, delete_decisions: [])
print bytes
RUBY
A_SCRIPT
    python3 -c 'import json,sys; r=json.load(sys.stdin); assert r["hosts"] == [] and r["errors"]' < "$out/b-$scenario.json"
done
rg -F 'truncated bundle payload' "$out/b-truncated.err" "$out/b-oversized.err"
rg -F 'trailing bytes' "$out/b-undersized.err"
rg -F 'SHA-256 mismatch' "$out/b-digest.err"

on_a 'cp hosts/lab.rb hosts/wrong.rb'
remote a "sed -n '/^Host lab$/,\$p' ~/.ssh/config | sed '1s/^Host lab$/Host wrong/' > ~/.ssh/config.issue8-alias && cat ~/.ssh/config.issue8-alias >> ~/.ssh/config && rm ~/.ssh/config.issue8-alias"
assert_code 4 b-wrong-host on_a 'dotm apply --host wrong --sudo --json'
[[ $(value host < "$out/b-wrong-host.json") == wrong ]]
[[ $(value exit_code < "$out/b-wrong-host.json") == 4 ]]
rg -F 'host binding conflict' "$out/b-wrong-host.err"

remote admin-b "sudo -n tee -a '$b_sudoers' >/dev/null && sudo -n visudo -cf '$b_sudoers'" <<'SUDOERS'
runner ALL=(root) !/usr/bin/dotm
SUDOERS
assert_code 1 b-sudo-denied on_a 'dotm apply --host lab --sudo --json'
[[ $(value exit_code < "$out/b-sudo-denied.json") == 1 ]]
[[ $(value bundle_sha256 < "$out/b-sudo-denied.json") == None ]]
rg -F 'sudo:' "$out/b-sudo-denied.err" "$out/b-sudo-denied.json"
snapshot_b > "$out/b-after-refusals"
cmp "$out/b-before-refusals" "$out/b-after-refusals"
[[ $(sql_b 'SELECT host FROM host_binding') == lab ]]
[[ $(sql_b 'SELECT bundle_sha256 FROM last_success') == "$digest" ]]
printf 'Malformed frames, bound-host mismatch and sudo refusal preserved B file and SQLite state.\n'
