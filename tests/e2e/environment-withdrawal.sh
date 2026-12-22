#!/usr/bin/env bash
set -euo pipefail
umask 077
[[ $# == 1 && -f $1/current/ssh_config ]] || {
    echo 'Usage: environment-withdrawal.sh /data/dotm/runs/<fresh-dual-run>' >&2
    exit 2
}
run=$1
config=$run/current/ssh_config
out=$(mktemp -d "$run/environment-withdrawal.XXXXXXXX")
printf 'Evidence %s\n' "$out"

remote() { ssh -T -F "$config" "$@"; }
root() { remote "admin-$1" "sudo -n bash -c $(printf '%q' "$2")"; }
repo=$(remote a 'mktemp -d /var/tmp/dotm-env24.XXXXXXXX')
on_a() { remote a "cd '$repo' && $1"; }
apply_a() { on_a 'dotm apply --json'; }
apply_b() { on_a 'dotm apply --host lab --json'; }
plan_b() { on_a 'dotm plan --host lab --json'; }
sql() { root "$1" "sqlite3 -batch /var/lib/dotm/state/state.db $(printf '%q' "$2")"; }
last() { sql "$1" 'SELECT bundle_sha256 FROM last_success'; }
record() {
    local expected=$1 name=$2 rc=0
    shift 2
    { printf '%s' "$name"; printf '\t%q' "$@"; printf '\n'; } >> "$out/commands.tsv"
    "$@" > "$out/$name.out" 2> "$out/$name.err" || rc=$?
    printf '%s\t%s\t%s\n' "$name" "$expected" "$rc" >> "$out/exits.tsv"
    if [[ $expected != "$rc" ]]; then
        cat "$out/$name.out" "$out/$name.err" >&2
        printf '%s expected %s, observed %s\n' "$name" "$expected" "$rc" >&2
        return 1
    fi
}

elf=$(remote a 'sha256sum /usr/bin/dotm')
[[ $elf == "$(remote b 'sha256sum /usr/bin/dotm')" ]]
printf '%s\n' "$elf" > "$out/elf.sha256"
record 0 role-a remote a 'pacman -Q dotm pam systemd; ruby --disable-gems -rerb -e "puts RUBY_VERSION"'
record 0 role-b remote b 'pacman -Q dotm pam systemd && ! command -v ruby && ! command -v git && ! findmnt -rn -t 9p,virtiofs'
record 0 bind-a root a '/usr/bin/dotm config set host lab'
for node in a b; do
    record 0 "fixture-$node" remote "admin-$node" "sudo -n bash -s -- $(printf '%q' "$(cat "$run/current/runner.pub")")" <<'FIXTURE'
set -euo pipefail
key=$1
base=/run/dotm-env24
install -d -m 0755 "$base" /usr/local/libexec /etc/environment.d
if ! id bob >/dev/null 2>&1; then useradd -m -s /usr/bin/bash bob; fi
printf 'DOTM24_MANUAL=preserved\n' > /etc/environment.d/99-dotm-env24-fixture.conf
cp -p /etc/pam.d/sshd "$base/original-sshd"
cp -p /etc/pam.d/login "$base/original-login"
cat > /usr/local/libexec/dotm-env24-probe <<'PY'
#!/usr/bin/python3
import json
import os
from pathlib import Path
import sys

result = {key: value for key, value in os.environ.items() if key.startswith("DOTM24_")}
result["uid"] = os.getuid()
Path(sys.argv[1]).write_text(json.dumps(result, sort_keys=True))
PY
chmod 0755 /usr/local/libexec/dotm-env24-probe
for account in alice bob; do
    home=$(getent passwd "$account" | cut -d: -f6)
    gid=$(id -gn "$account")
    uid=$(id -u "$account")
    install -d -m 0700 -o "$account" -g "$gid" "$home/.ssh"
    printf '%s\n' "$key" | install -m 0600 -o "$account" -g "$gid" /dev/stdin "$home/.ssh/authorized_keys"
    install -d -m 0755 -o "$account" -g "$gid" "$home/.config" "$home/.config/systemd" "$home/.config/systemd/user"
    cat > "$home/.config/systemd/user/dotm24-user.service" <<'UNIT'
[Service]
Type=oneshot
ExecStart=/usr/local/libexec/dotm-env24-probe %h/.dotm24-probe.json
UNIT
    loginctl enable-linger "$account"
    systemctl start "user@$uid.service"
    runuser -u "$account" -- env XDG_RUNTIME_DIR="/run/user/$uid" systemctl --user daemon-reload
done
cat > /etc/systemd/system/dotm24-system.service <<'UNIT'
[Service]
Type=oneshot
ExecStart=/usr/local/libexec/dotm-env24-probe /run/dotm-env24/system.json
UNIT
systemctl daemon-reload
cp /usr/bin/systemctl "$base/systemctl.real"
install -m 0666 /dev/null "$base/reloads"
cat > "$base/systemctl" <<'WRAPPER'
#!/usr/bin/bash
set -euo pipefail
base=/run/dotm-env24
for argument; do
    if [[ $argument == daemon-reload ]]; then
        printf '%s\n' "$EUID" >> "$base/reloads"
        if [[ $EUID == 0 && -e $base/fail-reload ]]; then
            old_values=$(find /etc/dotm/.current/environment/units -type f -print -quit)
            drop_in=/etc/systemd/system/dotm24-system.service.d/60-dotm-environment.conf
            [[ -n $old_values && -s $old_values ]]
            grep -Fq DOTM24_UNIT "$old_values"
            if [[ -e $drop_in ]]; then
                ! grep -q '^EnvironmentFile=' "$drop_in"
            fi
            printf 'reference detached, old UNIT value retained\n' >> "$base/failure-order"
            echo 'environment withdrawal reload checkpoint' >&2
            exit 77
        fi
    fi
done
exec "$base/systemctl.real" "$@"
WRAPPER
chmod 0755 "$base/systemctl"
mount --bind "$base/systemctl" /usr/bin/systemctl
FIXTURE
done
cleanup() {
    for node in a b; do
        root "$node" 'test ! -e /run/dotm-env24/fail-reload || rm /run/dotm-env24/fail-reload; if mountpoint -q /usr/bin/systemctl; then umount /usr/bin/systemctl; fi' || true
    done
}
trap cleanup EXIT

on_a 'mkdir hosts'
manifest() {
    {
        case "$1" in
            full)
                cat <<'RUBY'
login_env 'sshd', 'login'
env 'DOTM24_SCOPE', 'system'
for_user 'alice' do
  env 'DOTM24_SCOPE', 'alice'
end
systemd.env 'dotm24-system.service', { 'DOTM24_UNIT' => 'unit' }
RUBY
                ;;
            lower)
                cat <<'RUBY'
login_env 'sshd'
env 'DOTM24_SCOPE', 'system'
systemd.env 'dotm24-system.service', { 'DOTM24_UNIT' => 'unit' }
RUBY
                ;;
            new-reference)
                printf '%s\n' 'file "/etc/pam.d/dotm24-preview", content: "session substack dotm-env-session\n", mode: 0o644'
                ;;
            new-symlink)
                echo 'symlink "/etc/pam.d/dotm24-preview", to: "dotm-env-session"'
                ;;
            new-deferred)
                cat <<'RUBY'
account 'dotm24preview'
file '/etc/pam.d/dotm24-preview', owner: 'dotm24preview', content: '# unresolved file owner'
RUBY
                ;;
            new-local-override)
                cat <<'RUBY'
file '/usr/lib/pam.d/dotm24-preview', content: "session substack dotm-env-session\n", mode: 0o644
file '/etc/pam.d/dotm24-preview', content: "# independent service\n", mode: 0o644
RUBY
                ;;
            empty) echo '# No remaining environment declarations' ;;
        esac
    } | on_a 'cat > hosts/lab.rb'
}
probe() {
    local node=$1 layer=$2 unit=$3
    local account value expected
    for account in alice bob; do
        expected=$layer
        if [[ $layer == layered ]]; then
            expected=system
            [[ $account != alice ]] || expected=alice
        fi
        value=$(ssh -T -F "$config" -l "$account" "$node" \
            "/usr/bin/python3 -c 'import os; print(os.getenv(\"DOTM24_SCOPE\", \"absent\"))'")
        [[ $value == "$expected" ]] || {
            printf '%s %s expected %s, observed %s\n' "$node" "$account" "$expected" "$value" >&2
            return 1
        }
        root "$node" "uid=\$(id -u '$account'); runuser -u '$account' -- env XDG_RUNTIME_DIR=/run/user/\$uid systemctl --user restart dotm24-user.service"
    done
    root "$node" 'systemctl restart dotm24-system.service'
    remote "admin-$node" "sudo -n python3 - '$layer' '$unit'" <<'PY'
import json
import pwd
import sys
from pathlib import Path

layer, unit = sys.argv[1:]
for account in ("alice", "bob"):
    user = pwd.getpwnam(account)
    actual = json.loads((Path(user.pw_dir) / ".dotm24-probe.json").read_text())
    expected = layer
    if layer == "layered":
        expected = "alice" if account == "alice" else "system"
    assert actual.get("DOTM24_SCOPE") == (None if expected == "absent" else expected), actual
    assert actual["uid"] == user.pw_uid and actual["DOTM24_MANUAL"] == "preserved", actual
    print(account, json.dumps(actual))
actual = json.loads(Path("/run/dotm-env24/system.json").read_text())
assert actual.get("DOTM24_UNIT") == (None if unit == "absent" else unit), actual
assert actual["uid"] == 0 and "DOTM24_SCOPE" not in actual, actual
print("system", json.dumps(actual))
PY
}
identity() { root "$1" "stat -c '%i %s %Y' '$2'; sha256sum '$2'"; }
pam_data=/etc/dotm/.current/environment/pam/system.env
manifest full
record 0 initial-a apply_a
sql b "CREATE TRIGGER env24_data_checkpoint BEFORE INSERT ON apply_run_resources
WHEN NEW.path = '$pam_data' AND NEW.status = 'completed'
BEGIN SELECT RAISE(ABORT, 'environment data checkpoint'); END;"
record 1 data-fault-b apply_b
grep -F 'environment data checkpoint' "$out/data-fault-b.out" "$out/data-fault-b.err"
[[ -z $(last b) ]]
identity b "$pam_data" > "$out/data-after-fault"
root b "! grep -q 'dotm-env-session' /etc/pam.d/sshd"
sql b "DROP TRIGGER env24_data_checkpoint;
CREATE TRIGGER env24_pam_checkpoint BEFORE INSERT ON pam_blocks
WHEN NEW.path = '/etc/pam.d/sshd'
BEGIN SELECT RAISE(ABORT, 'environment PAM entry checkpoint'); END;"
record 1 pam-fault-b apply_b
grep -F 'environment PAM entry checkpoint' "$out/pam-fault-b.out" "$out/pam-fault-b.err"
[[ -z $(last b) ]]
root b "test -s /etc/pam.d/dotm-env-session; ! grep -q 'dotm-env-session' /etc/pam.d/sshd"
identity b "$pam_data" > "$out/data-before-pam"
cmp "$out/data-after-fault" "$out/data-before-pam"
sql b 'DROP TRIGGER env24_pam_checkpoint'
record 0 initial-b apply_b
identity b "$pam_data" > "$out/data-after-retry"
cmp "$out/data-after-fault" "$out/data-after-retry"
[[ $(last a) == "$(last b)" ]]
for node in a b; do
    record 0 "probe-initial-$node" probe "$node" layered unit
    root "$node" 'cmp /run/dotm-env24/original-sshd /etc/pam.d/sshd.bak; cmp /run/dotm-env24/original-login /etc/pam.d/login.bak'
    root "$node" "printf '\n# preserved manual line %s\n' '$node' >> /etc/pam.d/login"
done

manifest lower
root b 'cp -p /etc/pam.d/login /run/dotm-env24/whole-login; sed -i "/^# BEGIN dotm login environment$/a # user edit inside marker" /etc/pam.d/login'
identity b /etc/pam.d/login > "$out/inside-before"
db_before=$(root b 'sha256sum /var/lib/dotm/state/state.db')
record 4 inside-conflict-b apply_b
identity b /etc/pam.d/login > "$out/inside-after"
cmp "$out/inside-before" "$out/inside-after"
[[ $(root b 'sha256sum /var/lib/dotm/state/state.db') == "$db_before" ]]
root b "cp -p /run/dotm-env24/whole-login /etc/pam.d/login; printf '# BEGIN dotm login environment\n# END dotm login environment\n' >> /etc/pam.d/login"
identity b /etc/pam.d/login > "$out/duplicate-before"
db_before=$(root b 'sha256sum /var/lib/dotm/state/state.db')
record 4 duplicate-conflict-b apply_b
identity b /etc/pam.d/login > "$out/duplicate-after"
cmp "$out/duplicate-before" "$out/duplicate-after"
[[ $(root b 'sha256sum /var/lib/dotm/state/state.db') == "$db_before" ]]
root b "cp -p /run/dotm-env24/whole-login /etc/pam.d/login; printf 'session substack dotm-env-session\n' >> /etc/pam.d/login"
manifest empty
pam_snapshot() {
    root b 'sha256sum /etc/pam.d/login /etc/pam.d/sshd /etc/pam.d/dotm-env-session /etc/dotm/.current/environment/pam/system.env /var/lib/dotm/state/state.db'
}
pam_snapshot > "$out/manual-reference-before"
record 4 manual-reference-conflict-b apply_b
grep -F 'outside the managed marker still references' "$out/manual-reference-conflict-b.err"
pam_snapshot > "$out/manual-reference-after"
cmp "$out/manual-reference-before" "$out/manual-reference-after"
root b 'cp -p /run/dotm-env24/whole-login /etc/pam.d/login'
pam_snapshot > "$out/planned-reference-before"
root b 'test ! -e /etc/pam.d/dotm24-preview'
manifest new-reference
record 4 planned-reference-conflict-b plan_b
grep -F 'outside the managed marker still references' "$out/planned-reference-conflict-b.err"
manifest new-symlink
record 3 planned-reference-unknown-b plan_b
grep -F 'cannot verify final PAM stack during environment withdrawal' "$out/planned-reference-unknown-b.err"
manifest new-deferred
record 3 planned-reference-deferred-b plan_b
grep -F 'cannot verify final PAM stack during environment withdrawal' "$out/planned-reference-deferred-b.err"
manifest new-local-override
record 0 planned-local-override-b plan_b
root b 'test ! -e /etc/pam.d/dotm24-preview && test ! -L /etc/pam.d/dotm24-preview && test ! -e /usr/lib/pam.d/dotm24-preview && ! id dotm24preview'
pam_snapshot > "$out/planned-reference-after"
cmp "$out/planned-reference-before" "$out/planned-reference-after"
manifest lower
record 0 lower-a apply_a
record 0 lower-b apply_b
for node in a b; do
    root "$node" "grep -Fx '# preserved manual line $node' /etc/pam.d/login; ! grep -q 'dotm-env-session' /etc/pam.d/login; grep -Fqx 'session substack dotm-env-session' /etc/pam.d/sshd"
    record 0 "probe-lower-$node" probe "$node" system unit
done

manifest empty
last_good=$(last b)
root b 'touch /run/dotm-env24/fail-reload; : > /run/dotm-env24/reloads'
record 1 reload-fault-b apply_b
grep -F 'environment withdrawal reload checkpoint' "$out/reload-fault-b.out" "$out/reload-fault-b.err"
[[ $(last b) == "$last_good" ]]
root b "grep -Fx 'reference detached, old UNIT value retained' /run/dotm-env24/failure-order"
disposition=/etc/systemd/system/dotm24-system.service.d/60-dotm-environment.conf
root b "if test -e '$disposition'; then stat -c '%i %s %Y' '$disposition'; sha256sum '$disposition'; else echo absent; fi" > "$out/drop-in-failed"
sql b "SELECT account, status, path FROM pending_actions WHERE hex(name) = hex(char(0) || 'systemd-daemon-reload')" > "$out/reloads-pending"
[[ -s $out/reloads-pending ]]
root b 'rm /run/dotm-env24/fail-reload; : > /run/dotm-env24/reloads'
record 0 retry-b apply_b
root b "if test -e '$disposition'; then stat -c '%i %s %Y' '$disposition'; sha256sum '$disposition'; else echo absent; fi" > "$out/drop-in-retried"
cmp "$out/drop-in-failed" "$out/drop-in-retried"
[[ $(root b "grep -c '^0$' /run/dotm-env24/reloads") == 1 ]]
[[ $(last b) != "$last_good" ]]
record 0 empty-a apply_a

for node in a b; do
    record 0 "probe-empty-$node" probe "$node" absent absent
    root "$node" "cmp /run/dotm-env24/original-sshd /etc/pam.d/sshd; grep -Fx '# preserved manual line $node' /etc/pam.d/login; ! grep -q dotm-env-session /etc/pam.d/login"
    root "$node" ': > /run/dotm-env24/reloads'
done
record 0 neutral-candidates plan_b
on_a 'cat > neutral-plan.json' < "$out/neutral-candidates.out"
on_a 'cat > confirm.py' <<'PY'
import hashlib
import json
from pathlib import Path
import sys

report = json.loads(Path("neutral-plan.json").read_text())["hosts"][0]
items = {item["path"]: item for item in report["delete_candidates"]}
assert "/etc/pam.d/login" not in items and "/etc/pam.d/sshd" not in items, items
snapshot = "/etc/dotm/.current/environment/exec.json"
assert snapshot in items, items
data = Path(sys.argv[1]).read_bytes()
digest = hashlib.sha256(data).hexdigest()
assert digest == report["bundle_sha256"]
header = {"frame_version": 1, "expect_sha256": digest, "bundle_size": len(data),
          "delete_decisions": [{"path": snapshot, "action": sys.argv[2],
                                "fingerprint": items[snapshot]["fingerprint"]}]}
sys.stdout.buffer.write(json.dumps(header).encode() + b"\n" + data)
PY
record 0 build-empty on_a 'dotm build --host lab'
archive=$(python3 -c 'import json, sys; print(json.load(sys.stdin)["path"])' < "$out/build-empty.out")
confirm_b() { on_a "python3 confirm.py '$archive' '$1' | ssh -T lab /usr/bin/dotm apply --bundle - --json"; }
expect_decision() {
    python3 - "$out/$1.out" "$2" <<'PYTHON'
import json
import sys
from pathlib import Path

host = json.loads(Path(sys.argv[1]).read_text())["hosts"][0]
assert host["withdrawal_results"]["/etc/dotm/.current/environment/exec.json"] == sys.argv[2], host
PYTHON
}
root b 'touch /etc/dotm/.current/environment/exec.json'
record 0 stale-neutral-b confirm_b delete
expect_decision stale-neutral-b skipped_changed
root b 'test -f /etc/dotm/.current/environment/exec.json'
record 0 refreshed-candidates plan_b
on_a 'cat > neutral-plan.json' < "$out/refreshed-candidates.out"
record 0 keep-neutral-b confirm_b keep
expect_decision keep-neutral-b kept
record 0 kept-snapshot-b root b "test -f /etc/dotm/.current/environment/exec.json && /usr/bin/dotm env exec -- /usr/bin/python3 -c 'import os; assert not any(k.startswith(\"DOTM24_\") for k in os.environ if k != \"DOTM24_MANUAL\")'"
record 0 repeat-a apply_a
record 0 repeat-b apply_b
for node in a b; do
    record 0 "no-repeat-reload-$node" root "$node" 'test ! -s /run/dotm-env24/reloads'
done
record 0 role-b-final remote b '! command -v ruby && ! command -v git && ! findmnt -rn -t 9p,virtiofs'
printf 'Verified environment withdrawal and same-disk recovery on Arch A/B.\n'
