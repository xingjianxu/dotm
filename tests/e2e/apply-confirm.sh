#!/usr/bin/env bash
set -euo pipefail
umask 077

[[ $# == 1 && -f $1/current/ssh_config ]] || {
    echo 'Usage: apply-confirm.sh /data/dotm/runs/<disposable-dual-run>' >&2
    exit 2
}
run=$1
config=$run/current/ssh_config
out=$(mktemp -d "$run/apply-confirm.XXXXXXXX")
printf 'Confirmation evidence: %s\n' "$out"

remote() { ssh -T -o BatchMode=yes -o ConnectTimeout=5 -F "$config" "$@"; }
snapshot() { remote "$1" 'dotm status --no-workspace --json'; }
snapshot a >"$out/a-before.json"
snapshot b >"$out/b-before.json"
for role in a b; do
    remote "$role" '
        test "$(systemd-detect-virt)" = kvm && test "$(id -u)" -ne 0
        id -nG | grep -qw dotm
        systemctl is-active dotm.socket
        pacman -Q dotm
        dotm --version
        sha256sum /usr/bin/dotm
    ' >"$out/$role-version.log"
done
cmp "$out/a-version.log" "$out/b-version.log"
remote a 'ruby --disable-gems -rerb -e "abort unless RUBY_VERSION.start_with?(%q[3.4.]); puts RUBY_VERSION"' >"$out/ruby.log"
remote b '! command -v ruby && ! findmnt -rn -t 9p,virtiofs'
local_host=$(remote a 'dotm config get host')
[[ $local_host =~ ^[a-zA-Z0-9_.-]+$ && $local_host != lab && $local_host != -* ]]
jq -e 'all([.hosts[0].binding.bound_host, .hosts[0].binding.configured_host][]; . == null or . == "lab")' \
    "$out/b-before.json" >/dev/null
remote a 'ssh -n -T -o BatchMode=yes -o ConnectTimeout=5 lab true'

workspace=$(remote a 'mktemp -d /var/tmp/dotm-confirm-workspace.XXXXXXXX')
[[ $workspace =~ ^/var/tmp/dotm-confirm-workspace\.[a-zA-Z0-9]+$ ]]
local_file=/var/tmp/dotm-confirm-${out##*.}-a
remote_file=/var/tmp/dotm-confirm-${out##*.}-b
remote a "test ! -e '$local_file'"
remote b "test ! -e '$remote_file'"
remote a "bash -s -- '$workspace' '$local_host' '$local_file' '$remote_file'" <<'GUEST'
set -euo pipefail
cd "$1"
mkdir hosts
printf 'file "%s", content: "local approved"\n' "$3" >"hosts/$2.rb"
printf 'file "%s", content: "remote approved"\n' "$4" >hosts/lab.rb
cp hosts/lab.rb remote-approved.rb
GUEST
remote a "cd '$workspace' && dotm build -H lab --json" >"$out/b-selected.json"
remote a "cd '$workspace' && dotm build --json" >"$out/a-selected.json"

confirm() {
    local label=$1 answer=$2 options=$3 action=${4:-}
    python3 - "$config" "$workspace" "$answer" "$options" "$action" <<'PYTHON' >"$out/$label.terminal"
import os
import select
import subprocess
import sys
import time

config, workspace, answer, options, action = sys.argv[1:]
ssh = ["ssh", "-o", "BatchMode=yes", "-o", "ConnectTimeout=5", "-F", config]
command = f"cd '{workspace}' && dotm --color never --icons never apply --confirm {options}"
child = subprocess.Popen(ssh + ["-tt", "a", command],
                         stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
deadline = time.monotonic() + 75
transcript = bytearray()
prompt = "确认应用以上变更？[y/N]".encode()
answered = False
try:
    while True:
        timeout = deadline - time.monotonic()
        if timeout <= 0 or not select.select([child.stdout], [], [], timeout)[0]:
            raise AssertionError("confirmation did not finish")
        chunk = os.read(child.stdout.fileno(), 65536)
        if not chunk:
            break
        transcript.extend(chunk)
        if not answered and prompt in transcript:
            if action:
                subprocess.run(ssh + ["-T", "a", f"cd '{workspace}' && {action}"],
                               check=True, timeout=15)
            child.stdin.write(("n" if answer == "none" else answer).encode() + b"\n")
            child.stdin.flush()
            answered = True
    assert child.wait(timeout=5) == 0, "dotm or SSH failed"
    assert transcript.count(prompt) == (0 if answer == "none" else 1), "unexpected prompt count"
finally:
    sys.stdout.buffer.write(transcript)
    if child.poll() is None:
        child.kill()
    child.wait()
PYTHON
}

confirm b-reject n '-H lab'
grep -Fq '已取消应用' "$out/b-reject.terminal"
remote b "test ! -e '$remote_file'"
snapshot b >"$out/b-rejected.json"
cmp <(jq '.hosts[0] | {binding,last_success,latest_run}' "$out/b-before.json") \
    <(jq '.hosts[0] | {binding,last_success,latest_run}' "$out/b-rejected.json")

# Change the workspace after reviewing the plan. The approved package remains selected.
confirm b-approve y '-H lab' "sed -i 's/remote approved/remote newer/' hosts/lab.rb"
[[ $(remote b "cat '$remote_file'") == 'remote approved' ]]
snapshot b >"$out/b-applied.json"
[[ $(jq -er '.hosts[0].last_success.bundle_sha256' "$out/b-applied.json") == \
   $(jq -er '.hosts[0].sha256' "$out/b-selected.json") ]]
remote a "cd '$workspace' && dotm plan -H lab --json" >"$out/b-new-plan.json"
jq -e '.hosts[0].changes | any(.change == "update")' "$out/b-new-plan.json" >/dev/null
remote a "cd '$workspace' && cp remote-approved.rb hosts/lab.rb"
confirm b-no-change none '-H lab'
grep -Fq '所有目标无变更' "$out/b-no-change.terminal"

confirm a-approve y ''
[[ $(remote a "cat '$local_file'") == 'local approved' ]]
snapshot a >"$out/a-applied.json"
[[ $(jq -er '.hosts[0].last_success.bundle_sha256' "$out/a-applied.json") == \
   $(jq -er '.hosts[0].sha256' "$out/a-selected.json") ]]
printf '%s\n' 'Confirmation checks passed over SSH and the local socket.'
