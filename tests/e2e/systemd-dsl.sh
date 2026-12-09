#!/usr/bin/env bash
set -euo pipefail
umask 077
[[ $# == 2 && -f $1/current/ssh_config && -f $2 ]] || {
    echo 'Usage: systemd-dsl.sh /data/dotm/runs/<fresh-dual-run> <legacy-arch-package>' >&2
    exit 2
}
config=$1/current/ssh_config
out=$(mktemp -d "$1/systemd-dsl.XXXXXXXX")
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
repo=$(remote a 'mktemp -d /var/tmp/dotm-systemd-dsl.XXXXXXXX')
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
install -d "/etc/systemd/system/user@$uid.service.d" /usr/local/libexec
install -d -o alice -g "$(id -gn alice)" "$home/dsl config"
printf '[Service]\nEnvironment="XDG_CONFIG_HOME=%s/dsl config"\n' "$home" \
    > "/etc/systemd/system/user@$uid.service.d/50-dsl66.conf"
cat > /etc/systemd/system/dotm-dsl66-vendor.service <<'UNIT'
[Service]
ExecStart=/usr/local/libexec/dotm-dsl66 inherited
UNIT
cat > /usr/local/libexec/dotm-dsl66 <<'PY'
#!/usr/bin/python
import time
time.sleep(3600)
PY
chmod 755 /usr/local/libexec/dotm-dsl66
loginctl enable-linger alice
systemctl daemon-reload
systemctl restart "user@$uid.service"
GUEST
done
on_a 'mkdir -p hosts features'
on_a 'cat > features/restart.rb' <<'RUBY'
systemd_dropin "dotm-dsl66-vendor.service", "50-restart.conf", scope: :system do
  restart "on-failure"
end
RUBY
on_a 'cat > hosts/lab.rb' <<'RUBY'
default_user "alice"
systemd_service "dotm-dsl66-system.service", scope: :system do
  description "dotm DSL 100%"
  exec_start ["/usr/local/libexec/dotm-dsl66", "", "space inside", "$HOME", "%n", 'a"b', 'c\\d', ";", "中文"]
  restart "on-failure"
  restart_sec "5s"
  wanted_by "multi-user.target"
end
systemd_unit "dotm-dsl66-system.service", scope: :system, enabled: true, running: true

systemd_service "dotm-dsl66-user.service" do
  exec_start ["/usr/local/libexec/dotm-dsl66", "user"]
  wanted_by "default.target"
end
systemd_unit "dotm-dsl66-user.service", enabled: true, running: true

feature "restart"
systemd_unit "dotm-dsl66-vendor.service", scope: :system, running: true
RUBY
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

record 0 legacy-install remote admin-b 'mkdir -p /var/tmp/dsl66-legacy && bsdtar -xf - -C /var/tmp/dsl66-legacy usr/bin/dotm' < "$2"
record 0 legacy-frame on_a 'dotm build | python frame.py'
before=$(root b 'find /etc/systemd/system -name "*dsl66*" -type f -exec sha256sum {} \; | sort; if [[ -f /var/lib/dotm/state.db ]]; then sha256sum /var/lib/dotm/state.db; fi')
record 4 legacy-reject remote admin-b 'sudo -n /var/tmp/dsl66-legacy/usr/bin/dotm apply --bundle - --json' < "$out/legacy-frame.stdout"
rg -q 'unsupported or inconsistent manifest capabilities' "$out"/legacy-reject.*
[[ $before == "$(root b 'find /etc/systemd/system -name "*dsl66*" -type f -exec sha256sum {} \; | sort; if [[ -f /var/lib/dotm/state.db ]]; then sha256sum /var/lib/dotm/state.db; fi')" ]]

verify() {
    remote "admin-$1" "sudo -n python - $(printf '%q' "$2")" <<'PY'
import pwd
import subprocess
import sys
from pathlib import Path

def systemctl(*args, prefix=()):
    return subprocess.check_output([*prefix, "systemctl", *args], text=True).strip()

def arguments(unit, prefix=(), options=()):
    pid = systemctl(*options, "show", "-p", "MainPID", "--value", unit, prefix=prefix)
    assert int(pid) > 0, unit
    raw = Path(f"/proc/{pid}/cmdline").read_bytes()
    return pid, raw.decode().removesuffix("\0").split("\0")[2:]

alice = pwd.getpwnam("alice")
userctl = ("runuser", "-u", "alice", "--", "env", f"XDG_RUNTIME_DIR=/run/user/{alice.pw_uid}")
system = "dotm-dsl66-system.service"
user = "dotm-dsl66-user.service"
vendor = "dotm-dsl66-vendor.service"
xdg = Path(alice.pw_dir) / "dsl config/systemd/user"
phase = sys.argv[1]
assert (xdg / user).stat().st_uid == alice.pw_uid
assert not (Path(alice.pw_dir) / ".config/systemd/user" / user).exists()
assert systemctl("is-enabled", system) == "enabled"
assert systemctl("--user", "is-enabled", user, prefix=userctl) == "enabled"
assert systemctl("show", "-p", "Description", "--value", system) == "dotm DSL 100%"
assert arguments(system)[1] == ["", "space inside", "$HOME", "%n", 'a"b', 'c\\d', ";", "中文"]
assert arguments(user, userctl, ("--user",))[1] == ["user"]
assert systemctl("show", "-p", "Restart", "--value", vendor) == "on-failure"
pid, argv = arguments(vendor)
assert argv == (["replacement"] if phase == "replaced" else ["inherited"]), argv
print(pid)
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

on_a 'cat >> hosts/lab.rb' <<'RUBY'
systemd_dropin "dotm-dsl66-vendor.service", "70-command.conf", scope: :system do
  exec_start ["/usr/local/libexec/dotm-dsl66", "replacement"]
end
RUBY
for node in a b; do
    host_args=
    if [[ $node == b ]]; then host_args='--host lab'; fi
    record 0 "override-$node" on_a "dotm apply $host_args --sudo --json"
    record 0 "keeps-running-$node" verify "$node" initial
    cmp "$out/verify-$node.stdout" "$out/keeps-running-$node.stdout"
    record 0 "restart-$node" root "$node" 'systemctl restart dotm-dsl66-vendor.service'
    record 0 "replaced-$node" verify "$node" replaced
done

# shellcheck disable=SC2016
on_a 'sed -i "/^systemd_dropin /,\$d" hosts/lab.rb'
record 0 withdrawal-plan on_a 'dotm plan --sudo --json'
python3 - "$out/withdrawal-plan.stdout" > "$out/decisions.json" <<'PY'
import json
import sys
with open(sys.argv[1]) as report:
    candidates = json.load(report)["hosts"][0]["delete_candidates"]
candidate, = candidates
assert candidate["path"] == "/etc/systemd/system/dotm-dsl66-vendor.service.d/70-command.conf"
print(json.dumps([{"path": candidate["path"], "fingerprint": candidate["fingerprint"], "action": "delete"}]))
PY
on_a 'cat > decisions.json' < "$out/decisions.json"
record 0 withdrawal-frame on_a 'dotm build | python frame.py decisions.json'
record 0 withdraw-a remote admin-a 'sudo -n dotm apply --bundle - --json' < "$out/withdrawal-frame.stdout"
record 0 restored-files-a root a 'test -f /etc/systemd/system/dotm-dsl66-vendor.service.d/50-restart.conf && test ! -e /etc/systemd/system/dotm-dsl66-vendor.service.d/70-command.conf'
record 0 restart-after-withdraw-a root a 'systemctl restart dotm-dsl66-vendor.service'
record 0 restored-a verify a initial

on_a 'cat >> hosts/lab.rb' <<'RUBY'
systemd_unit "dotm-dsl66-vendor.service", scope: :system, environment: { "FOO" => "bar" }
systemd_dropin "dotm-dsl66-vendor.service", "60-dotm-environment.conf", scope: :system do
  restart "always"
end
RUBY
record 4 collision-plan-a on_a 'dotm plan --sudo --json'
record 4 collision-apply-a on_a 'dotm apply --sudo --json'
record 0 collision-writes-nothing-a root a 'test ! -e /etc/systemd/system/dotm-dsl66-vendor.service.d/60-dotm-environment.conf'

python3 - "$out" <<'PY'
import json
import sys
from pathlib import Path

def report(label):
    return json.loads((Path(sys.argv[1]) / f"{label}.stdout").read_text())["hosts"][0]

for node in ("a", "b"):
    preview = report(f"plan-{node}")
    paths = [entry["path"] for entry in preview["changes"]]
    assert any(p.endswith("/dsl config/systemd/user/dotm-dsl66-user.service") for p in paths), paths
    assert any(p.endswith("/systemd/system/dotm-dsl66-system.service") for p in paths), paths
    assert len([a for a in report(f"apply-{node}")["actions"] if a.get("status") == "succeeded" and a["name"] == "daemon-reload"]) == 2
    repeat = report(f"repeat-{node}")
    assert all(c["change"] == "unchanged" for c in repeat["changes"]), repeat
    assert not any(a.get("status") == "succeeded" for a in repeat["actions"]), repeat
collision = report("collision-plan-a")
assert any("reserved for the generated systemd environment file" in error["message"] for error in collision["errors"]), collision
PY
