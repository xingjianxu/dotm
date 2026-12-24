#!/usr/bin/env bash
set -euo pipefail

if [[ $# != 1 || ! -f $1/current/ssh_config ]]; then
    printf 'Usage: %s /data/dotm/runs/<fresh-dual-run>\n' "$0" >&2
    exit 2
fi
run=$1
config=$run/current/ssh_config
out=$(mktemp -d "$run/restore-originals.XXXXXXXX")
printf 'Evidence directory %s\n' "$out"
remote() { ssh -T -F "$config" "$@"; }
workspace=$(remote a 'mktemp -d /var/tmp/dotm-originals.XXXXXXXX')
target=/etc/dotm-originals-fixture-${workspace##*.}
watch_log=/var/tmp/dotm-originals-watch-${workspace##*.}
watch="action 'verify restored file', watch: '$target', command: ['/usr/bin/cp', '$target', '$watch_log']"
[[ $(remote a 'sha256sum /usr/bin/dotm') == "$(remote b 'sha256sum /usr/bin/dotm')" ]]
for guest in a b; do
    remote "admin-$guest" "sudo -n dotm config set host lab &&
        printf 'prior config\n' | sudo -n tee '$target' >/dev/null &&
        sudo -n chmod 0640 '$target' &&
        sudo -n ln -s missing-before '$target.link' &&
        printf 'prior archive\n' | sudo -n tee '$target.archive' >/dev/null"
done
remote a "cd '$workspace' && mkdir hosts && cat > hosts/lab.rb" <<RUBY
file '$target', mode: 0o600
file '$target.link', content: 'converted to a file'
file '$target.archive', content: 'managed archive'
$watch
RUBY
run_both() {
    local phase=$1 invocation=$2
    remote a "cd '$workspace' && dotm $invocation" > "$out/a-$phase.json"
    remote a "cd '$workspace' && dotm $invocation -H lab" > "$out/b-$phase.json"
}
run_both plan 'plan --json'
run_both takeover 'apply --no-confirm --json'
remote a "cd '$workspace' && printf \"file '%s', content: 'second version'\\n\" '$target' >> hosts/lab.rb"
run_both update 'apply --no-confirm --json'
printf '%s\n' "$watch" | remote a "cd '$workspace' && cat > hosts/lab.rb"
run_both pending 'apply --no-confirm --json'

python3 - "$config" "$workspace" "$out" "$target" "$watch_log" <<'PY'
import json
import os
from pathlib import Path
import re
import select
import subprocess
import sys
import time

config, workspace, output, target, watch_log = sys.argv[1:]
out = Path(output)
for guest in ("a", "b"):
    def report(phase):
        return json.loads((out / f"{guest}-{phase}.json").read_text())["hosts"][0]

    plan = {item["path"]: item for item in report("plan")["changes"]}
    assert plan[target]["save_original"] and plan[target]["backup_path"].startswith("/var/lib/dotm/originals/")
    first = {item["path"]: item for item in report("takeover")["changes"]}
    payload = first[target]["actual_backup_path"]
    archive = first[target + ".archive"]["actual_backup_path"]
    assert payload.endswith("/payload") and archive.endswith("/payload")
    pending = report("pending")
    assert all(value == "deferred" for value in pending["withdrawal_results"].values())
    candidates = {item["path"]: item for item in pending["delete_candidates"]}
    assert candidates[target]["original"]["kind"] == "file"
    assert candidates[target + ".link"]["original"]["kind"] == "symlink"

    cmd = f"cd '{workspace}' && dotm apply"
    if guest == "b":
        cmd += " -H lab"
    expected = {target, target + ".archive", target + ".link"}
    seen = set()
    output_bytes = b""
    with subprocess.Popen(
        ["ssh", "-tt", "-F", config, "a", cmd],
        stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
    ) as process:
        deadline = time.monotonic() + 45
        while True:
            if time.monotonic() > deadline:
                process.kill()
                raise TimeoutError(output_bytes.decode(errors="replace"))
            if not select.select([process.stdout], [], [], 0.3)[0]:
                if process.poll() is not None:
                    break
                continue
            data = os.read(process.stdout.fileno(), 4096)
            if not data:
                break
            output_bytes += data
            for match in re.finditer(r'已撤回 "([^"]+)"[^\r\n]*\? '.encode(), output_bytes):
                path = os.fsdecode(match[1])
                if path in seen:
                    continue
                seen.add(path)
                if path in expected:
                    assert "[r]恢复" in match[0].decode(), match[0]
                    process.stdin.write(b"\n" if path.endswith(".archive") else b"r\n")
                else:
                    process.stdin.write(b"s\n")
                process.stdin.flush()
        (out / f"{guest}-interactive.txt").write_bytes(output_bytes)
        assert process.wait() == 0, output_bytes
    assert expected <= seen, seen
    assert "已恢复原件" in output_bytes.decode(), output_bytes
    subprocess.run(
        ["ssh", "-T", "-F", config, f"admin-{guest}", "sudo -n bash -s", "--",
         target, payload, archive, watch_log],
        input=b"""set -euo pipefail
test "$(cat "$1")" = 'prior config'
test "$(cat "$4")" = 'prior config'
test "$(stat -c '%U:%G %a' "$1")" = 'root:root 640'
test "$(readlink "$1.link")" = missing-before
test "$(cat "$1.archive")" = 'managed archive'
test "$(cat "$3")" = 'prior archive'
test ! -e "$2"
test ! -e "$1.bak"
""", check=True,
    )
PY
run_both final 'plan --json'
python3 - "$out" "$target" <<'PY'
import json
from pathlib import Path
import sys

for guest in ("a", "b"):
    host = json.loads((Path(sys.argv[1]) / f"{guest}-final.json").read_text())["hosts"][0]
    assert not any(item["path"].startswith(sys.argv[2]) for item in host["delete_candidates"]), host
PY
