#!/usr/bin/env bash
set -euo pipefail
umask 077
[[ $# == 2 && -f $1/current/ssh_config && -f $2 ]] || {
    echo 'Usage: systemd-unit-dsl.sh /data/dotm/runs/<fresh-dual-run> <legacy-arch-package>' >&2
    exit 2
}
config=$1/current/ssh_config
out=$(mktemp -d "$1/systemd-unit-dsl.XXXXXXXX")
printf 'Evidence %s\n' "$out"
remote() { ssh -T -F "$config" "$@"; }
root() { remote "admin-$1" "sudo -n bash -c $(printf '%q' "$2")"; }
record() {
    local expected=$1 name=$2 code=0
    shift 2
    "$@" > "$out/$name.stdout" 2> "$out/$name.stderr" || code=$?
    printf '%s\t%s\t%s\n' "$name" "$expected" "$code" >> "$out/exits.tsv"
    if [[ $expected != "$code" ]]; then
        cat "$out/$name.stdout" "$out/$name.stderr" >&2
        printf 'Expected %s, got %s for %s. Evidence at %s\n' "$expected" "$code" "$name" "$out" >&2
        return 1
    fi
}
repo=$(remote a 'mktemp -d /var/tmp/dotm-systemd-unit-dsl.XXXXXXXX')
on_a() { remote a "cd '$repo' && $1"; }
record 0 role-a remote a 'pacman -Q dotm systemd; ruby --disable-gems -rerb -e "puts RUBY_VERSION"; sha256sum /usr/bin/dotm'
record 0 role-b remote b 'pacman -Q dotm systemd && ! command -v ruby && ! command -v git && ! findmnt -rn -t 9p,virtiofs && sha256sum /usr/bin/dotm'
[[ $(tail -1 "$out/role-a.stdout") == "$(tail -1 "$out/role-b.stdout")" ]]
record 0 bind-a root a 'dotm config set host lab'

for node in a b; do
    record 0 "fixture-$node" remote "admin-$node" 'sudo -n bash -s' <<'GUEST'
set -euo pipefail
uid=$(id -u alice)
home=$(getent passwd alice | cut -d: -f6)
install -d "/etc/systemd/system/user@$uid.service.d" /usr/local/libexec /run/dotm-dsl69
install -d -o alice -g "$(id -gn alice)" "$home/dsl69 config"
printf '[Service]\nEnvironment="XDG_CONFIG_HOME=%s/dsl69 config"\n' "$home" \
    > "/etc/systemd/system/user@$uid.service.d/50-dsl69.conf"
cat > /usr/local/libexec/dotm-dsl69-probe <<'PY'
#!/usr/bin/python
import os, sys
from pathlib import Path
Path(sys.argv[1]).write_text(os.environ.get("DOTM69_ENV", ""))
PY
chmod 755 /usr/local/libexec/dotm-dsl69-probe
loginctl enable-linger alice
systemctl daemon-reload
systemctl restart "user@$uid.service"
GUEST
done

on_a 'mkdir -p hosts features'
on_a 'cat > frame.py' <<'PY'
import json
import sys
from pathlib import Path

bundle = json.load(sys.stdin)
payload = Path(bundle["path"]).read_bytes()
header = {"frame_version": 1, "expect_sha256": bundle["sha256"], "bundle_size": len(payload), "delete_decisions": []}
if len(sys.argv) == 2:
    header["delete_decisions"] = json.loads(Path(sys.argv[1]).read_text())
sys.stdout.buffer.write(json.dumps(header).encode() + b"\n" + payload)
PY

# 1. Verify legacy #66 package rejects both systemd_unit_file and systemd_unit_types before any writes.
record 0 legacy-install remote admin-b 'mkdir -p /var/tmp/dsl69-legacy && bsdtar -xf - -C /var/tmp/dsl69-legacy usr/bin/dotm' < "$2"
before=$(root b 'find /etc/systemd/system -name "*dsl69*" -type f -exec sha256sum {} \; | sort; if [[ -f /var/lib/dotm/state/state.db ]]; then sha256sum /var/lib/dotm/state/state.db; fi')

on_a 'cat > hosts/lab.rb' <<'RUBY'
systemd.timer "dotm-dsl69-legacy.timer", scope: :system do
  on_calendar "daily"
end
RUBY
record 0 legacy-unit-file-frame on_a 'dotm build | python frame.py'
record 4 legacy-reject-unit-file remote admin-b 'sudo -n /var/tmp/dsl69-legacy/usr/bin/dotm apply --bundle - --json' < "$out/legacy-unit-file-frame.stdout"
rg -q 'unsupported or inconsistent manifest capabilities' "$out"/legacy-reject-unit-file.*

on_a 'cat > hosts/lab.rb' <<'RUBY'
systemd.enable "dotm-dsl69-legacy.socket", scope: :system
RUBY
record 0 legacy-unit-types-frame on_a 'dotm build | python frame.py'
record 4 legacy-reject-unit-types remote admin-b 'sudo -n /var/tmp/dsl69-legacy/usr/bin/dotm apply --bundle - --json' < "$out/legacy-unit-types-frame.stdout"
rg -q 'unsupported or inconsistent manifest capabilities' "$out"/legacy-reject-unit-types.*
[[ $before == "$(root b 'find /etc/systemd/system -name "*dsl69*" -type f -exec sha256sum {} \; | sort; if [[ -f /var/lib/dotm/state/state.db ]]; then sha256sum /var/lib/dotm/state/state.db; fi')" ]]

# 2. Full system/user timer, service escape hatch, socket drop-in, systemd.env, and offline user enable.
on_a 'cat > features/base.rb' <<'RUBY'
systemd.disable "dotm-dsl69.socket", priority: :default, scope: :system
RUBY

on_a 'cat > hosts/lab.rb' <<'RUBY'
default_user "alice"
use_feature "base"

systemd.service "dotm-dsl69-system.service", scope: :system do
  description "dotm DSL 69 system probe"
  exec_start ["/usr/local/libexec/dotm-dsl69-probe", "/run/dotm-dsl69/system-env"]
  unit "After" => "local-fs.target"
  service "Type" => "oneshot"
end
systemd.env "dotm-dsl69-system.service", { "DOTM69_ENV" => "from-systemd-env" }, scope: :system

systemd.timer "dotm-dsl69-system.timer", scope: :system, enabled: true do
  description "dotm DSL 69 timer 100%"
  on_calendar "daily"
  accuracy_sec "1s"
  randomized_delay_sec "1m"
  persistent true
  target_unit "dotm-dsl69-system.service"
  timer "FixedRandomDelay" => true
  wanted_by "timers.target"
end

systemd.service "dotm-dsl69-user.service" do
  exec_start ["/usr/bin/true"]
  service "Type" => "oneshot"
end
systemd.timer "dotm-dsl69-user.timer", enabled: true do
  description "dotm DSL 69 user timer"
  on_active_sec "1h"
  wanted_by "timers.target"
end

file "/etc/systemd/system/dotm-dsl69.socket", content: <<~UNIT
  [Socket]
  ListenStream=/run/dotm-dsl69/test.sock
  Service=dotm-dsl69-system.service
  [Install]
  WantedBy=sockets.target
UNIT
systemd.dropin "dotm-dsl69.socket", "50-mode.conf", scope: :system do
  socket "SocketMode" => "0600"
end
systemd.enable "dotm-dsl69.socket", scope: :system

account "dotm_offline69"
for_user "dotm_offline69" do
  systemd.service "dotm-dsl69-offline.service" do
    exec_start ["/usr/bin/true"]
    service "Type" => "oneshot"
  end
  systemd.timer "dotm-dsl69-offline.timer", enabled: true do
    on_active_sec "1h"
    wanted_by "timers.target"
  end
end
RUBY

verify() {
    remote "admin-$1" "sudo -n python - $(printf '%q' "$2")" <<'PY'
import pwd
import subprocess
import sys
from pathlib import Path

def systemctl(*args, prefix=()):
    return subprocess.check_output([*prefix, "systemctl", *args], text=True).strip()

alice = pwd.getpwnam("alice")
offline = pwd.getpwnam("dotm_offline69")
userctl = ("runuser", "-u", "alice", "--", "env", f"XDG_RUNTIME_DIR=/run/user/{alice.pw_uid}")
phase = sys.argv[1]

xdg = Path(alice.pw_dir) / "dsl69 config/systemd/user"
assert (xdg / "dotm-dsl69-user.timer").is_file()
assert not (Path(alice.pw_dir) / ".config/systemd/user/dotm-dsl69-user.timer").exists()

assert systemctl("is-enabled", "dotm-dsl69-system.timer") == "enabled"
assert systemctl("is-active", "dotm-dsl69-system.timer") == "active"
assert systemctl("show", "-p", "Description", "--value", "dotm-dsl69-system.timer") == "dotm DSL 69 timer 100%"
assert systemctl("show", "-p", "FixedRandomDelay", "--value", "dotm-dsl69-system.timer") == "yes"
assert systemctl("show", "-p", "Persistent", "--value", "dotm-dsl69-system.timer") == "yes"
assert systemctl("show", "-p", "After", "--value", "dotm-dsl69-system.service").find("local-fs.target") >= 0
cal = systemctl("show", "-p", "TimersCalendar", "--value", "dotm-dsl69-system.timer")
if phase == "override":
    assert "*-*-* *:00:00" in cal and "*-*-* 00:00:00" not in cal, cal
else:
    assert "*-*-* 00:00:00" in cal and "*-*-* *:00:00" not in cal, cal

# Trigger the system service once and confirm systemd.env injected DOTM69_ENV.
systemctl("start", "dotm-dsl69-system.service")
assert Path("/run/dotm-dsl69/system-env").read_text() == "from-systemd-env"

assert systemctl("--user", "is-enabled", "dotm-dsl69-user.timer", prefix=userctl) == "enabled"
assert systemctl("--user", "is-active", "dotm-dsl69-user.timer", prefix=userctl) == "active"

if phase == "disabled":
    assert subprocess.run(["systemctl", "is-enabled", "dotm-dsl69.socket"]).returncode != 0
    assert subprocess.run(["systemctl", "is-active", "dotm-dsl69.socket"]).returncode != 0
else:
    assert systemctl("is-enabled", "dotm-dsl69.socket") == "enabled"
    assert systemctl("is-active", "dotm-dsl69.socket") == "active"
    assert systemctl("show", "-p", "SocketMode", "--value", "dotm-dsl69.socket") == "0600"

off_enabled = subprocess.check_output(
    ["runuser", "-u", "dotm_offline69", "--", "env", f"HOME={offline.pw_dir}", "systemctl", "--user", "--root=/", "is-enabled", "dotm-dsl69-offline.timer"],
    text=True,
).strip()
assert off_enabled == "enabled", off_enabled
PY
}

for node in a b; do
    host_args=
    if [[ $node == b ]]; then host_args='--host lab'; fi
    record 0 "plan-$node" on_a "dotm plan $host_args --sudo --json"
    record 0 "apply-$node" on_a "dotm apply $host_args --sudo --json"
    record 0 "verify-$node" verify "$node" initial
    record 0 "repeat-$node" on_a "dotm apply $host_args --sudo --json"
done

# 3. Override .timer with systemd.dropin (resetting OnCalendar) and verify both nodes.
on_a 'cat >> hosts/lab.rb' <<'RUBY'
systemd.dropin "dotm-dsl69-system.timer", "50-cal.conf", scope: :system do
  on_calendar "hourly"
end
RUBY
for node in a b; do
    host_args=
    if [[ $node == b ]]; then host_args='--host lab'; fi
    record 0 "override-$node" on_a "dotm apply $host_args --sudo --json"
    record 0 "verify-override-$node" verify "$node" override
done

# 4. Withdraw the timer drop-in and confirm restoration on both A and B.
on_a 'sed -i "/^systemd\.dropin \"dotm-dsl69-system.timer\"/,\$d" hosts/lab.rb'
for node in a b; do
    host_args=
    if [[ $node == b ]]; then host_args='--host lab'; fi
    record 0 "withdrawal-plan-$node" on_a "dotm plan $host_args --sudo --json"
    python3 - "$out/withdrawal-plan-$node.stdout" > "$out/decisions-$node.json" <<'PY'
import json, sys
candidates = json.load(open(sys.argv[1]))["hosts"][0]["delete_candidates"]
candidate, = candidates
assert candidate["path"] == "/etc/systemd/system/dotm-dsl69-system.timer.d/50-cal.conf", candidate
print(json.dumps([{"path": candidate["path"], "fingerprint": candidate["fingerprint"], "action": "delete"}]))
PY
    on_a 'cat > decisions.json' < "$out/decisions-$node.json"
    record 0 "withdrawal-frame-$node" on_a 'dotm build | python frame.py decisions.json'
    record 0 "withdraw-$node" remote "admin-$node" 'sudo -n dotm apply --bundle - --json' < "$out/withdrawal-frame-$node.stdout"
    record 0 "restored-$node" verify "$node" initial
done

# 5. Disable socket with systemd.disable and verify disabled + stopped on A and B.
on_a 'sed -i "s/^systemd\.enable \"dotm-dsl69.socket\"/systemd.disable \"dotm-dsl69.socket\"/" hosts/lab.rb'
for node in a b; do
    host_args=
    if [[ $node == b ]]; then host_args='--host lab'; fi
    record 0 "disable-$node" on_a "dotm apply $host_args --sudo --json"
    record 0 "verify-disabled-$node" verify "$node" disabled
done

python3 - "$out" <<'PY'
import json, sys
from pathlib import Path

def report(label):
    return json.loads((Path(sys.argv[1]) / f"{label}.stdout").read_text())["hosts"][0]

for node in ("a", "b"):
    applied = report(f"apply-{node}")
    assert any(
        u["account"] == "dotm_offline69"
        and u["name"] == "dotm-dsl69-offline.timer"
        and u.get("running_status") == "skipped_offline"
        for u in applied["systemd_units"]
    ), applied
    repeat = report(f"repeat-{node}")
    assert all(c["change"] == "unchanged" for c in repeat["changes"]), repeat
    assert not any(a.get("status") == "succeeded" for a in repeat["actions"]), repeat
PY
printf 'Verified systemd.enable/disable/env, systemd.timer, generic drop-in, escape hatches, and legacy rejection on Arch A/B.\n'
