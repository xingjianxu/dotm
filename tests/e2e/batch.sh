#!/usr/bin/env bash
set -euo pipefail
umask 077

[[ $# == 1 && -f $1/current/ssh_config ]] || {
    echo 'Usage: batch.sh /data/dotm/runs/<fresh-dual-run>' >&2
    exit 2
}
run=$1
out=$(mktemp -d "$run/batch.XXXXXXXX")
config=$run/current/ssh_config
base=/var/tmp/dotm-batch12
db=/var/lib/dotm/state.db
lock=/run/dotm/apply.lock
policy=/etc/sudoers.d/zz-dotm-batch12
remote() { ssh -T -F "$config" "$@"; }
on_a() { remote a "cd '$repo' && $1"; }
admin() {
    local guest=$1 command
    printf -v command %q "$2"
    remote "admin-$guest" "sudo -n /usr/bin/bash -c $command"
}
sql() { printf '%s\n' "$2" | remote "admin-$1" "sqlite3 -readonly -batch '$db'"; }
last() { sql "$1" 'SELECT bundle_sha256 FROM last_success'; }
sha() { remote "admin-$1" "sha256sum '$db'"; }
expect() {
    local wanted=$1 label=$2 actual=0 invocation
    shift 2
    printf -v invocation '%q ' "$@"
    printf '%s\t%s\n' "$label" "$invocation" >> "$out/commands.tsv"
    "$@" > "$out/$label.json" 2> "$out/$label.err" || actual=$?
    printf '%s\t%s\t%s\n' "$label" "$wanted" "$actual" >> "$out/exits.tsv"
    if [[ $actual != "$wanted" ]]; then
        cat "$out/$label.json" "$out/$label.err" >&2
        printf 'Expected %s to return %s, got %s\n' "$label" "$wanted" "$actual" >&2
        return 1
    fi
}
wait_for() {
    local attempts=0
    until "$@"; do
        (( ++attempts < 40 )) || { echo "Timed out waiting for $*" >&2; return 1; }
        sleep 0.1
    done
}
read_b() { [[ $(admin b "cat '$base/step'") == "$1" ]]; }
new_b_success() { [[ $(last b) != "$1" ]]; }
role_b() { remote b '! command -v ruby && ! command -v git && ! findmnt -rn -t 9p,virtiofs'; }
release_gates() {
    admin a "touch '$base/serial.release' '$base/parallel.release'" || true
    admin b "rm -f '$policy'" || true
}
trap release_gates EXIT

repo=$(remote a 'mktemp -d /var/tmp/dotm-batch-workspace.XXXXXXXX')
[[ $(remote a 'sha256sum /usr/bin/dotm') == "$(remote b 'sha256sum /usr/bin/dotm')" ]]
remote a 'pacman -Q dotm ruby ruby-erb; uname -r; sha256sum /usr/bin/dotm' > "$out/a-version"
remote b 'pacman -Q dotm; uname -r; sha256sum /usr/bin/dotm' > "$out/b-version"
role_b
for guest in a b; do
    [[ $(sql "$guest" 'SELECT count(*) FROM apply_runs') == 0 ]]
    admin "$guest" "/usr/bin/dotm config set host node-$guest"
    admin "$guest" "install -d -m 0755 '$base'"
done
admin a "rm -f '$base/serial.release' '$base/parallel.release'; tee '$base/gate' >/dev/null && chmod 0755 '$base/gate'" <<'GATE'
#!/usr/bin/bash
set -euo pipefail
base=/var/tmp/dotm-batch12
phase=$1
printf '%s\n' "$$" > "$base/$phase.started"
while [[ ! -e $base/$phase.release ]]; do sleep 0.1; done
printf '%s\n' "$phase" >> "$base/gates.log"
GATE
sed -e 's/^Host dotm-control$/Host node-a dotm-control/' \
    -e 's/^Host dotm-target$/Host node-b wrong-b dotm-target/' \
    "$run/current/guest-ssh/config" | on_a 'cat > ~/.ssh/config; mkdir hosts'

manifest() {
    local guest=$1 value=$2 mode=$3
    {
        printf "file '%s/step', content: '%s'\n" "$base" "$value"
        if [[ $mode != withdraw ]]; then
            printf "file '%s/victim', content: 'managed victim'\n" "$base"
            if [[ $guest == b ]]; then printf "file '%s/clean', content: 'unmodified'\n" "$base"; fi
        fi
        if [[ $guest == a && $mode == gate ]]; then
            printf "action 'batch-gate', watch: ['%s/step'], command: ['%s/gate', '%s'], timeout: 45\n" "$base" "$base" "$value"
        fi
    } | on_a "cat > hosts/node-$guest.rb"
}
batch() { on_a 'dotm apply --host node-a --host node-b --sudo --json'; }
manifest a initial normal
manifest b initial normal
cat > "$out/ssh-auth.py" <<'PY'
import json
import os
from pathlib import Path
import re
import select
import shlex
import subprocess
import sys
import time

config, repo, command, mode, report_path = sys.argv[1:]
remote = f"cd {shlex.quote(repo)} && LC_ALL=C dotm {command} --host node-a --host node-b --sudo --json"
if mode == "redirected":
    remote += " </dev/null"
remote += f" >{mode}.json 2>{mode}.err"
args = ["ssh", "-F", config]
pty = subprocess.Popen([*args, "-tt", "a", remote], stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                       stderr=subprocess.STDOUT)
text = b""
answered = 0
prompt_at = None
deadline = time.monotonic() + 25
prompt = b"Are you sure you want to continue connecting"
try:
    while pty.poll() is None or select.select([pty.stdout], [], [], 0)[0]:
        if time.monotonic() >= deadline:
            raise TimeoutError(text.decode(errors="replace"))
        if select.select([pty.stdout], [], [], 0.05)[0]:
            chunk = os.read(pty.stdout.fileno(), 4096)
            if not chunk:
                break
            text += chunk
            sys.stdout.buffer.write(chunk)
            sys.stdout.flush()
        count = text.count(prompt)
        assert count <= answered + 1, text.decode(errors="replace")
        if count > answered:
            now = time.monotonic()
            if prompt_at is None:
                prompt_at = now
            if now - prompt_at >= 0.6:
                pty.stdin.write(b"yes\n")
                pty.stdin.flush()
                answered += 1
                prompt_at = None
    assert pty.wait() == 0, text.decode(errors="replace")
    assert answered == 2, text.decode(errors="replace")
    assert re.findall(rb"authenticity of host '(dotm-(?:control|target))", text) == [b"dotm-control", b"dotm-target"], text
finally:
    if pty.poll() is None:
        pty.kill()
        pty.wait()
response = subprocess.check_output([*args, "-T", "a", f"cd {shlex.quote(repo)} && cat {mode}.json"])
report = json.loads(response)
assert report["command"] == command, report
assert [(r["host"], r["exit_code"]) for r in report["hosts"]] == [("node-a", 0), ("node-b", 0)], report
Path(report_path).write_bytes(response)
PY
ssh_auth_config() {
    sed -e 's/^Host dotm-control$/Host node-a dotm-control/' \
        -e 's/^Host dotm-target$/Host node-b wrong-b dotm-target/' \
        -e 's/BatchMode yes/BatchMode no/' \
        -e 's/StrictHostKeyChecking yes/StrictHostKeyChecking ask/' \
        -e "s@~/.ssh/dotm-lab-known_hosts@$repo/$1-known-hosts@" \
        "$run/current/guest-ssh/config" | on_a 'cat > ~/.ssh/config'
}
authenticate() {
    local command=$1 mode=$2
    ssh_auth_config "$mode"
    expect 0 "auth-$mode" python3 "$out/ssh-auth.py" "$config" "$repo" "$command" "$mode" "$out/$mode.json"
}
on_a 'dotm config set jobs 1'
authenticate plan serial-plan
on_a 'dotm config unset jobs'
authenticate plan parallel-plan
[[ $(sql a 'SELECT count(*) FROM apply_runs') == 0 && $(sql b 'SELECT count(*) FROM apply_runs') == 0 ]]
authenticate apply tty-apply
authenticate apply redirected
[[ $(sql a 'SELECT count(*) FROM apply_runs') == 2 && $(sql b 'SELECT count(*) FROM apply_runs') == 2 ]]
sed -e 's/^Host dotm-control$/Host node-a dotm-control/' \
    -e 's/^Host dotm-target$/Host node-b wrong-b dotm-target/' \
    "$run/current/guest-ssh/config" | on_a 'cat > ~/.ssh/config'

expect 0 initial-plan on_a 'dotm plan --host node-a --host node-b --sudo --json'
expect 0 initial-apply batch

on_a 'dotm config set jobs 1'
manifest a serial gate
manifest b serial normal
b_success=$(last b)
expect 0 serial-apply batch &
serial_pid=$!
wait_for admin a "test -s '$base/serial.started'"
[[ $(admin b "cat '$base/step'") == initial && $(last b) == "$b_success" ]]
admin a "touch '$base/serial.release'"
wait "$serial_pid"
read_b serial

on_a 'dotm config unset jobs'
manifest a parallel gate
manifest b parallel normal
b_success=$(last b)
expect 0 parallel-apply batch &
parallel_pid=$!
wait_for admin a "test -s '$base/parallel.started'"
wait_for read_b parallel
wait_for new_b_success "$b_success"
held=0
admin a "flock -n '$lock' true" || held=$?
[[ $held == 1 ]]
expect 0 lock-local on_a "touch '$repo/local-started'; dotm apply --sudo --json" &
local_pid=$!
wait_for on_a "test -f '$repo/local-started'"
# Wait until the second, local apply has reached the target-side lock.
lock_inode=$(admin a "stat -c %i '$lock'")
wait_for admin a "grep -Eq -- '->[[:space:]]+FLOCK.*:$lock_inode ' /proc/locks"
kill -0 "$local_pid"
[[ ! -s $out/lock-local.json ]]
admin a "touch '$base/parallel.release'"
wait "$parallel_pid"
wait "$local_pid"
[[ $(admin a "cat '$base/gates.log'") == $'serial\nparallel' ]]
expect 0 text-batch on_a 'dotm apply --host node-a --host node-b --sudo'
python3 - "$out/text-batch.json" <<'PYTHON'
from pathlib import Path
import sys

text = Path(sys.argv[1]).read_text()
main, summary = text.split("Deployment summary", 1)
for host in ("node-a", "node-b"):
    assert any(host in line and "Apply preview" in line for line in main.splitlines()), text
    assert any(host in line and "succeeded" in line for line in summary.splitlines()), text
assert main.count("Apply succeeded") == 2, text
assert summary.index("node-a") < summary.index("node-b"), text
PYTHON

admin b "tee '$policy' >/dev/null && chmod 0440 '$policy' && visudo -cf '$policy'" <<'SUDOERS'
runner ALL=(root) !/usr/bin/dotm
SUDOERS
manifest a permission normal
manifest b permission normal
b_success=$(last b)
b_db=$(sha b)
expect 1 denied batch
[[ $(admin a "cat '$base/step'") == permission && $(last b) == "$b_success" && $(sha b) == "$b_db" ]]
admin b "rm -f '$policy'"

manifest a combined normal
on_a "printf '%s\\n' \"raise 'batch fallback build failure'\" > hosts/node-b.rb; cp hosts/node-a.rb hosts/wrong-b.rb"
expect 4 mixed on_a 'dotm apply --host node-a --host node-b --host wrong-b --sudo --json'
[[ $(admin a "cat '$base/step'") == combined && $(last b) == "$b_success" && $(sha b) == "$b_db" ]]

cat > "$out/terminal.py" <<'PY'
import os
from pathlib import Path
import re
import select
import shlex
import subprocess
import sys
import time

config, repo, base, mode = sys.argv[1:]
cmd = f"cd {shlex.quote(repo)} && dotm apply --host node-a --host node-b --sudo --json > {mode}.json 2> {mode}.err"
expected = [(b"node-a", b"victim"), (b"node-b", b"clean"), (b"node-b", b"victim")]
with subprocess.Popen(["ssh", "-tt", "-F", config, "a", cmd], stdin=subprocess.PIPE,
                      stdout=subprocess.PIPE, stderr=subprocess.STDOUT) as child:
    text = b""
    seen = []
    deadline = time.monotonic() + 40
    while child.poll() is None or select.select([child.stdout], [], [], 0)[0]:
        if time.monotonic() > deadline:
            child.kill()
            raise TimeoutError(text.decode(errors="replace"))
        if not select.select([child.stdout], [], [], 0.25)[0]:
            continue
        data = os.read(child.stdout.fileno(), 4096)
        if not data:
            break
        sys.stdout.buffer.write(data)
        sys.stdout.flush()
        text += data
        matches = list(re.finditer(rb'(node-[ab]): Withdrawn "([^"]+)"[^\r\n]*\? ', text))
        for match in matches[len(seen):]:
            host, file = match.groups()
            name = os.fsencode(Path(os.fsdecode(file)).name)
            assert (host, name) == expected[len(seen)], (host, name, text)
            if not seen:
                if mode == "interactive":
                    guest, operation, content = "admin-b", f"sudo -n tee '{base}/victim'", b"changed after preflight"
                else:
                    guest = "a"
                    operation = f"cd {shlex.quote(repo)} && cat > hosts/node-a.rb"
                    content = f"file '{base}/step', content: 'new after preflight'\n".encode()
                subprocess.run(["ssh", "-T", "-F", config, guest, operation], input=content,
                               stdout=subprocess.DEVNULL, check=True)
            if host == b"node-b" and name == b"clean":
                subprocess.run(["ssh", "-T", "-F", config, "admin-a",
                                f"sudo -n test -f '{base}/victim'"], check=True)
            seen.append((host, name))
            child.stdin.write(b"delete\n")
            child.stdin.flush()
    assert seen == expected, (seen, text)
    sys.exit(child.wait())
PY

manifest a withdrawn withdraw
manifest b withdrawn withdraw
expect 0 interactive-tty python3 "$out/terminal.py" "$config" "$repo" "$base" interactive
on_a 'cat interactive.json' > "$out/interactive.json"
admin a "test ! -e '$base/victim'"
admin b "test ! -e '$base/clean'"
[[ $(admin b "cat '$base/victim'") == 'changed after preflight' ]]

manifest a second normal
manifest b second normal
expect 0 reseed batch
a_success=$(last a)
a_db=$(sha a)
manifest a stale withdraw
manifest b stale withdraw
expect 1 stale-tty python3 "$out/terminal.py" "$config" "$repo" "$base" stale
on_a 'cat stale.json' > "$out/stale.json"
grep -F 'configuration changed since withdrawal preflight' "$out/stale.json" >/dev/null
[[ $(admin a "cat '$base/victim'") == 'managed victim' && $(last a) == "$a_success" && $(sha a) == "$a_db" ]]
admin b "test ! -e '$base/victim'"

# Fail after B records its first replacement, with A succeeding independently.
# Grow the same tmpfs for the retry and require the completed inode to survive.
first="$base/partial-first"
second="$base/partial-z/second"
admin b "mkdir '$base/partial-z'; mount -t tmpfs -o size=64k,mode=0755 tmpfs '$base/partial-z'"
manifest a seed-partial normal
manifest b seed-partial normal
on_a "cat >> hosts/node-b.rb" <<RUBY
file '$first', content: 'old first'
file '$second', content: 'old second'
RUBY
expect 0 partial-seed batch
last a > "$out/partial-a-before.sha"
last b > "$out/partial-b-before.sha"
when_old=$(admin b "stat -c '%i %y' '$second'")
manifest a partial-success normal
manifest b partial-failure normal
on_a "cat >> hosts/node-b.rb" <<RUBY
file '$first', content: 'new first'
file '$second', content: ('z' * 131072)
RUBY
expect 1 partial-fail batch
last a > "$out/partial-a-failed.sha"
last b > "$out/partial-b-failed.sha"
[[ $(< "$out/partial-a-before.sha") != "$(< "$out/partial-a-failed.sha")" ]]
cmp "$out/partial-b-before.sha" "$out/partial-b-failed.sha"
[[ $(admin a "cat '$base/step'") == partial-success ]]
[[ $(admin b "cat '$first'") == 'new first' && $(admin b "cat '$second'") == 'old second' ]]
[[ $(admin b "stat -c '%i %y' '$second'") == "$when_old" ]]
sql b "SELECT path, status FROM apply_run_resources WHERE run_id = (SELECT max(id) FROM apply_runs) AND path IN ('$first', '$second') ORDER BY path" > "$out/partial-b-failed-resources"
printf '%s|completed\n%s|failed\n' "$first" "$second" | diff - "$out/partial-b-failed-resources"
completed_stamp=$(admin b "stat -c '%i %y' '$first'")
expect 0 partial-retry-plan on_a 'dotm plan --host node-a --host node-b --sudo --json'
admin b "mount -o remount,size=1m '$base/partial-z'"
expect 0 partial-retry batch
last a > "$out/partial-a-retry.sha"
last b > "$out/partial-b-retry.sha"
[[ $(admin b "stat -c '%i %y' '$first'") == "$completed_stamp" ]]
[[ $(admin b "stat -c %s '$second'") == 131072 ]]
admin b "sha256sum '$first' '$second'" > "$out/partial-b-retry-files"
sql b "SELECT path, status FROM apply_run_resources WHERE run_id = (SELECT max(id) FROM apply_runs) AND path IN ('$first', '$second') ORDER BY path" > "$out/partial-b-retry-resources"
role_b
[[ $(last a) && $(last b) ]]
for guest in a b; do
    sql "$guest" 'SELECT bundle_sha256 FROM last_success; SELECT path FROM deletion_events ORDER BY path' > "$out/state-$guest"
done

python3 - "$out" "$base" <<'PY'
import json
from pathlib import Path
import sys

out = Path(sys.argv[1])
base = sys.argv[2]

def result(label, hosts, codes, command="apply"):
    report = json.loads((out / f"{label}.json").read_text())
    assert report["schema_version"] == 1 and report["command"] == command, report
    assert [item["host"] for item in report["hosts"]] == hosts, report
    assert [item["exit_code"] for item in report["hosts"]] == codes, report
    for item in report["hosts"]:
        if item["exit_code"] == 0:
            assert len(item["bundle_sha256"]) == len(item["workspace_fingerprint"]) == 64, item
    return report["hosts"]

hosts = ["node-a", "node-b"]
result("initial-plan", hosts, [0, 0], "plan")
for label in ["initial-apply", "serial-apply", "parallel-apply", "reseed"]:
    result(label, hosts, [0, 0])
local, = result("lock-local", ["node-a"], [0])
parallel, _ = result("parallel-apply", hosts, [0, 0])
assert local["bundle_sha256"] == parallel["bundle_sha256"]
result("denied", hosts, [0, 1])
result("mixed", hosts + ["wrong-b"], [0, 2, 4])
a, b = result("interactive", hosts, [0, 0])
assert a["withdrawal_results"][base + "/victim"].startswith("delete"), a
assert b["withdrawal_results"][base + "/clean"].startswith("delete"), b
assert b["withdrawal_results"][base + "/victim"] == "skipped_changed", b
result("stale", hosts, [1, 0])
a, b = result("partial-fail", hosts, [0, 1])
assert a["bundle_sha256"] == (out / "partial-a-failed.sha").read_text().strip(), a
assert len(b["bundle_sha256"]) == 64, b
assert b["bundle_sha256"] != (out / "partial-b-before.sha").read_text().strip(), b
_, plan_b = result("partial-retry-plan", hosts, [0, 0], "plan")
changes = {item["path"]: item["change"] for item in plan_b["changes"]}
assert changes[base + "/partial-first"] == "unchanged", changes
assert changes[base + "/partial-z/second"] != "unchanged", changes
again_a, again_b = result("partial-retry", hosts, [0, 0])
assert again_a["bundle_sha256"] == a["bundle_sha256"], again_a
assert again_b["bundle_sha256"] == b["bundle_sha256"] == (out / "partial-b-retry.sha").read_text().strip(), again_b
PY
printf 'Verified jobs, same-machine locking, ordered confirmations, and per-host failure isolation on Arch A/B. Evidence %s\n' "$out"
