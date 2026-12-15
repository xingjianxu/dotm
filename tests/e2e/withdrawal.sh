#!/usr/bin/env bash
set -euo pipefail

[[ $# == 1 && -f $1/current/ssh_config ]] || {
    echo 'Usage: withdrawal.sh /data/dotm/runs/<fresh-dual-run>' >&2
    exit 2
}
run=$1
out=$run/withdrawal-acceptance
mkdir "$out"
config=$run/current/ssh_config
remote() { ssh -T -F "$config" "$@"; }
db=/var/lib/dotm/state.db
on_a() { remote a "cd '$repo' && $1"; }
sql() { remote "admin-$1" "sqlite3 -readonly -batch '$db' \"$2\""; }
target() { remote "admin-$scope" "sudo -n $*"; }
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
select_json() {
    python3 -c 'import json,sys; print(json.load(sys.stdin)["hosts"][0][sys.argv[1]])' "$1"
}
set_manifest() { on_a 'cat > hosts/lab.rb'; }
base=.dotm-issue11
sudo_policy=/etc/sudoers.d/zz-dotm-issue11
sudo_log=/var/log/dotm-issue11-sudo.log
restrict_b() {
    remote admin-b "sudo -n tee '$sudo_policy' >/dev/null && sudo -n chmod 0440 '$sudo_policy' && sudo -n visudo -cf '$sudo_policy'" <<'SUDOERS'
Defaults:runner logfile="/var/log/dotm-issue11-sudo.log", loglinelen=0
runner ALL=(root) !/usr/bin/dotm
runner ALL=(root) NOPASSWD: /usr/bin/dotm apply --bundle - --json
SUDOERS
}
allow_baseline_b() {
    remote admin-b "sudo -n rm -f '$sudo_policy'"
}
cleanup() {
    local guest
    allow_baseline_b
    for guest in a b; do
        remote "admin-$guest" "sudo -n chattr -i '$(home "$guest")/$base/breakable' 2>/dev/null || true"
    done
}
home() {
    if [[ $1 == a ]]; then echo /home/alice; else echo /srv/home/alice; fi
}
trap cleanup EXIT
repo=$(remote a 'mktemp -d /var/tmp/dotm-withdrawal.XXXXXXXX')
[[ $(remote a 'sha256sum /usr/bin/dotm') == "$(remote b 'sha256sum /usr/bin/dotm')" ]]
remote b 'if command -v ruby; then exit 1; fi'
remote admin-a 'sudo -n /usr/bin/dotm config set host lab'
on_a 'mkdir hosts features; cat > features/lower.rb' <<'RUBY'
file '~/.dotm-issue11/revert', content: 'lower'
RUBY
on_a 'cat > features/upper.rb' <<'RUBY'
file '~/.dotm-issue11/revert', content: 'upper'
RUBY
on_a 'cat > both.rb' <<'RUBY'
default_user 'alice'
use_feature 'lower'
use_feature 'upper'
directory '~/.dotm-issue11/preserved'
symlink '~/.dotm-issue11/link', to: 'missing'
%w[breakable changed defer file gone keep redeclare survivor].each do |item|
  file "~/.dotm-issue11/#{item}", content: item
end
RUBY
cat > "$out/tty.py" <<'PYTHON'
import os
from pathlib import Path
import re
import select
import subprocess
import sys
import time

config, guest, workspace, home, mode = sys.argv[1:]
cmd = f"cd '{workspace}' && dotm apply --sudo"
if guest == "b":
    cmd += " --host lab"
with subprocess.Popen(["ssh", "-tt", "-F", config, "a", cmd],
                      stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                      stderr=subprocess.STDOUT) as child:
    deadline = time.monotonic() + 30
    text = b""
    seen = set()
    while child.poll() is None or select.select([child.stdout], [], [], 0)[0]:
        if time.monotonic() >= deadline:
            child.kill()
            raise TimeoutError(text.decode(errors="replace"))
        if not select.select([child.stdout], [], [], 0.25)[0]:
            continue
        output = os.read(child.stdout.fileno(), 4096)
        if not output:
            break
        sys.stdout.buffer.write(output)
        sys.stdout.flush()
        text += output
        for match in re.finditer(rb'Withdrawn "([^"]+)"[^\r\n]*\? ', text):
            name = Path(os.fsdecode(match[1])).name
            if name in seen:
                continue
            seen.add(name)
            if mode == "interact" and name in {"file", "link", "changed"}:
                decision = b"d\n"
            elif mode == "interact" and name == "keep":
                decision = b"\n"
            elif mode in {"failure", "retry"} and name == "breakable":
                decision = b"delete\n"
            elif mode == "checkpoint" and name == "revert":
                decision = b"delete\n"
            else:
                decision = b"defer\n"
            child.stdin.write(decision)
            child.stdin.flush()
            if mode == "interact" and name == "changed":
                path = f"{home}/.dotm-issue11/changed"
                subprocess.run(["ssh", "-T", "-F", config, f"admin-{guest}",
                                f"sudo -n tee '{path}' >/dev/null"],
                               input=b"after confirmation preview", check=True)
    if mode == "empty":
        assert not seen, text
    else:
        assert seen, text
    if mode == "interact":
        assert {"file", "link", "changed", "keep"} <= seen, seen
    sys.exit(child.wait())
PYTHON
on_a 'cp both.rb hosts/lab.rb'
on_a 'cat > versions.py' <<'PYTHON'
import hashlib
import json
from pathlib import Path
import sys

payload = Path(sys.argv[1]).read_bytes()
for version in sys.argv[2:]:
    header = {"frame_version": int(version), "expect_sha256": hashlib.sha256(payload).hexdigest(),
              "bundle_size": len(payload), "delete_decisions": []}
    sys.stdout.buffer.write(json.dumps(header).encode() + b"\n" + payload)
PYTHON
initial_archive=$(on_a "dotm build --host lab | python -c 'import json, sys; print(json.load(sys.stdin)[\"path\"])'")
before=$(remote admin-a "sha256sum '$db'; sudo -n stat -c '%y' /run/dotm/apply.lock")
result 4 a-post-preflight-v2 on_a "python versions.py '$initial_archive' 3 2 | sudo -n -- /usr/bin/dotm apply --bundle - --json --local-withdrawal-preflight"
rg -F 'unsupported frame_version' "$out/a-post-preflight-v2.err"
python3 - "$out/a-post-preflight-v2.json" <<'PYTHON'
import json
from pathlib import Path
import sys

preview, denied = map(json.loads, Path(sys.argv[1]).read_text().splitlines())
assert preview["delete_candidates"] == []
assert denied["command"] == "apply" and denied["hosts"][0]["exit_code"] == 4
PYTHON
[[ $(remote admin-a "sha256sum '$db'; sudo -n stat -c '%y' /run/dotm/apply.lock") == "$before" ]]
remote admin-a "sudo -n test ! -e '$(home a)/$base'"

for scope in a b; do
    args=()
    if [[ $scope == b ]]; then args=(--host lab); fi
    [[ $(sql "$scope" 'SELECT count(*) FROM apply_runs') == 0 ]]
    if [[ $scope == b ]]; then
        restrict_b
        before=$(remote admin-b "sha256sum '$db'")
        result 1 b-unauthorized-plan on_a 'dotm plan --host lab --sudo --json'
        rg -i 'not allowed|password is required' "$out/b-unauthorized-plan.err"
        result 4 b-trailing-v4 on_a "{ python versions.py '$initial_archive' 4; printf x; } | ssh -T lab sudo -n -- /usr/bin/dotm apply --bundle - --json"
        rg -F 'trailing bytes' "$out/b-trailing-v4.err"
        [[ $(remote admin-b "sha256sum '$db'") == "$before" ]]
        target "test ! -e '$(home b)/$base'"
        python3 "$out/tty.py" "$config" b "$repo" "$(home b)" empty > "$out/b-strict-empty.txt"
        rg -F 'Host lab' "$out/b-strict-empty.txt"
        rg -F 'Apply succeeded' "$out/b-strict-empty.txt"
        [[ $(sql b 'SELECT count(*) FROM apply_runs') == 1 ]]
        allow_baseline_b
    fi
    result 0 "$scope-initial" on_a "dotm apply --sudo --json ${args[*]}"
    [[ $(target cat "'$(home "$scope")/$base/revert'") == upper ]]
done
[[ $(select_json bundle_sha256 < "$out/a-initial.json") == "$(select_json bundle_sha256 < "$out/b-initial.json")" ]]
on_a "sed '/feature .upper./d' both.rb > hosts/lab.rb"
for scope in a b; do
    args=()
    if [[ $scope == b ]]; then args=(--host lab); fi
    result 0 "$scope-fallback-plan" on_a "dotm plan --sudo --json ${args[*]}"
    [[ $(select_json delete_candidates < "$out/$scope-fallback-plan.json") == '[]' ]]
    result 0 "$scope-fallback-apply" on_a "dotm apply --sudo --json ${args[*]}"
    [[ $(target cat "'$(home "$scope")/$base/revert'") == lower ]]
done
set_manifest <<'RUBY'
default_user 'alice'
file '~/.dotm-issue11/survivor', content: 'during defer'
RUBY
for scope in a b; do
    args=()
    if [[ $scope == b ]]; then args=(--host lab); fi
    result 0 "$scope-withdrawn-plan" on_a "dotm plan --sudo --json ${args[*]}"
    result 0 "$scope-deferred" on_a "dotm apply --sudo --json ${args[*]}"
    [[ $(target cat "'$(home "$scope")/$base/survivor'") == 'during defer' ]]
    result 0 "$scope-pending" on_a "dotm plan --sudo --json ${args[*]}"
    python3 - "$out/$scope-deferred.json" "$out/$scope-pending.json" <<'PYTHON'
import json
from pathlib import Path
import sys

applied, preview = (json.loads(Path(path).read_text())["hosts"][0] for path in sys.argv[1:])
expected = {"breakable", "changed", "defer", "file", "gone", "keep", "link", "redeclare", "revert"}
candidates = {Path(item["path"]).name: item for item in preview["delete_candidates"]}
assert candidates.keys() == expected, candidates
assert all(item["pending"] and len(item["fingerprint"]) == 64 for item in candidates.values())
assert candidates["link"]["kind"] == "symlink"
assert set(applied["withdrawal_results"].values()) == {"deferred"}
assert applied["exit_code"] == 0
PYTHON
    [[ $(sql "$scope" 'SELECT count(*) FROM pending_withdrawals') == 9 ]]
    [[ $(sql "$scope" 'SELECT count(*) FROM deletion_events') == 0 ]]
done
old_digest=$(select_json bundle_sha256 < "$out/a-pending.json")
for scope in a b; do
    if [[ $scope == b ]]; then restrict_b; fi
    python3 "$out/tty.py" "$config" "$scope" "$repo" "$(home "$scope")" interact > "$out/$scope-interact.txt"
    if [[ $scope == b ]]; then
        remote admin-b "sudo -n cat '$sudo_log'" > "$out/b-strict-sudo.log"
        [[ $(rg -c 'COMMAND=/usr/bin/dotm apply --bundle - --json$' "$out/b-strict-sudo.log") == 5 ]]
        allow_baseline_b
    fi
    rg -F 'deletion skipped because the path changed after preflight' "$out/$scope-interact.txt"
    rg -F 'kept and no longer managed' "$out/$scope-interact.txt"
    path=$(home "$scope")/$base
    target "test ! -e '$path/file'"
    target "test ! -L '$path/link'"
    target "test -d '$path/preserved'"
    target "test -f '$path/keep'"
    [[ $(target cat "'$path/changed'") == 'after confirmation preview' ]]
    [[ $(sql "$scope" 'SELECT count(*) FROM deletion_events') == 2 ]]
    [[ $(sql "$scope" 'SELECT count(*) FROM pending_withdrawals') == 6 ]]
    target "rm '$path/gone'"
    on_a "cat > '$scope-old.json'" < "$out/$scope-pending.json"
done

set_manifest <<'RUBY'
default_user 'alice'
file '~/.dotm-issue11/survivor', content: 'new package'
file '~/.dotm-issue11/redeclare', content: 'reclaimed'
RUBY
on_a 'cat > frame.py' <<'PYTHON'
import hashlib
import json
from pathlib import Path
import sys

mode, plan, archive, old_digest = sys.argv[1:]
payload = Path(archive).read_bytes()
digest = hashlib.sha256(payload).hexdigest()
assert old_digest != digest
item = next(item for item in json.loads(Path(plan).read_text())["hosts"][0]["delete_candidates"]
            if Path(item["path"]).name == "revert")
header = {"frame_version": 1, "expect_sha256": old_digest if mode == "wrong-package" else digest,
          "bundle_size": len(payload),
          "delete_decisions": [{"path": item["path"], "action": "delete", "fingerprint": item["fingerprint"]}]}
sys.stdout.buffer.write(json.dumps(header).encode() + b"\n" + payload)
PYTHON
on_a "dotm build --host lab > build.json"
arc=$(on_a "python -c 'import json; print(json.load(open(\"build.json\"))[\"path\"])'")
for scope in a b; do
    consumer='sudo -n -- /usr/bin/dotm apply --bundle - --json'
    if [[ $scope == b ]]; then consumer="ssh -T lab $consumer"; fi
    before=$(sql "$scope" 'SELECT bundle_sha256 FROM last_success')
    result 4 "$scope-wrong-package" on_a "python frame.py wrong-package '$scope-old.json' '$arc' '$old_digest' | $consumer"
    [[ $(sql "$scope" 'SELECT bundle_sha256 FROM last_success') == "$before" ]]
    result 0 "$scope-stale-fingerprint" on_a "python frame.py replay '$scope-old.json' '$arc' '$old_digest' | $consumer"
    rg -F '"skipped_changed"' "$out/$scope-stale-fingerprint.json"
    [[ $(target cat "'$(home "$scope")/$base/revert'") == lower ]]
    [[ $(target cat "'$(home "$scope")/$base/redeclare'") == reclaimed ]]
    [[ $(sql "$scope" "SELECT count(*) FROM pending_withdrawals WHERE path LIKE '%/gone' OR path LIKE '%/redeclare'") == 0 ]]
    [[ $(sql "$scope" "SELECT count(*) FROM managed_resources WHERE path LIKE '%/gone'") == 0 ]]
    [[ $(sql "$scope" 'SELECT count(*) FROM deletion_events') == 2 ]]
    args=()
    if [[ $scope == b ]]; then args=(--host lab); fi
    result 0 "$scope-edited-plan" on_a "dotm plan --sudo --json ${args[*]}"
    python3 - "$out/$scope-edited-plan.json" <<'PYTHON'
import json
import sys
report = json.load(open(sys.argv[1]))["hosts"][0]
candidate = next(item for item in report["delete_candidates"] if item["path"].endswith("/changed"))
assert candidate["locally_modified"] is True, report
PYTHON
    target "chattr +i '$(home "$scope")/$base/breakable'"
done

set_manifest <<'RUBY'
default_user 'alice'
file '~/.dotm-issue11/survivor', content: 'recovery package'
file '~/.dotm-issue11/redeclare', content: 'reclaimed'
RUBY
for scope in a b; do
    before=$(sql "$scope" 'SELECT bundle_sha256 FROM last_success')
    code=0
    python3 "$out/tty.py" "$config" "$scope" "$repo" "$(home "$scope")" failure > "$out/$scope-failure.txt" || code=$?
    [[ $code == 1 ]]
    rg -F 'Operation not permitted' "$out/$scope-failure.txt"
    [[ $(sql "$scope" 'SELECT bundle_sha256 FROM last_success') == "$before" ]]
    [[ $(sql "$scope" 'SELECT status FROM apply_runs ORDER BY id DESC LIMIT 1') == failed ]]
    [[ $(sql "$scope" 'SELECT count(*) FROM deletion_events') == 2 ]]
    target "chattr -i '$(home "$scope")/$base/breakable'"
    target "test -f '$(home "$scope")/$base/breakable'"
    python3 "$out/tty.py" "$config" "$scope" "$repo" "$(home "$scope")" retry > "$out/$scope-retry.txt"
    target "test ! -e '$(home "$scope")/$base/breakable'"
    [[ $(sql "$scope" 'SELECT bundle_sha256 FROM last_success') != "$before" ]]
    [[ $(sql "$scope" 'SELECT count(*) FROM deletion_events') == 3 ]]
    args=()
    if [[ $scope == b ]]; then args=(--host lab); fi
    result 0 "$scope-followup" on_a "dotm apply --sudo --json ${args[*]}"
    [[ $(sql "$scope" 'SELECT count(*) FROM deletion_events') == 3 ]]
    before=$(sql "$scope" 'SELECT run_id FROM last_success')
    remote "admin-$scope" "sudo -n sqlite3 '$db'" <<'SQL'
CREATE TRIGGER fail_deletion_event BEFORE INSERT ON deletion_events
BEGIN SELECT RAISE(ABORT, 'acceptance event checkpoint'); END;
SQL
    code=0
    python3 "$out/tty.py" "$config" "$scope" "$repo" "$(home "$scope")" checkpoint > "$out/$scope-checkpoint.txt" || code=$?
    [[ $code == 1 ]]
    rg -F 'acceptance event checkpoint' "$out/$scope-checkpoint.txt"
    [[ $(sql "$scope" 'SELECT run_id FROM last_success') == "$before" ]]
    [[ $(sql "$scope" 'SELECT count(*) FROM deletion_events') == 3 ]]
    stage=$(sql "$scope" 'SELECT stage FROM deletion_intents')
    [[ $stage == .dotm-delete-* ]]
    target "test ! -e '$(home "$scope")/$base/revert'"
    [[ $(target cat "'$(home "$scope")/$base/$stage/entry'") == lower ]]
    remote "admin-$scope" "sudo -n sqlite3 '$db' 'DROP TRIGGER fail_deletion_event'"
    path=$(home "$scope")/$base
    target "mv '$path' '$path-moved'"
    result 1 "$scope-parent-missing" on_a "dotm apply --sudo --json ${args[*]}"
    rg -F 'withdrawal parent is missing' "$out/$scope-parent-missing.err"
    [[ $(sql "$scope" 'SELECT run_id FROM last_success') == "$before" ]]
    [[ $(sql "$scope" 'SELECT count(*) FROM deletion_events') == 3 ]]
    [[ $(sql "$scope" 'SELECT stage FROM deletion_intents') == "$stage" ]]
    [[ $(target cat "'$path-moved/$stage/entry'") == lower ]]
    target "mkdir '$path'"
    result 1 "$scope-stage-missing" on_a "dotm apply --sudo --json ${args[*]}"
    rg -F 'cannot locate withdrawal staging directory' "$out/$scope-stage-missing.err"
    [[ $(sql "$scope" 'SELECT stage FROM deletion_intents') == "$stage" ]]
    [[ $(sql "$scope" 'SELECT run_id FROM last_success') == "$before" ]]
    [[ $(sql "$scope" 'SELECT count(*) FROM deletion_events') == 3 ]]
    target "rmdir '$path' && sudo -n mv '$path-moved' '$path'"
    remote "admin-$scope" "sudo -n sqlite3 '$db'" <<'SQL'
CREATE TRIGGER fail_intent_cleanup BEFORE DELETE ON deletion_intents
BEGIN SELECT RAISE(ABORT, 'acceptance intent cleanup'); END;
SQL
    result 1 "$scope-intent-cleanup" on_a "dotm apply --sudo --json ${args[*]}"
    rg -F 'acceptance intent cleanup' "$out/$scope-intent-cleanup.err"
    [[ $(sql "$scope" 'SELECT run_id FROM last_success') == "$before" ]]
    [[ $(sql "$scope" 'SELECT count(*) FROM deletion_events') == 4 ]]
    [[ $(sql "$scope" 'SELECT stage FROM deletion_intents') == "$stage" ]]
    target "test -d '$path/$stage' && sudo -n test ! -e '$path/$stage/entry'"
    remote "admin-$scope" "sudo -n sqlite3 '$db' 'DROP TRIGGER fail_intent_cleanup'"
    result 0 "$scope-recovered-event" on_a "dotm apply --sudo --json ${args[*]}"
    target "test ! -e '$(home "$scope")/$base/$stage'"
    [[ $(sql "$scope" 'SELECT count(*) FROM deletion_intents') == 0 ]]
    [[ $(sql "$scope" 'SELECT count(*) FROM deletion_events') == 4 ]]
    result 0 "$scope-recovered-followup" on_a "dotm apply --sudo --json ${args[*]}"
    [[ $(sql "$scope" 'SELECT count(*) FROM deletion_events') == 4 ]]
    sql "$scope" 'SELECT run_id, path FROM deletion_events ORDER BY run_id, path' | tee "$out/$scope-events"
done
remote b 'if command -v ruby; then exit 1; fi; test ! -e ~/hosts; test ! -e ~/.local/share/dotm'
printf 'Verified withdrawal, decisions, replay, SQLite history and retry on local A and SSH B.\n'
