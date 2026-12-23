#!/usr/bin/env bash
set -euo pipefail

[[ $EUID == 0 && $# == 0 ]] || {
    echo 'Run as root on a fresh Arch VM-A with the dotm package installed' >&2
    exit 2
}

base=$(mktemp -d /var/tmp/dotm-arch-socket.XXXXXXXX)
chmod 0755 "$base"
printf 'Evidence: %s\n' "$base"
db=/var/lib/dotm/state/state.db
lock=/run/dotm/apply.lock
sudo_log=/var/log/dotm-arch-socket.log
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
Defaults:dotm_member,dotm_outside logfile="/var/log/dotm-arch-socket.log", timestamp_timeout=0
dotm_member,dotm_outside ALL=(root) NOPASSWD: /usr/bin/dotm
SUDOERS
visudo -cf "$base/sudoers"
install -m 0440 "$base/sudoers" /etc/sudoers.d/dotm-arch-socket
umask 077
cleanup() {
    if mountpoint -q "$base/full"; then umount "$base/full"; fi
    systemctl start dotm.socket
    rm -f /etc/sudoers.d/dotm-arch-socket
}
trap cleanup EXIT
systemctl is-active dotm.socket
[[ $(stat -c '%U:%G %a' /run/dotm/dotm.sock) == 'root:dotm 660' ]]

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
systemctl stop dotm.socket
invoke 0 outside-plan at_workspace "$outside" /usr/bin/dotm plan --json
[[ $(json_value status < "$base/outside-plan.json") == complete ]]
[[ $(sql 'SELECT count(*) FROM host_binding') == 0 && $(attempts) == "$before" ]]
grep -q "initiating uid=$(id -u "$outside")" "$base/outside-plan.err"
invoke 0 member-apply at_workspace "$member" /usr/bin/dotm apply --json
[[ $(json_value status < "$base/member-apply.json") == succeeded ]]
[[ $(stat -c '%U %a' /home/dotm_member/.dotm-issue7-member) == 'dotm_member 600' ]]
[[ $(sql 'SELECT host FROM host_binding') == "$host" && $(attempts) == "$before" ]]
grep -q "initiating uid=$(id -u "$member")" "$base/member-apply.err"

invoke 3 outside-apply at_workspace "$outside" /usr/bin/dotm apply --json
[[ $(json_value status < "$base/outside-apply.json") == incomplete ]]
grep -F 'dotm.socket' "$base/outside-apply.err" "$base/outside-apply.json"
[[ ! -e /home/dotm_outside/.dotm-issue7-outside && $(attempts) == "$before" ]]
printf 'Unprivileged preview and an authorized group member apply ran without the socket.
'

manifest "$member" <<'RUBY'
puts "initiating uid=#{Process.uid}"
file "/etc/dotm-issue7-admin", content: "evaluated as uid=#{Process.uid}", mode: 0o600
RUBY
install -o root -g root -m 0600 /dev/null /etc/dotm-issue7-admin
printf 'administrator data
' > /etc/dotm-issue7-admin
invoke 3 no-socket-plan at_workspace "$member" /usr/bin/dotm plan --json
invoke 3 no-socket-apply at_workspace "$member" /usr/bin/dotm apply --json
[[ $(json_value status < "$base/no-socket-plan.json") == incomplete ]]
[[ $(json_value status < "$base/no-socket-apply.json") == incomplete ]]
grep -F 'dotm.socket' "$base/no-socket-plan.err" "$base/no-socket-plan.json"
grep -F 'dotm.socket' "$base/no-socket-apply.err" "$base/no-socket-apply.json"
[[ $(cat /etc/dotm-issue7-admin) == 'administrator data' && $(attempts) == "$before" ]]

systemctl start dotm.socket
invoke 0 privileged-plan at_workspace "$member" /usr/bin/dotm plan --json
[[ $(json_value status < "$base/privileged-plan.json") == complete ]]
[[ $(cat /etc/dotm-issue7-admin) == 'administrator data' ]]
invoke 0 privileged-apply at_workspace "$member" /usr/bin/dotm apply --json
[[ $(cat /etc/dotm-issue7-admin) == "evaluated as uid=$(id -u "$member")" ]]
[[ $(stat -c '%U %a' /etc/dotm-issue7-admin) == 'root 600' ]]
[[ $(attempts) == "$before" ]]
printf 'The socket handled privileged preview and apply while Ruby ran as the caller.
'

# With an unreadable DB and no configured host, the service supplies the
# stored binding before receiving the package evaluated by the caller.
manifest "$member" <<'RUBY'
puts "initiating uid=#{Process.uid}"
default_user "dotm_member", nopasswd: false
file "~/.dotm-issue7-restricted-state", content: "used stored binding"
RUBY
/usr/bin/dotm config unset host
chmod 0600 "$db"
invoke 0 unreadable-state at_workspace "$member" /usr/bin/dotm apply --json
grep -q "initiating uid=$(id -u "$member")" "$base/unreadable-state.err"
[[ $(cat /home/dotm_member/.dotm-issue7-restricted-state) == 'used stored binding' ]]
[[ $(stat -c '%U:%G %a' "$db") == 'root:dotm 664' ]]
[[ $(attempts) == "$before" ]]

# Run the remaining mount-namespace and direct write failures without the daemon.
systemctl stop dotm.socket
before=$(attempts)
printf 'host = "wrong-host"\n' > /etc/dotm/.current/config.toml
invoke 4 binding-conflict at_workspace "$outside" /usr/bin/dotm apply --json
[[ $(attempts) == "$before" ]]
printf 'host = "%s"\n' "$host" > /etc/dotm/.current/config.toml
manifest "$outside" <<'RUBY'
file "/etc/dotm-issue7-conflict", content: force("first")
file "/etc/dotm-issue7-conflict", content: force("second")
RUBY
invoke 4 declarations-conflict at_workspace "$outside" /usr/bin/dotm apply --json
[[ $(attempts) == "$before" && ! -e /etc/dotm-issue7-conflict ]]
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
file "/etc/dotm-issue7-readonly", content: "state mount blocks application"
RUBY
    # shellcheck disable=SC2016
    invoke 3 "read-only-$user" unshare --mount --propagation private -- bash -euc '
        mount --bind /var/lib/dotm /var/lib/dotm
        mount -o remount,bind,ro /var/lib/dotm
        cd "$1"
        exec runuser -u "$2" -- /usr/bin/dotm apply --json
    ' dotm-test "$base/$user" "$user"
    grep -q 'read-only mount' "$base/read-only-$user.err"
    [[ $(attempts) == "$before" && ! -e /etc/dotm-issue7-readonly ]]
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
printf '%s\n' 'Binding and declaration conflicts, corrupt or read-only state and ENOSPC preserved direct execution semantics.'
umount "$base/full"
systemctl start dotm.socket

manifest "$member" <<'RUBY'
default_user "alice", nopasswd: false
file "~/.dotm-issue7-target", content: "from the verified frame", mode: 0o600
RUBY
at_workspace "$member" /usr/bin/dotm build --json --host "$host" > "$base/target-build.json"
python3 - "$base" <<'PY'
import json
from pathlib import Path
import sys

base = Path(sys.argv[1])
built = json.loads((base / "target-build.json").read_text())["hosts"][0]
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
