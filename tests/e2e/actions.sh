#!/usr/bin/env bash
set -euo pipefail

[[ $# == 1 && -f $1/current/ssh_config ]] || {
    echo 'Usage: actions.sh /data/dotm/runs/<fresh-dual-run>' >&2
    exit 2
}
run=$1
config=$run/current/ssh_config
out=$run/action-acceptance
mkdir "$out"
db=/var/lib/dotm/state/state.db
base=/var/tmp/dotm-action17
user_rel=.dotm-action17
files="$base/input $base/other"
remote() { ssh -T -F "$config" "$@"; }
sql() { printf '%s\n' "$2" | remote "admin-$1" "sqlite3 -readonly -batch '$db'"; }
repo=$(remote a 'mktemp -d /var/tmp/dotm-action-workspace.XXXXXXXX')
on_a() { remote a "cd '$repo' && $1"; }
result() {
    local expected=$1 name=$2 actual=0
    shift 2
    "$@" > "$out/$name.json" 2> "$out/$name.err" || actual=$?
    if [[ $actual != "$expected" ]]; then
        cat "$out/$name.json" "$out/$name.err" >&2
        printf 'Expected exit %s for %s, got %s\n' "$expected" "$name" "$actual" >&2
        return 1
    fi
}
set_manifest() { on_a 'cat > hosts/lab.rb'; }
apply_a() { on_a 'dotm apply --sudo --json'; }
apply_b() { on_a 'dotm apply --host lab --sudo --json'; }
plan_a() { on_a 'dotm plan --sudo --json'; }
system_log="$base/system.log"
user_log_a="/home/alice/$user_rel/user.log"
user_log_b="/srv/home/alice/$user_rel/user.log"
[[ $(remote a 'sha256sum /usr/bin/dotm') == "$(remote b 'sha256sum /usr/bin/dotm')" ]]
remote b 'if command -v ruby; then exit 1; fi'
remote admin-a 'sudo -n /usr/bin/dotm config set host lab'
on_a 'mkdir hosts'

for guest in a b; do
    remote "admin-$guest" "sudo -n bash -s" <<'SETUP'
set -euo pipefail
groupadd -f action17-extra
usermod -aG action17-extra alice
id -G alice
install -d -m 0755 /var/tmp/dotm-action17
printf one > /var/tmp/dotm-action17/input
printf two > /var/tmp/dotm-action17/other
home=$(getent passwd alice | cut -d: -f6)
install -d -m 0755 -o alice -g "$(id -gn alice)" "$home/.dotm-action17"
printf user-one > "$home/.dotm-action17/user-input"
chown alice:"$(id -gn alice)" "$home/.dotm-action17/user-input"
install -d /usr/local/bin
cat > /usr/local/bin/dotm-action17-probe <<'PROBE'
#!/bin/bash
set -euo pipefail
log=$1 mode=$2
printf '%s|%s|%s|%s|%s|%s|%s\n' "$PWD" "$(id -u)" "$(id -g)" "$(id -G)" "$HOME" "$USER" "$LOGNAME" >> "$log"
case "$mode" in
    fail)
        printf 'probe stdout\n'
        printf 'probe stderr\n' >&2
        exit 7
        ;;
    timeout|blocked)
        printf 'started %s\n' "$mode"
        printf '%s\n' "$$" > "${log}.$mode.pid"
        exec /usr/bin/sleep 100
        ;;
esac
PROBE
chmod 0755 /usr/local/bin/dotm-action17-probe
SETUP
done

manifest() {
    local first=$1 second=$2 user=$3 mode=$4 system_action=$5 watches=$6 write_delete=$7
    {
        printf "file '%s/input', content: '%s', mode: %s\n" "$base" "$first" "$mode"
        printf "file '%s/other', content: '%s'\n" "$base" "$second"
        if [[ $write_delete == present ]]; then
            printf "file '%s/delete-me', content: 'delete this'\n" "$base"
        fi
        if [[ $system_action != absent ]]; then
            local timeout=
            if [[ $system_action == timeout ]]; then timeout=', timeout: 1'; fi
            printf "action 'system-probe', watch: %s, command: ['/usr/local/bin/dotm-action17-probe', '%s', '%s']%s\n" "$watches" "$system_log" "$system_action" "$timeout"
        fi
        printf "for_user 'alice' do\n"
        printf "  file '~/%s/user-input', content: '%s'\n" "$user_rel" "$user"
        printf "  action 'alice-probe', watch: ['~/%s/user-input', '%s/other'], command: ['/bin/sh', '-c', '/usr/local/bin/dotm-action17-probe \"\$HOME/%s/user.log\" ok']\n" "$user_rel" "$base" "$user_rel"
        printf "end\n"
    } | set_manifest
}
watch_base="['$base/input', '$base/other']"
watch_delete="['$base/delete-me']"
manifest one two user-one 0o640 ok "$watch_base" present
result 0 first-a apply_a
result 0 first-b apply_b
remote admin-a "test ! -e '$system_log' && sudo -n test ! -e '$user_log_a'"
remote admin-b "test ! -e '$system_log' && sudo -n test ! -e '$user_log_b'"

manifest ONE TWO USER-ONE 0o600 ok "$watch_base" present
result 0 planned plan_a
result 0 update-a apply_a
result 0 update-b apply_b
remote admin-a "sudo -n cat '$system_log' '$user_log_a'" > "$out/identities-a"
remote admin-b "sudo -n cat '$system_log' '$user_log_b'" > "$out/identities-b"
for guest in a b; do
    remote "admin-$guest" 'id -u alice; id -g alice; id -G alice; getent group action17-extra' > "$out/account-$guest"
done
python3 - "$out" "$base" <<'PY'
import json
from pathlib import Path
import sys

out, base = Path(sys.argv[1]), sys.argv[2]
planned = json.loads((out / "planned.json").read_text())["hosts"][0]
assert len(planned["actions"]) == 2
digests = set()
for node, home in (("a", "/home/alice"), ("b", "/srv/home/alice")):
    uid, gid, groups, extra = (out / f"account-{node}").read_text().splitlines()
    root, user = (out / f"identities-{node}").read_text().splitlines()
    assert root.split("|")[:3] == ["/", "0", "0"]
    assert user.split("|")[:3] == [home, uid, gid]
    assert user.split("|")[4:] == [home, "alice", "alice"]
    assert set(user.split("|")[3].split()) == set(groups.split())
    assert extra.split(":")[2] in groups.split()
    applied = json.loads((out / f"update-{node}.json").read_text())["hosts"][0]
    digests.add(applied["bundle_sha256"])
    assert len(applied["actions"]) == 2
    for action in applied["actions"]:
        assert action["status"] == "succeeded" and action["timeout"] == 120
        assert f"{base}/other" in action["paths"]
        assert len(action["paths"]) == 2
assert len(digests) == 1
PY

manifest ONE TWO USER-ONE 0o640 ok "$watch_base" present
result 0 mode-only apply_a
[[ $(remote admin-a "wc -l < '$system_log'") == 1 ]]
[[ $(remote admin-a "sudo -n cat '$user_log_a' | wc -l") == 1 ]]

manifest three TWO USER-ONE 0o640 fail "$watch_base" present
result 1 fails apply_a
rg -F 'probe stdout' "$out/fails.json" >/dev/null
rg -F 'probe stderr' "$out/fails.json" >/dev/null
result 0 plan-failed plan_a
manifest three TWO USER-ONE 0o640 ok "$watch_base" present
result 0 retry apply_a
[[ $(remote admin-a "wc -l < '$system_log'") == 3 ]]
[[ $(remote admin-a "sudo -n cat '$user_log_a' | wc -l") == 1 ]]

manifest four TWO USER-ONE 0o640 timeout "$watch_base" present
result 1 timeout apply_a
rg -F 'timed out after 1 seconds' "$out/timeout.json" >/dev/null
remote admin-a "sudo -n bash -c 'pid=\$(cat $system_log.timeout.pid); ! kill -0 \$pid 2>/dev/null'"
manifest four TWO USER-ONE 0o640 ok "['$base/other']" present
result 0 drop-watch apply_a
[[ $(remote admin-a "wc -l < '$system_log'") == 4 ]]
[[ $(sql a 'SELECT COUNT(*) FROM pending_actions') == 0 ]]

manifest five TWO USER-ONE 0o640 blocked "$watch_base" present
on_a "dotm build > built.json && python -c '
import json, pathlib
bundle = json.load(open(\"built.json\"))
data = pathlib.Path(bundle[\"path\"]).read_bytes()
header = dict(frame_version=1, expect_sha256=bundle[\"sha256\"], bundle_size=len(data), delete_decisions=[])
pathlib.Path(\"request.raw\").write_bytes(json.dumps(header).encode() + b\"\\n\" + data)
'"
remote admin-a "sudo -n bash -c 'echo \$\$ > $base/apply.pid; exec /usr/bin/dotm apply --bundle - --json < $repo/request.raw'" > "$out/interrupted.log" 2>&1 &
ssh_pid=$!
ready=false
for _ in {1..60}; do
    if remote admin-a "test -f '$system_log.blocked.pid'"; then ready=true; break; fi
    sleep .2
done
[[ $ready == true ]]
[[ $(sql a "SELECT COUNT(*) FROM apply_run_actions WHERE status = 'running'") == 1 ]]
remote admin-a "sudo -n bash -c 'kill -KILL \$(cat $base/apply.pid)'"
interrupted=0
wait "$ssh_pid" || interrupted=$?
[[ $interrupted != 0 ]]
result 0 plan-unknown plan_a
manifest five TWO USER-ONE 0o640 ok "$watch_base" present
result 0 retry-unknown apply_a
[[ $(sql a "SELECT COUNT(*) FROM apply_run_actions WHERE status = 'unknown'") == 1 ]]
[[ $(remote admin-a "wc -l < '$system_log'") == 6 ]]

remote admin-a "sudo -n sqlite3 '$db' \"CREATE TRIGGER fail_action_file_record BEFORE INSERT ON apply_run_resources WHEN NEW.path = '$base/input' AND NEW.status = 'completed' BEGIN SELECT RAISE(ABORT, 'action file checkpoint'); END;\""
manifest six TWO USER-ONE 0o640 ok "$watch_base" present
result 1 write-checkpoint apply_a
[[ $(remote admin-a "sudo -n cat '$base/input'") == six ]]
[[ $(sql a 'SELECT COUNT(*) FROM action_write_intents') == 1 ]]
[[ $(remote admin-a "wc -l < '$system_log'") == 6 ]]
inode=$(remote admin-a "stat -c %i '$base/input'")
remote admin-a "stat -c '%i %y %w' '$base/input'" > "$out/mtime-before"
remote admin-a "sudo -n touch -m -d '2001-01-01 UTC' '$base/input'"
remote admin-a "stat -c '%i %y %w' '$base/input'" > "$out/mtime-after"
if cmp -s "$out/mtime-before" "$out/mtime-after"; then
    echo 'Fixture modification time did not change.' >&2
    exit 1
fi
[[ $(remote admin-a "stat -c %i '$base/input'") == "$inode" ]]
[[ $(remote admin-a "sudo -n cat '$base/input'") == six ]]
result 0 plan-after-mtime plan_a
remote admin-a "sudo -n sqlite3 '$db' 'DROP TRIGGER fail_action_file_record'"
result 0 write-recovery apply_a
[[ $(remote admin-a "stat -c %i '$base/input'") == "$inode" ]]
[[ $(sql a 'SELECT COUNT(*) FROM action_write_intents') == 0 ]]
[[ $(remote admin-a "wc -l < '$system_log'") == 7 ]]

clear_immutable() { remote admin-a "sudo -n chattr -i '$base/input'"; }
trap clear_immutable EXIT
remote admin-a "sudo -n chattr +i '$base/input'"
manifest blocked-write TWO USER-ONE 0o640 ok "$watch_base" present
result 1 write-not-published apply_a
[[ $(remote admin-a "sudo -n cat '$base/input'") == six ]]
[[ $(sql a 'SELECT COUNT(*) FROM action_write_intents') == 1 ]]
clear_immutable
trap - EXIT
manifest six TWO USER-ONE 0o640 ok "$watch_base" present
result 0 discard-unpublished apply_a
[[ $(sql a 'SELECT COUNT(*) FROM action_write_intents') == 0 ]]
[[ $(remote admin-a "wc -l < '$system_log'") == 7 ]]

manifest six TWO USER-ONE 0o640 fail "$watch_delete" absent
python3 - "$config" "$repo" > "$out/delete.log" <<'PY'
import os
import select
import subprocess
import sys
import time

config, repo = sys.argv[1:]
with subprocess.Popen(["ssh", "-tt", "-F", config, "a", f"cd '{repo}' && dotm apply --sudo"],
                      stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.STDOUT) as child:
    deadline = time.monotonic() + 30
    output = b""
    decided = False
    while child.poll() is None and time.monotonic() < deadline:
        if not select.select([child.stdout], [], [], .2)[0]:
            continue
        step = os.read(child.stdout.fileno(), 4096)
        if not step:
            break
        output += step
        if not decided and b"Withdrawn" in output and b"? " in output:
            child.stdin.write(b"delete\n")
            child.stdin.flush()
            decided = True
    if child.poll() is None and time.monotonic() >= deadline:
        child.kill()
    output += child.stdout.read()
    sys.stdout.buffer.write(output)
    assert decided and child.wait() == 1
PY
remote admin-a "test ! -e '$base/delete-me'"
[[ $(sql a 'SELECT COUNT(*) FROM deletion_events') == 1 ]]
result 0 plan-deleted-failure plan_a
manifest six TWO USER-ONE 0o640 ok "$watch_delete" absent
result 0 retry-deleted apply_a
[[ $(remote admin-a "wc -l < '$system_log'") == 9 ]]
[[ $(sql a 'SELECT COUNT(*) FROM deletion_events') == 1 ]]
[[ $(sql a 'SELECT COUNT(*) FROM pending_actions') == 0 ]]
remote b 'if command -v ruby; then exit 1; fi'

python3 - "$out" "$files" "$base" <<'PY'
import json
from pathlib import Path
import sys

out, watched, base = Path(sys.argv[1]), sys.argv[2].split(), sys.argv[3]
for name, status, path in [
    ("plan-failed", "failed", watched[0]),
    ("plan-unknown", "unknown", watched[0]),
    ("plan-after-mtime", "pending", watched[0]),
    ("plan-deleted-failure", "failed", base + "/delete-me"),
]:
    actions = json.loads((out / (name + ".json")).read_text())["hosts"][0]["actions"]
    assert len(actions) == 1 and actions[0]["status"] == status, actions
    assert actions[0]["paths"] == [path], actions
PY

echo 'Verified action aggregation, credentials, timeout, interruption, write recovery and withdrawal on Arch.'
