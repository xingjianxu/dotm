#!/usr/bin/env bash
set -euo pipefail
umask 077
[[ $# == 2 && -f $1/current/ssh_config && -f $2 ]] || {
    echo 'Usage: systemd-mount-tmpfiles.sh /data/dotm/runs/<fresh-dual-run> <legacy-arch-package>' >&2
    exit 2
}
config=$1/current/ssh_config
out=$(mktemp -d "$1/systemd-mount-tmpfiles.XXXXXXXX")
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
repo=$(remote a 'mktemp -d /var/tmp/dotm-mount-tmpfiles.XXXXXXXX')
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
install -d "/etc/systemd/system/user@$uid.service.d" /usr/local/libexec /var/tmp/dotm70-src-bind /var/tmp/dotm70-src-auto
printf 'bind-ok' > /var/tmp/dotm70-src-bind/marker.txt
printf 'auto-ok' > /var/tmp/dotm70-src-auto/auto.txt
install -d -o alice -g "$(id -gn alice)" "$home/dsl70 config"
printf '[Service]\nEnvironment="XDG_CONFIG_HOME=%s/dsl70 config"\n' "$home" \
    > "/etc/systemd/system/user@$uid.service.d/50-dsl70.conf"
cat > /usr/local/libexec/dotm70-consumer <<'PY'
#!/usr/bin/python
from pathlib import Path
src = Path("/run/dotm70-app/ready")
Path("/run/dotm70-app/observed").write_text(src.read_text())
PY
chmod 755 /usr/local/libexec/dotm70-consumer
loginctl enable-linger alice
systemctl daemon-reload
systemctl restart "user@$uid.service"
GUEST
done

on_a 'mkdir -p hosts'
on_a 'cat > frame.py' <<'PY'
import json
import sys
from pathlib import Path

bundle = json.load(sys.stdin)["hosts"][0]
payload = Path(bundle["path"]).read_bytes()
header = {"frame_version": 1, "expect_sha256": bundle["sha256"], "bundle_size": len(payload), "delete_decisions": []}
if len(sys.argv) == 2:
    header["delete_decisions"] = json.loads(Path(sys.argv[1]).read_text())
sys.stdout.buffer.write(json.dumps(header).encode() + b"\n" + payload)
PY

# 1. Verify legacy #69 package rejects systemd.tmpfiles capability before any writes.
record 0 legacy-install remote admin-b 'mkdir -p /var/tmp/dsl70-legacy && bsdtar -xf - -C /var/tmp/dsl70-legacy usr/bin/dotm' < "$2"
before=$(root b 'find /etc/tmpfiles.d -name "*dotm70*" -type f -exec sha256sum {} \; | sort; if [[ -f /var/lib/dotm/state/state.db ]]; then sha256sum /var/lib/dotm/state/state.db; fi')
on_a 'cat > hosts/lab.rb' <<'RUBY'
systemd.tmpfiles "dotm70-legacy.conf", scope: :system do
  entry "d", "/run/dotm70-legacy", mode: 0o755
end
RUBY
record 0 legacy-frame on_a 'dotm build --json | python frame.py'
record 4 legacy-reject remote admin-b 'sudo -n /var/tmp/dsl70-legacy/usr/bin/dotm apply --bundle - --json' < "$out/legacy-frame.stdout"
rg -q 'unsupported or inconsistent manifest capabilities' "$out"/legacy-reject.*
[[ $before == "$(root b 'find /etc/tmpfiles.d -name "*dotm70*" -type f -exec sha256sum {} \; | sort; if [[ -f /var/lib/dotm/state/state.db ]]; then sha256sum /var/lib/dotm/state/state.db; fi')" ]]

# 2. Full mount, automount, system & user tmpfiles (with service depending on tmpfiles).
on_a 'cat > hosts/lab.rb' <<'RUBY'
default_user "alice"

systemd.mount "/mnt/dotm-70-bind", enabled: true do
  description "dotm 70 bind mount"
  what "/var/tmp/dotm70-src-bind"
  type "none"
  options ["bind", "ro"]
  directory_mode 0o755
  timeout_sec "30s"
  wanted_by "local-fs.target"
end

systemd.mount "/mnt/dotm-70-auto" do
  description "dotm 70 automount target"
  what "/var/tmp/dotm70-src-auto"
  type "none"
  options "bind"
end

systemd.automount "/mnt/dotm-70-auto", enabled: true do
  description "dotm 70 automount"
  directory_mode 0o755
  timeout_idle_sec "30s"
  wanted_by "local-fs.target"
end

systemd.tmpfiles "dotm70-app.conf", scope: :system do
  entry "d", "/run/dotm70-app", mode: 0o755, owner: "alice", group: "alice"
  entry "f", "/run/dotm70-app/ready", mode: "0644", owner: "alice", group: "alice", argument: "tmpfiles-ready"
end

systemd.service "dotm70-consumer.service", scope: :system, enabled: true do
  description "dotm 70 consumer service"
  exec_start ["/usr/local/libexec/dotm70-consumer"]
  service "Type" => "oneshot", "RemainAfterExit" => true
  wanted_by "multi-user.target"
end

systemd.tmpfiles "dotm70-user.conf" do
  entry "d", "%h/dotm70-user-dir", mode: 0o700
  entry "f", "%h/dotm70-user-dir/hello", mode: "0600", argument: "user-tmpfiles-ok"
end
RUBY

verify() {
    remote "admin-$1" "sudo -n python - $(printf '%q' "$2")" <<'PY'
import pwd
import subprocess
import sys
from pathlib import Path

def systemctl(*args):
    return subprocess.check_output(["systemctl", *args], text=True).strip()

alice = pwd.getpwnam("alice")
phase = sys.argv[1]

bind_unit = r"mnt-dotm\x2d70\x2dbind.mount"
auto_unit = r"mnt-dotm\x2d70\x2dauto.automount"
assert Path(f"/etc/systemd/system/{bind_unit}").is_file()
assert Path(f"/etc/systemd/system/{auto_unit}").is_file()
assert systemctl("is-enabled", bind_unit) == "enabled"
assert systemctl("is-active", bind_unit) == "active"
assert Path("/mnt/dotm-70-bind/marker.txt").read_text() == "bind-ok"
findmnt_bind = subprocess.check_output(["findmnt", "-n", "-o", "OPTIONS", "/mnt/dotm-70-bind"], text=True).strip()
assert "ro" in findmnt_bind.split(","), findmnt_bind

assert systemctl("is-enabled", auto_unit) == "enabled"
assert systemctl("is-active", auto_unit) == "active"
# Accessing the path triggers systemd automount on demand.
assert Path("/mnt/dotm-70-auto/auto.txt").read_text() == "auto-ok"

assert Path("/etc/tmpfiles.d/dotm70-app.conf").is_file()
assert Path("/run/dotm70-app").stat().st_uid == alice.pw_uid
assert Path("/run/dotm70-app/ready").read_text() == "tmpfiles-ready"
assert systemctl("is-enabled", "dotm70-consumer.service") == "enabled"
assert systemctl("is-active", "dotm70-consumer.service") == "active"
assert Path("/run/dotm70-app/observed").read_text() == "tmpfiles-ready"

user_conf = Path(alice.pw_dir) / "dsl70 config/user-tmpfiles.d/dotm70-user.conf"
assert not (Path(alice.pw_dir) / ".config/user-tmpfiles.d/dotm70-user.conf").exists()
if phase == "withdrawn":
    assert not user_conf.exists()
else:
    assert user_conf.is_file()
hello = Path(alice.pw_dir) / "dotm70-user-dir/hello"
assert hello.stat().st_uid == alice.pw_uid
assert hello.read_text() == "user-tmpfiles-ok"
PY
}

for node in a b; do
    host_args=
    if [[ $node == b ]]; then host_args='--host lab'; fi
    record 0 "plan-$node" on_a "dotm plan $host_args --json"
    record 0 "apply-$node" on_a "dotm apply $host_args --json"
    record 0 "verify-$node" verify "$node" initial
    record 0 "repeat-$node" on_a "dotm apply $host_args --json"
done

# 3. Withdraw user tmpfiles conf on both A and B and verify clean deletion without failing --create.
on_a 'sed -i "/^systemd\.tmpfiles \"dotm70-user.conf\"/,\$d" hosts/lab.rb'
for node in a b; do
    host_args=
    if [[ $node == b ]]; then host_args='--host lab'; fi
    record 0 "withdrawal-plan-$node" on_a "dotm plan $host_args --json"
    python3 - "$out/withdrawal-plan-$node.stdout" > "$out/decisions-$node.json" <<'PY'
import json, sys
candidates = json.load(open(sys.argv[1]))["hosts"][0]["delete_candidates"]
candidate, = candidates
assert candidate["path"].endswith("/dsl70 config/user-tmpfiles.d/dotm70-user.conf"), candidate
print(json.dumps([{"path": candidate["path"], "fingerprint": candidate["fingerprint"], "action": "delete"}]))
PY
    on_a 'cat > decisions.json' < "$out/decisions-$node.json"
    record 0 "withdrawal-frame-$node" on_a 'dotm build --json | python frame.py decisions.json'
    record 0 "withdraw-$node" remote "admin-$node" 'sudo -n dotm __target --mode apply --json' < "$out/withdrawal-frame-$node.stdout"
    record 0 "verify-withdrawn-$node" verify "$node" withdrawn
done

python3 - "$out" <<'PY'
import json, sys
from pathlib import Path

def report(label):
    return json.loads((Path(sys.argv[1]) / f"{label}.stdout").read_text())["hosts"][0]

for node in ("a", "b"):
    applied = report(f"apply-{node}")
    tmpfiles_actions = [a for a in applied["actions"] if a["name"] == "systemd-tmpfiles-create" and a.get("status") == "succeeded"]
    assert len(tmpfiles_actions) == 2, tmpfiles_actions
    repeat = report(f"repeat-{node}")
    assert all(c["change"] == "unchanged" for c in repeat["changes"]), repeat
    assert not any(a.get("status") == "succeeded" for a in repeat["actions"]), repeat
PY
printf 'Verified systemd.mount, systemd.automount, systemd.tmpfiles, and legacy rejection on Arch A/B.\n'
