#!/usr/bin/env bash
set -euo pipefail

[[ $EUID == 0 && $# == 0 ]] || {
    echo 'Run as root on a fresh Arch VM-A with the dotm package installed' >&2
    exit 2
}

base=$(mktemp -d /var/tmp/dotm-arch-sudo.XXXXXXXX)
chmod 0755 "$base"
printf 'Evidence: %s\n' "$base"
db=/var/lib/dotm/state/state.db
lock=/run/dotm/apply.lock
sudo_log=/var/log/dotm-arch-sudo.log
member=dotm_member
outside=dotm_outside
host=issue7
sql() { sqlite3 -readonly -batch "$db" "$1"; }
json_value() {
    python3 -c 'import json, sys; print(json.load(sys.stdin)["hosts"][0][sys.argv[1]])' "$1"
}
attempts() {
    if [[ -e $sudo_log ]]; then
        awk '/COMMAND=\/usr\/bin\/dotm/ { count++ } END { print count+0 }' "$sudo_log"
    else
        echo 0
    fi
}
at_workspace() {
    local user=$1
    shift
    # shellcheck disable=SC2016
    runuser -u "$user" -- bash -c 'cd "$1" && shift && umask 077 && exec "$@"' \
        dotm-test "$base/$user" "$@"
}
manifest() {
    local user=$1
    cat > "$base/$user/hosts/$host.rb"
}
invoke() {
    local expected=$1 name=$2 code=0
    shift 2
    "$@" > "$base/$name.json" 2> "$base/$name.err" || code=$?
    if [[ $code != "$expected" ]]; then
        cat "$base/$name.json" "$base/$name.err" >&2
        printf 'Expected %s, got %s for %s\n' "$expected" "$code" "$name" >&2
        return 1
    fi
}

[[ $(stat -c '%U:%G %a' /usr/bin/dotm) == 'root:root 755' ]]
[[ $(stat -c '%U:%G %a' /var/lib/dotm) == 'root:root 755' ]]
[[ $(stat -c '%U:%G %a' /var/lib/dotm/state) == 'root:dotm 2775' ]]
[[ $(stat -c '%U:%G %a' /run/dotm) == 'root:dotm 2775' ]]
[[ $(stat -c '%U:%G %a' "$db") == 'root:dotm 664' ]]
[[ $(stat -c '%U:%G %a' "$lock") == 'root:dotm 660' ]]
[[ $(sql 'PRAGMA journal_mode') == delete ]]
[[ $(sql 'SELECT count(*) FROM host_binding') == 0 ]]
[[ $(sql 'SELECT count(*) FROM apply_runs') == 0 ]]
pacman -Q dotm
stat -c '%n %U:%G %a' /usr/bin/dotm /var/lib/dotm /var/lib/dotm/state "$db" /run/dotm "$lock"

/usr/bin/dotm config set host "$host"
for user in "$member" "$outside"; do
    install -d -o "$user" -g "$(id -gn "$user")" -m 0755 "$base/$user/hosts"
done

cat > "$base/sudoers" <<'SUDOERS'
Defaults:dotm_member,dotm_outside logfile="/var/log/dotm-arch-sudo.log", timestamp_timeout=0
dotm_member ALL=(root) PASSWD: /usr/bin/dotm
dotm_outside ALL=(root) NOPASSWD: /usr/bin/dotm
SUDOERS
visudo -cf "$base/sudoers"
install -m 0440 "$base/sudoers" /etc/sudoers.d/dotm-arch-sudo
umask 077
openssl rand -hex 16 > "$base/password"
printf '%s:%s\n' "$member" "$(cat "$base/password")" | chpasswd
trap 'passwd -l "$member" >/dev/null; rm -f "$base/password"' EXIT

manifest "$member" <<'RUBY'
puts "initiating uid=#{Process.uid}"
default_user "dotm_member", nopasswd: false
file "~/.dotm-issue7-member", content: "owned by member", mode: 0o600
RUBY
manifest "$outside" <<'RUBY'
puts "initiating uid=#{Process.uid}"
default_user "dotm_outside", nopasswd: false
file "~/.dotm-issue7-outside", content: "outside account", mode: 0o600
RUBY
chmod 0644 "$base/"*/hosts/"$host.rb"
before=$(attempts)
at_workspace "$outside" /usr/bin/dotm plan --json > "$base/outside-plan.json" 2> "$base/outside-plan.err"
[[ $(json_value status < "$base/outside-plan.json") == complete ]]
[[ $(sql 'SELECT count(*) FROM host_binding') == 0 && $(attempts) == "$before" ]]
grep -q "initiating uid=$(id -u "$outside")" "$base/outside-plan.err"
at_workspace "$member" /usr/bin/dotm apply --json > "$base/member-apply.json" 2> "$base/member-apply.err"
[[ $(json_value status < "$base/member-apply.json") == succeeded ]]
[[ $(stat -c '%U %a' /home/dotm_member/.dotm-issue7-member) == 'dotm_member 600' ]]
[[ $(sql 'SELECT host FROM host_binding') == "$host" && $(attempts) == "$before" ]]
grep -q "initiating uid=$(id -u "$member")" "$base/member-apply.err"
printf 'Ordinary plan and first group application used no sudo. Member digest %s\n' \
    "$(json_value bundle_sha256 < "$base/member-apply.json")"

at_workspace "$outside" /usr/bin/dotm apply --json > "$base/outside-apply.json" 2> "$base/outside-apply.err"
[[ $(json_value status < "$base/outside-apply.json") == succeeded ]]
[[ $(stat -c '%U %a' /home/dotm_outside/.dotm-issue7-outside) == 'dotm_outside 600' ]]
[[ $(attempts) == $((before + 1)) ]]
grep -q '本机应用需要 sudo.*apply.lock' "$base/outside-apply.err"
printf 'Noninteractive outside application used one sudo. Digest %s\n' \
    "$(json_value bundle_sha256 < "$base/outside-apply.json")"

manifest "$member" <<'RUBY'
puts "initiating uid=#{Process.uid}"
file "/etc/dotm/issue7-admin", content: "administrator uid=#{Process.uid}", mode: 0o600
RUBY
before=$(attempts)
invoke 1 no-terminal at_workspace "$member" /usr/bin/dotm apply --json
grep -q 'a password is required' "$base/no-terminal.err"
[[ ! -e /etc/dotm/issue7-admin && $(attempts) == $((before + 1)) ]]

# Use a controlling terminal for authentication and withdrawal decisions while
# the privileged child's stdin is reserved for the bundle.
interactive_apply() {
    python3 - "$base" "$member" "$1" <<'PY'
import errno
import fcntl
import hashlib
import json
import os
from pathlib import Path
import pty
import select
import signal
import sys
import time

base, user, mode = sys.argv[1:]
pid, tty = pty.fork()
if pid == 0:
    os.chdir(f"{base}/{user}")
    os.environ["LC_ALL"] = "C"
    command = ["/usr/bin/dotm", "apply", "--json"]
    if mode == "retire":
        os.execv(command[0], command)
    os.execvp("runuser", ["runuser", "-u", user, "--", *command])

output = b""
answered = False
withdrawal_prompt = b"[K]eep (default), [d]elete, [s]kip for now? "
kept = 0
deadline = time.monotonic() + 30
try:
    while True:
        if time.monotonic() > deadline:
            raise TimeoutError(f"sudo terminal did not complete: {output!r}")
        if not select.select([tty], [], [], 0.25)[0]:
            continue
        try:
            data = os.read(tty, 4096)
        except OSError as error:
            if error.errno != errno.EIO:
                raise
            break
        if not data:
            break
        output += data
        if mode != "retire" and not answered and b"password for" in output:
            answered = True
            with open("/run/dotm/apply.lock", "rb") as lock:
                fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
            if mode == "cancel":
                os.write(tty, b"\x03")
            else:
                cache = Path(f"/home/{user}/.cache/dotm/bundles")
                package = max(cache.glob("*.tar.zst"), key=lambda path: path.stat().st_mtime_ns)
                original = hashlib.sha256(package.read_bytes()).hexdigest()
                assert package.name == f"{original}.tar.zst"
                Path(base, "digest-at-prompt").write_text(original)
                package.write_bytes(b"replacement while sudo was waiting")
                os.write(tty, Path(base, "password").read_bytes())
        while kept < output.count(withdrawal_prompt):
            assert mode != "cancel" and (answered or mode == "retire"), output
            os.write(tty, b"k\n")
            kept += 1
except BaseException:
    os.killpg(pid, signal.SIGKILL)
    os.waitpid(pid, 0)
    raise
finally:
    os.close(tty)

_, status = os.waitpid(pid, 0)
Path(base, f"{mode}.terminal.log").write_bytes(output)
assert answered == (mode != "retire"), output
if mode == "cancel":
    assert status != 0 and kept == 0, output
else:
    assert status == 0, output
    result = next(json.loads(line) for line in output.splitlines() if line.startswith(b'{"schema_version"'))
    host = result["hosts"][0]
    assert host["status"] == "succeeded" and kept == 2, result
    if mode == "approve":
        assert host["bundle_sha256"] == original, result
        paths = [f"/home/{user}/.dotm-issue7-member", "/home/dotm_outside/.dotm-issue7-outside"]
    else:
        paths = ["/etc/dotm/issue7-admin", "/home/dotm_outside/.dotm-issue7-restricted-state"]
    assert host.get("withdrawal_results") == dict.fromkeys(paths, "kept"), result
    assert all(Path(path).is_file() for path in paths), result
PY
}

before_runs=$(sql 'SELECT count(*) FROM apply_runs')
interactive_apply cancel
[[ ! -e /etc/dotm/issue7-admin && $(sql 'SELECT count(*) FROM apply_runs') == "$before_runs" ]]
before=$(attempts)
interactive_apply approve
[[ $(attempts) == $((before + 1)) && $(cat /etc/dotm/issue7-admin) == "administrator uid=$(id -u "$member")" ]]
[[ $(sql 'SELECT bundle_sha256 FROM last_success') == "$(cat "$base/digest-at-prompt")" ]]
printf 'The host lock was available during authentication. Approval used the frozen digest and cancellation made no writes. Digest %s\n' \
    "$(cat "$base/digest-at-prompt")"

manifest "$outside" <<'RUBY'
puts "initiating uid=#{Process.uid}"
file "/etc/dotm/issue7-admin", content: "administrator data", mode: 0o600
RUBY
before=$(attempts)
invoke 3 unprivileged-plan at_workspace "$outside" /usr/bin/dotm plan --json
[[ $(attempts) == "$before" ]]
printf '\n# Build again for the privileged preview.\n' >> "$base/$outside/hosts/$host.rb"
invoke 0 privileged-plan at_workspace "$outside" /usr/bin/dotm plan --sudo --json
[[ $(attempts) == $((before + 1)) ]]
grep -q "initiating uid=$(id -u "$outside")" "$base/privileged-plan.err"

# With an unreadable state DB and no preset, the same sudo process must return
# the stored host, then receive the package built by the original user.
manifest "$outside" <<'RUBY'
puts "initiating uid=#{Process.uid}"
default_user "dotm_outside", nopasswd: false
file "~/.dotm-issue7-restricted-state", content: "used stored binding"
RUBY
/usr/bin/dotm config unset host
chmod 0600 "$db"
before=$(attempts)
invoke 0 unreadable-state at_workspace "$outside" /usr/bin/dotm apply --json
[[ $(attempts) == $((before + 1)) ]]
grep -q '需要 sudo 读取本机主机绑定' "$base/unreadable-state.err"
grep -q "initiating uid=$(id -u "$outside")" "$base/unreadable-state.err"
[[ $(cat /home/dotm_outside/.dotm-issue7-restricted-state) == 'used stored binding' ]]
[[ $(stat -c '%U:%G %a' "$db") == 'root:dotm 664' ]]
printf '%s\n' 'An explicit sudo enabled read-only plan. A restricted DB used one sudo and the stored host.'

# Close the previous scenarios' declarations through dotm so the remaining
# non-root failures exercise their own preflight and write paths.
manifest "$member" < /dev/null
interactive_apply retire
[[ $(sql 'SELECT count(*) FROM managed_resources') == 0 ]]

before=$(attempts)
printf 'host = "wrong-host"\n' > /etc/dotm/config.toml
invoke 4 binding-conflict at_workspace "$outside" /usr/bin/dotm apply --json
[[ $(attempts) == "$before" ]]
printf 'host = "%s"\n' "$host" > /etc/dotm/config.toml
manifest "$outside" <<'RUBY'
file "/etc/dotm/issue7-conflict", content: force("first")
file "/etc/dotm/issue7-conflict", content: force("second")
RUBY
invoke 4 declarations-conflict at_workspace "$outside" /usr/bin/dotm apply --json
[[ $(attempts) == "$before" && ! -e /etc/dotm/issue7-conflict ]]
printf 'damaged database\n' > "$base/corrupt.db"
chmod 0664 "$base/corrupt.db"
# shellcheck disable=SC2016
unshare --mount --propagation private -- bash -c '
    mount --bind "$1" /var/lib/dotm/state/state.db
    cd "$2"
    exec runuser -u dotm_outside -- /usr/bin/dotm apply --json
' dotm-test "$base/corrupt.db" "$base/$outside" > "$base/corrupt.json" 2> "$base/corrupt.err" && exit 1
grep -q 'file is not a database' "$base/corrupt.err"
[[ $(attempts) == "$before" ]]

for user in "$member" "$outside"; do
    manifest "$user" <<'RUBY'
file "/etc/dotm/issue7-readonly", content: "state mount blocks application"
RUBY
    # shellcheck disable=SC2016
    invoke 3 "read-only-$user" unshare --mount --propagation private -- bash -euc '
        mount --bind /var/lib/dotm /var/lib/dotm
        mount -o remount,bind,ro /var/lib/dotm
        cd "$1"
        exec runuser -u "$2" -- /usr/bin/dotm apply --json
    ' dotm-test "$base/$user" "$user"
    grep -q 'read-only mount' "$base/read-only-$user.err"
    [[ $(attempts) == "$before" && ! -e /etc/dotm/issue7-readonly ]]
done

mkdir "$base/read-only-resource"
manifest "$member" <<RUBY
file "$base/read-only-resource/config", content: "must not prompt"
RUBY
# shellcheck disable=SC2016
invoke 3 read-only-resource unshare --mount --propagation private -- bash -euc '
    mount -t tmpfs -o size=64k,mode=0755,ro tmpfs "$1"
    cd "$2"
    exec runuser -u "$3" -- /usr/bin/dotm apply --json
' dotm-test "$base/read-only-resource" "$base/$member" "$member"
grep -q 'target filesystem is read-only' "$base/read-only-resource.err"
[[ $(attempts) == "$before" && ! -e $base/read-only-resource/config ]]

# The first resource writes, then the second hits real ENOSPC. The non-root
# group caller can write both locations and its failed application must not retry.
mkdir "$base/full"
mount -t tmpfs -o "size=64k,uid=$(id -u "$member"),gid=$(id -g "$member"),mode=0700" tmpfs "$base/full"
trap 'umount "$base/full"; passwd -l "$member" >/dev/null; rm -f "$base/password"' EXIT
manifest "$member" <<RUBY
default_user "dotm_member", nopasswd: false
file "~/.dotm-issue7-a-first", content: "completed"
file "$base/full/b-second", content: ("z" * 131072)
RUBY
# The resolved list is sorted by path. /home precedes /var/tmp.
old=$(sql 'SELECT bundle_sha256 FROM last_success')
invoke 1 in-flight at_workspace "$member" /usr/bin/dotm apply --json
grep -q 'No space left on device' "$base/in-flight.err"
[[ $(attempts) == "$before" && $(sql 'SELECT bundle_sha256 FROM last_success') == "$old" ]]
[[ $(cat /home/dotm_member/.dotm-issue7-a-first) == completed && ! -e $base/full/b-second ]]
[[ $(sql 'SELECT status FROM apply_runs ORDER BY id DESC LIMIT 1') == failed ]]
printf '%s\n' 'Binding/declaration conflicts, corrupt or read-only state and ENOSPC did not invoke sudo.'

manifest "$member" <<'RUBY'
default_user "alice", nopasswd: false
file "~/.dotm-issue7-target", content: "from the verified frame", mode: 0o600
RUBY
at_workspace "$member" /usr/bin/dotm build --host "$host" > "$base/target-build.json"
python3 - "$base" <<'PY'
import json
from pathlib import Path
import sys

base = Path(sys.argv[1])
built = json.loads((base / "target-build.json").read_text())
payload = Path(built["path"]).read_bytes()
header = dict(frame_version=1, expect_sha256=built["sha256"], bundle_size=len(payload), delete_decisions=[])
for name, expected, data in [
    ("valid", built["sha256"], payload),
    ("truncated", built["sha256"], payload[:-1]),
    ("wrong-digest", "0" * 64, payload),
]:
    head = json.dumps(dict(header, expect_sha256=expected)).encode()
    (base / f"{name}.frame").write_bytes(head + b"\n" + data)
PY
chmod 0644 "$base/"*.frame
stat -c '%n %U:%G %a' "$db" "$lock"
printf 'TARGET_FRAMES=%s\n' "$base"
