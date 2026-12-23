#!/usr/bin/env bash
set -euo pipefail
umask 077
[[ $# == 1 && -f $1/current/ssh_config ]] || {
    echo 'Usage: systemd.sh /data/dotm/runs/<fresh-dual-run>' >&2
    exit 2
}
run=$1
out=$(mktemp -d "$run/systemd.XXXXXXXX")
config=$run/current/ssh_config
remote() { ssh -T -F "$config" "$@"; }
repo=$(remote a 'mktemp -d /var/tmp/dotm-systemd.XXXXXXXX')
on_a() { remote a "cd '$repo' && $1"; }
root() { remote "admin-$1" "sudo -n bash -c $(printf '%q' "$2")"; }
apply_a() { on_a 'dotm apply --json'; }
apply_b() { on_a 'dotm apply --host lab --json'; }
plan_a() { on_a 'dotm plan --json'; }
log=/run/dotm-systemd16/commands
record() {
    local expected=$1 name=$2 code=0
    shift 2
    { printf '%s' "$name"; printf '\t%q' "$@"; printf '\n'; } >> "$out/commands.tsv"
    "$@" > "$out/$name.stdout" 2> "$out/$name.stderr" || code=$?
    printf '%s\t%s\t%s\n' "$name" "$expected" "$code" >> "$out/exits.tsv"
    if [[ $expected != "$code" ]]; then
        cat "$out/$name.stdout" "$out/$name.stderr" >&2
        printf 'Expected %s, got %s for %s. Evidence at %s\n' "$expected" "$code" "$name" "$out" >&2
        return 1
    fi
}
installed_a=$(remote a 'sha256sum /usr/bin/dotm')
[[ $installed_a == "$(remote b 'sha256sum /usr/bin/dotm')" ]]
printf '%s\n' "$installed_a" > "$out/elf.sha256"
printf 'Evidence %s\n' "$out"
record 0 version-a remote a 'pacman -Q dotm systemd; ruby --disable-gems -rerb -e "puts RUBY_VERSION"'
record 0 role-b remote b 'pacman -Q dotm systemd && ! command -v ruby && ! command -v git && ! findmnt -rn -t 9p,virtiofs'
root a '/usr/bin/dotm config set host lab'
for node in a b; do
    record 0 "fixture-$node" remote "admin-$node" 'sudo -n bash -s' <<'BASH'
set -euo pipefail
base=/run/dotm-systemd16
install -d -m 0755 "$base"
cp /usr/bin/systemctl "$base/systemctl.real"
install -m 0666 /dev/null "$base/commands"
cat > "$base/systemctl" <<'COMMAND'
#!/usr/bin/bash
set -euo pipefail
base=/run/dotm-systemd16
for arg; do
    case "$arg" in
        enable|disable|start|stop|daemon-reload)
            printf '%s %s\n' "$EUID" "$arg" >> "$base/commands"
            if [[ $arg == daemon-reload && $EUID != 0 && -e $base/verify-environment ]]; then
                /usr/bin/python3 -c 'import json, os, pathlib; path = pathlib.Path(os.environ["HOME"], ".local/state/dotm/environment.json"); assert json.loads(path.read_text())["vars"]["DOTM_ENV_SYSTEMD_16"] == "combined"'
            fi
            if [[ $arg == daemon-reload && $EUID == 0 && -e $base/fail-reload ]]; then
                echo 'injected manager reload failure' >&2
                exit 77
            fi
            break
            ;;
    esac
done
exec "$base/systemctl.real" "$@"
COMMAND
chmod 0755 "$base/systemctl"
mount --bind "$base/systemctl" /usr/bin/systemctl
BASH
done
cleanup() {
    for node in a b; do root "$node" 'if mountpoint -q /usr/bin/systemctl; then umount /usr/bin/systemctl; fi' || true; done
}
trap cleanup EXIT
on_a 'mkdir -p hosts features'
on_a 'cat > features/timers.rb' <<'RUBY'
systemd.disable 'dotm-alice16.timer', priority: :default
RUBY
on_a 'cat > features/system.rb' <<'RUBY'
systemd.enable 'dotm-main16.timer', scope: :system
RUBY
manifest() {
    local description=$1 unit_declarations=$2 obsolete=$3
    {
        cat <<RUBY
file '/etc/systemd/system/dotm-main16.service', content: <<~UNIT
  [Unit]
  Description=System probe
  [Service]
  Type=simple
  ExecStart=/usr/bin/sleep infinity
  [Install]
  WantedBy=multi-user.target
UNIT
file '/etc/systemd/system/dotm-main16.timer', content: <<~UNIT
  [Unit]
  Description=$description system timer
  [Timer]
  OnActiveSec=1h
  [Install]
  WantedBy=timers.target
UNIT
file '/etc/systemd/system/dotm-main16.service.d/dotm.conf', content: "[Service]\\nEnvironment=PROBE16=$description\\n"
account 'alice', linger: true
for_user 'alice' do
  file '~/.config/systemd/user/dotm-alice16.service', content: "[Service]\\nType=oneshot\\nExecStart=/usr/bin/true\\n"
  file '~/.config/systemd/user/dotm-alice16.timer', content: "[Unit]\\nDescription=$description user timer\\n[Timer]\\nOnActiveSec=1h\\n[Install]\\nWantedBy=timers.target\\n"
  file '~/.config/environment.d/dotm-16.conf', content: "DOTM_TEST_16=$description\\n"
end
RUBY
        if [[ $obsolete == yes ]]; then
            printf %s\\n "symlink '/etc/systemd/system/dotm-obsolete16.timer', to: 'dotm-main16.timer'"
        fi
        if [[ $unit_declarations == yes ]]; then
            cat <<'RUBY'
for_user('alice') { use_feature 'system' }
systemd.enable 'dotm-main16.service'
for_user 'alice' do
  use_feature 'timers'
  systemd.enable 'dotm-alice16.timer', priority: :force
end
RUBY
        fi
    } | on_a 'cat > hosts/lab.rb'
}
verify_log() {
    local node=$1 expected_system=$2 expected_user=$3 file=$4
    root "$node" "cat '$log'" > "$file"
    python3 - "$file" "$expected_system" "$expected_user" <<'PY'
from pathlib import Path
import sys
rows = [line.split() for line in Path(sys.argv[1]).read_text().splitlines()]
assert sum(uid == '0' and op == 'daemon-reload' for uid, op in rows) == int(sys.argv[2]), rows
assert sum(uid != '0' and op == 'daemon-reload' for uid, op in rows) == int(sys.argv[3]), rows
for uid in {uid for uid, _ in rows}:
    ops = [op for actor, op in rows if actor == uid]
    if 'enable' in ops:
        assert ops.index('enable') < ops.index('daemon-reload'), ops
    if 'start' in ops and 'daemon-reload' in ops:
        assert ops.index('daemon-reload') < ops.index('start'), ops
PY
}
reset_log() { root "$1" ": > '$log'"; }
verify_unit() {
    # shellcheck disable=SC2016
    root "$1" 'set -e
systemctl is-enabled dotm-main16.timer
systemctl is-active dotm-main16.timer dotm-main16.service
loginctl show-user -p Linger --value alice
uid=$(id -u alice)
home=$(getent passwd alice | cut -d: -f6)
runuser -u alice -- env HOME="$home" XDG_RUNTIME_DIR=/run/user/$uid systemctl --user is-enabled dotm-alice16.timer
runuser -u alice -- env HOME="$home" XDG_RUNTIME_DIR=/run/user/$uid systemctl --user is-active dotm-alice16.timer'
}
manifest first yes yes
record 0 initial-a apply_a
record 0 initial-b apply_b
for node in a b; do
    record 0 "units-$node" verify_unit "$node"
    verify_log "$node" 1 1 "$out/$node-first.trace"
    root "$node" 'systemctl show -p MainPID --value dotm-main16.service' > "$out/$node.first.pid"
    reset_log "$node"
done
manifest second yes yes
root a 'touch /run/dotm-systemd16/fail-reload'
root a 'sqlite3 /var/lib/dotm/state/state.db "select max(id) from apply_runs where status = '\''succeeded'\''"' > "$out/success-before"
record 1 reload-failed apply_a
record 0 failed-state root a 'sqlite3 /var/lib/dotm/state/state.db "select account, status, path from pending_actions order by account, path"'
root a 'sqlite3 /var/lib/dotm/state/state.db "select max(id) from apply_runs where status = '\''succeeded'\''"' > "$out/success-after"
cmp "$out/success-before" "$out/success-after"
python3 - "$out/reload-failed.stdout" <<'PY'
import json, sys
result = json.load(open(sys.argv[1]))['hosts'][0]
assert 'injected manager reload failure' in str(result['errors']), result
assert any(action['status'] == 'failed' and action['name'] == 'daemon-reload' for action in result['actions']), result
PY
root a 'stat -c %i /etc/systemd/system/dotm-main16.timer' > "$out/written-before.inode"
record 0 retry-plan plan_a
root a 'rm /run/dotm-systemd16/fail-reload'
reset_log a
record 0 reload-retry apply_a
verify_log a 1 1 "$out/a-retry.trace"
root a 'stat -c %i /etc/systemd/system/dotm-main16.timer' > "$out/written-after.inode"
cmp "$out/written-before.inode" "$out/written-after.inode"
record 0 update-b apply_b
verify_log b 1 1 "$out/b-update.trace"
for node in a b; do
    root "$node" 'systemctl show -p MainPID --value dotm-main16.service' > "$out/$node.second.pid"
    cmp "$out/$node.first.pid" "$out/$node.second.pid"
    reset_log "$node"
done
manifest second no no
record 0 withdrawal-plan plan_a
on_a 'dotm build --json > withdrawal.bundle.json'
python3 - "$out/withdrawal-plan.stdout" > "$out/confirm.json" <<'PY'
import json, sys
host = json.load(open(sys.argv[1]))['hosts'][0]
candidate = next(c for c in host['delete_candidates'] if c['path'].endswith('/dotm-obsolete16.timer'))
print(json.dumps([{'path': candidate['path'], 'fingerprint': candidate['fingerprint'], 'action': 'delete'}]))
PY
on_a 'cat > confirm.json' < "$out/confirm.json"
on_a 'python -' <<'PY'
import json
from pathlib import Path
bundle = json.loads(Path('withdrawal.bundle.json').read_text())['hosts'][0]
bytes_ = Path(bundle['path']).read_bytes()
header = {'frame_version': 1, 'expect_sha256': bundle['sha256'], 'bundle_size': len(bytes_), 'delete_decisions': json.loads(Path('confirm.json').read_text())}
Path('withdrawal.raw').write_bytes(json.dumps(header).encode() + b'\n' + bytes_)
PY
record 0 withdraw-a root a "/usr/bin/dotm __target --mode apply --json < '$repo/withdrawal.raw'"
verify_log a 1 0 "$out/a-withdraw.trace"
# shellcheck disable=SC2016
record 0 removed-a root a 'test ! -L /etc/systemd/system/dotm-obsolete16.timer && test "$(sqlite3 /var/lib/dotm/state/state.db "select count(*) from deletion_events where path like '\''%dotm-obsolete16.timer'\''")" = 1'
record 0 keeps-running-a verify_unit a
record 0 unchanged-b apply_b
verify_log b 0 0 "$out/b-unchanged.trace"
record 0 keeps-running-b verify_unit b
reset_log a
on_a 'sed -i s/DOTM_TEST_16=second/DOTM_TEST_16=environment-only/ hosts/lab.rb'
record 0 environment-only apply_a
verify_log a 0 1 "$out/a-env-only.trace"
on_a 'cat >> hosts/lab.rb' <<'RUBY'
account 'dotm_offline16'
for_user 'dotm_offline16' do
  file '~/.config/systemd/user/dotm-offline16.service', content: "[Service]\nType=oneshot\nExecStart=/usr/bin/true\n"
  file '~/.config/systemd/user/dotm-offline16.timer', content: "[Timer]\nOnActiveSec=1h\n[Install]\nWantedBy=timers.target\n"
  systemd.enable 'dotm-offline16.timer'
end
RUBY
record 0 offline-plan plan_a
record 0 offline-enable apply_a
python3 - "$out/offline-plan.stdout" "$out/offline-enable.stdout" <<'PYTEST'
import json, sys
for path in sys.argv[1:]:
    host = json.load(open(path))['hosts'][0]
    assert any(
        u['account'] == 'dotm_offline16'
        and u['name'] == 'dotm-offline16.timer'
        and u.get('running_status') == 'skipped_offline'
        for u in host.get('systemd_units', [])
    ) or any(
        d['account'] == 'dotm_offline16' and d['path'] == 'dotm-offline16.timer'
        for d in host.get('deferred_resources', [])
    ), host
applied = json.load(open(sys.argv[2]))['hosts'][0]
assert any(a['account'] == 'dotm_offline16' and a['name'] == 'daemon-reload' and a['status'] == 'skipped_offline' for a in applied['actions']), applied
assert any(
    u['account'] == 'dotm_offline16'
    and u['name'] == 'dotm-offline16.timer'
    and u.get('running_status') == 'skipped_offline'
    for u in applied['systemd_units']
), applied
PYTEST
# shellcheck disable=SC2016
record 0 offline-observed root a 'set -e
home=$(getent passwd dotm_offline16 | cut -d: -f6)
! loginctl show-user dotm_offline16
runuser -u dotm_offline16 -- env HOME="$home" systemctl --user --root=/ is-enabled dotm-offline16.timer'
on_a 'printf "%s\n" "account '\''dotm_offline16'\'', linger: true" >> hosts/lab.rb'
record 0 online-retry apply_a
# shellcheck disable=SC2016
record 0 online-observed root a 'set -e
uid=$(id -u dotm_offline16)
home=$(getent passwd dotm_offline16 | cut -d: -f6)
runuser -u dotm_offline16 -- env HOME="$home" XDG_RUNTIME_DIR=/run/user/$uid systemctl --user is-active dotm-offline16.timer'
on_a 'cat >> hosts/lab.rb' <<'RUBY'
systemd.disable 'dotm-main16.timer'
for_user('alice') { systemd.disable 'dotm-alice16.timer', scope: :user }
RUBY
record 0 explicitly-disabled apply_a
# shellcheck disable=SC2016
record 0 disabled-and-stopped root a 'set -e
if systemctl is-enabled dotm-main16.timer; then exit 1; fi
if systemctl is-active dotm-main16.timer; then exit 1; fi
uid=$(id -u alice)
home=$(getent passwd alice | cut -d: -f6)
if runuser -u alice -- env HOME="$home" XDG_RUNTIME_DIR=/run/user/$uid systemctl --user is-enabled dotm-alice16.timer; then exit 1; fi
! runuser -u alice -- env HOME="$home" XDG_RUNTIME_DIR=/run/user/$uid systemctl --user is-active dotm-alice16.timer'
record 0 explicitly-disabled-b apply_b
on_a 'cat >> hosts/lab.rb' <<'RUBY'
for_user 'alice' do
  env 'DOTM_ENV_SYSTEMD_16', 'combined'
  file '~/.config/environment.d/dotm-16-combined.conf', content: "DOTM_MANAGER_16=combined\n"
  action 'dotm-combined16', watch: ['~/.config/environment.d/dotm-16-combined.conf'], command: [
    '/usr/bin/python3', '-c',
    %q{import json, os, pathlib; log = pathlib.Path('/run/dotm-systemd16/commands').read_text(); pathlib.Path('dotm-combined16.json').write_text(json.dumps([os.getuid(), os.getenv('DOTM_ENV_SYSTEMD_16'), log]))}
  ]
end
RUBY
for node in a b; do
    reset_log "$node"
    root "$node" 'touch /run/dotm-systemd16/verify-environment'
    record 0 "combined-$node" "apply_$node"
    verify_log "$node" 0 1 "$out/$node-combined.trace"
    # shellcheck disable=SC2016
    record 0 "combined-action-$node" root "$node" 'set -e
home=$(getent passwd alice | cut -d: -f6)
uid=$(id -u alice)
python3 - "$home" "$uid" <<"PYTHON"
import json, pathlib, sys
uid, value, log = json.loads(pathlib.Path(sys.argv[1], "dotm-combined16.json").read_text())
assert uid == int(sys.argv[2]) and value == "combined" and f"{uid} daemon-reload" in log.splitlines()
print(uid, value, log.strip())
PYTHON
'
    root "$node" 'rm /run/dotm-systemd16/verify-environment'
done
record 0 role-after-b remote b '! command -v ruby && ! command -v git && ! findmnt -rn -t 9p,virtiofs'
printf 'Both direct QEMU/KVM guests remain running.\n'
