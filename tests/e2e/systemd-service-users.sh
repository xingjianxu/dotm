#!/usr/bin/env bash
set -euo pipefail
umask 077

[[ $# == 2 && -f $1/current/ssh_config && -f $2 ]] || {
    echo 'Usage: systemd-service-users.sh /data/dotm/runs/<fresh-dual-run> <legacy-arch-package>' >&2
    exit 2
}
config=$1/current/ssh_config
out=$(mktemp -d "$1/systemd-service-users.XXXXXXXX")
printf 'Evidence %s\n' "$out"

remote() { ssh -o ConnectTimeout=3 -T -F "$config" "$@"; }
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
repo=$(remote a 'mktemp -d /var/tmp/dotm-service-users.XXXXXXXX')
on_a() { remote a "cd '$repo' && $1"; }
dotm_for() {
    local node=$1 command=$2 host_args=
    if [[ $node == b ]]; then host_args='--host lab'; fi
    on_a "dotm $command $host_args --json"
}

record 0 role-a remote a 'pacman -Q dotm systemd && ruby --disable-gems -rerb -e "abort RUBY_VERSION unless RUBY_VERSION.start_with?(%q(3.4.)); puts RUBY_VERSION" && sha256sum /usr/bin/dotm'
record 0 role-b remote b 'pacman -Q dotm systemd && ! command -v ruby && ! findmnt -rn -t 9p,virtiofs && sha256sum /usr/bin/dotm'
[[ $(tail -1 "$out/role-a.stdout") == "$(tail -1 "$out/role-b.stdout")" ]]
record 0 bind-a root a 'dotm config set host lab'
for node in a b; do
    record 0 "fixture-$node" remote "admin-$node" 'sudo -n bash -s' <<'GUEST'
set -euo pipefail
if getent passwd _dotm238_worker || getent group _dotm238_worker || getent passwd _dotm238_dynamic; then
    echo 'The VM already has a dotm238 fixture identity' >&2
    exit 1
fi
install -d /etc/sysusers.d
install -d -m 1777 /var/tmp/dotm238-actions
cat > /etc/sysusers.d/dotm238-unmanaged.conf <<'CONF'
u! _dotm238_unmanaged - - / /usr/bin/nologin
CONF
cat > /etc/systemd/system/dotm238-vendor.service <<'UNIT'
[Service]
DynamicUser=yes
ExecStart=/usr/bin/sleep infinity

[Install]
WantedBy=multi-user.target
UNIT
GUEST
done

on_a 'mkdir -p hosts'
on_a 'cat > common.rb' <<'RUBY'
default_user "alice"
file "/var/lib/dotm238-data", content: "worker data\n", mode: 0o600,
  owner: "_dotm238_worker", group: "_dotm238_worker"

systemd.service "dotm238-dynamic.service", scope: :system, enabled: true do
  dynamic_user true
  user "_dotm238_dynamic"
  exec_start ["/usr/bin/sleep", "infinity"]
  wanted_by "multi-user.target"
end
RUBY
on_a 'cat > static.rb' <<'RUBY'
systemd.service "dotm238-static.service", scope: :system, enabled: true do
  sysuser "_dotm238_worker"
  exec_start ["/usr/bin/sleep", "infinity"]
  wanted_by "multi-user.target"
end

for_user "_dotm238_worker" do
  action "dotm238-account-ready", watch: ["/etc/sysusers.d/dotm-_dotm238_worker.conf"],
    command: ["/usr/bin/bash", "-c", "id -un >> /var/tmp/dotm238-actions/user"]
end
RUBY
on_a 'cat > vendor.rb' <<'RUBY'
systemd.dropin "dotm238-vendor.service", "50-user.conf", scope: :system do
  sysuser "_dotm238_worker"
end
systemd.enable "dotm238-vendor.service", scope: :system
RUBY
on_a 'cat common.rb static.rb vendor.rb > hosts/lab.rb'

on_a 'cat > frame.py' <<'PY'
import json
import sys
from pathlib import Path

bundle = json.load(sys.stdin)["hosts"][0]
payload = Path(bundle["path"]).read_bytes()
decisions = json.loads(Path(sys.argv[1]).read_text()) if len(sys.argv) > 1 else []
header = {
    "frame_version": 1,
    "expect_sha256": bundle["sha256"],
    "bundle_size": len(payload),
    "delete_decisions": decisions,
}
sys.stdout.buffer.write(json.dumps(header).encode() + b"\n" + payload)
PY

snapshot() {
    root b 'sha256sum /etc/passwd /etc/group /var/lib/dotm/state/state.db
      stat -c "%u:%g:%a" /etc/sysusers.d
      find /etc/sysusers.d /etc/systemd/system -type f -name "*dotm*238*" -exec sha256sum {} \; | sort'
}
record 0 legacy-extract remote admin-b 'mkdir -p /var/tmp/dotm238-legacy && bsdtar -xf - -C /var/tmp/dotm238-legacy usr/bin/dotm' < "$2"
record 0 legacy-before snapshot
record 0 legacy-frame on_a 'dotm build --json --host lab | python frame.py'
record 4 legacy-reject remote admin-b 'sudo -n /var/tmp/dotm238-legacy/usr/bin/dotm apply --bundle - --json' < "$out/legacy-frame.stdout"
rg -q 'unsupported or inconsistent manifest capabilities' "$out"/legacy-reject.*
record 0 legacy-after snapshot
cmp "$out"/legacy-{before,after}.stdout

# Verify that a service declaration cannot claim an existing login account.
on_a 'cat > hosts/lab.rb' <<'RUBY'
systemd.service "dotm238-conflict.service", scope: :system do
  sysuser "alice"
  exec_start ["/usr/bin/true"]
end
RUBY
record 4 conflict-plan-b dotm_for b plan
record 4 conflict-apply-b dotm_for b apply
record 0 conflict-after snapshot
cmp "$out"/legacy-before.stdout "$out/conflict-after.stdout"
rg -q 'alice' "$out/conflict-plan-b.stdout"

# An unrelated same-named group belongs to the host even if it has no members.
record 0 empty-group-fixture-b root b 'groupadd --system _dotm238_empty'
on_a 'cat > hosts/lab.rb' <<'RUBY'
systemd.service "dotm238-group-conflict.service", scope: :system do
  sysuser "_dotm238_empty"
  exec_start ["/usr/bin/true"]
end
RUBY
record 0 group-conflict-before-b snapshot
record 4 group-conflict-plan-b dotm_for b plan
record 4 group-conflict-apply-b dotm_for b apply
record 0 group-conflict-after-b snapshot
cmp "$out"/group-conflict-{before,after}-b.stdout
rg -q '_dotm238_empty' "$out/group-conflict-plan-b.stdout"

# Changing the parent directory to the account it provisions is a dependency cycle.
on_a 'cat > hosts/lab.rb' <<'RUBY'
directory "/etc/sysusers.d", owner: "_dotm238_cycle"
systemd.dropin "dotm238-vendor.service", "70-cycle.conf", scope: :system do
  sysuser "_dotm238_cycle"
end
RUBY
record 4 identity-cycle-plan-b dotm_for b plan
record 4 identity-cycle-apply-b dotm_for b apply
record 0 identity-cycle-after-b snapshot
cmp "$out"/{group-conflict-before-b,identity-cycle-after-b}.stdout
rg -q 'systemd_sysuser' "$out/identity-cycle-plan-b.stdout"

on_a 'cat common.rb static.rb vendor.rb > hosts/lab.rb'
record 0 preexisting-b remote admin-b 'sudo -n systemd-sysusers - && getent passwd _dotm238_worker && getent group _dotm238_worker' <<'CONF'
u! _dotm238_worker - - / /usr/bin/nologin
CONF

record 0 plan-a dotm_for a plan
record 0 plan-b dotm_for b plan
record 0 before-first-apply-a root a 'test ! -e /etc/sysusers.d/dotm-_dotm238_worker.conf && ! getent passwd _dotm238_worker'

# Substitute a failing executable on A only. The account phase may leave its
# managed config on disk, but must stop before writing dependent resources.
trap 'root a "umount /usr/bin/systemd-sysusers" >/dev/null 2>&1 || true' EXIT
record 0 fail-tool-a root a 'mount --bind /usr/bin/false /usr/bin/systemd-sysusers'
record 1 failed-apply-a dotm_for a apply
record 0 failed-state-a root a 'set -e
  test -f /etc/sysusers.d/dotm-_dotm238_worker.conf
  test ! -e /etc/systemd/system/dotm238-static.service
  test ! -e /var/lib/dotm238-data
  test ! -e /var/tmp/dotm238-actions/user
  ! getent passwd _dotm238_worker'
record 0 restore-tool-a root a 'umount /usr/bin/systemd-sysusers'
trap - EXIT
# Reproduce a stopped sysusers run that created the group before the user.
record 0 partial-group-a root a 'groupadd --system _dotm238_worker && getent group _dotm238_worker'
record 0 retry-plan-a dotm_for a plan

verify_live() {
    remote "admin-$1" 'sudo -n python -' <<'PY'
import grp
import pwd
import subprocess
from pathlib import Path

def systemctl(*args):
    return subprocess.check_output(["systemctl", *args], text=True).strip()

def credentials(unit):
    assert systemctl("is-enabled", unit) == "enabled", unit
    assert systemctl("is-active", unit) == "active", unit
    pid = int(systemctl("show", "-p", "MainPID", "--value", unit))
    assert pid > 0, unit
    fields = dict(line.split(":", 1) for line in Path(f"/proc/{pid}/status").read_text().splitlines())
    return (int(fields["Uid"].split()[1]), int(fields["Gid"].split()[1]))

worker = pwd.getpwnam("_dotm238_worker")
group = grp.getgrnam("_dotm238_worker")
assert worker.pw_uid != 0 and worker.pw_gid == group.gr_gid
assert worker.pw_shell == "/usr/bin/nologin"
assert worker.pw_dir == "/"
assert Path("/var/tmp/dotm238-actions/user").read_text() == "_dotm238_worker\n"
data = Path("/var/lib/dotm238-data")
assert data.read_text() == "worker data\n"
assert (data.stat().st_uid, data.stat().st_gid) == (worker.pw_uid, worker.pw_gid)
for service in ("dotm238-static.service", "dotm238-vendor.service"):
    assert systemctl("show", "-p", "DynamicUser", "--value", service) == "no"
    assert credentials(service) == (worker.pw_uid, worker.pw_gid), service

dynamic = "dotm238-dynamic.service"
assert systemctl("show", "-p", "DynamicUser", "--value", dynamic) == "yes"
dynamic_user = pwd.getpwnam("_dotm238_dynamic")
assert dynamic_user.pw_uid not in (0, worker.pw_uid)
assert credentials(dynamic) == (dynamic_user.pw_uid, dynamic_user.pw_gid)
assert not any(line.startswith("_dotm238_dynamic:") for line in Path("/etc/passwd").read_text().splitlines())
print(worker.pw_uid, group.gr_gid)
PY
}

reboot_node() {
    local node=$1 previous current attempt
    previous=$(remote "$node" 'cat /proc/sys/kernel/random/boot_id')
    root "$node" 'systemctl reboot --no-block'
    for ((attempt = 0; attempt < 90; attempt++)); do
        if current=$(remote "$node" 'cat /proc/sys/kernel/random/boot_id' 2>/dev/null) &&
            [[ $current != "$previous" ]] &&
            remote "$node" 'systemctl is-active --quiet dotm238-dynamic.service &&
                systemctl is-active --quiet dotm238-static.service &&
                systemctl is-active --quiet dotm238-vendor.service' 2>/dev/null
        then
            printf '%s\n%s\n' "$previous" "$current"
            return 0
        fi
        sleep 2
    done
    return 1
}

for node in a b; do
    record 0 "apply-$node" dotm_for "$node" apply
    record 0 "verify-$node" verify_live "$node"
    record 0 "unmanaged-$node" root "$node" '! getent passwd _dotm238_unmanaged'
    record 0 "identity-$node" root "$node" 'getent passwd _dotm238_worker && getent group _dotm238_worker'
    record 0 "repeat-$node" dotm_for "$node" apply
    record 0 "remove-unmanaged-fixture-$node" root "$node" 'rm /etc/sysusers.d/dotm238-unmanaged.conf'
    record 0 "boot-$node" reboot_node "$node"
    record 0 "verify-boot-$node" verify_live "$node"
    cmp "$out/verify-$node.stdout" "$out/verify-boot-$node.stdout"
done
cmp "$out"/{preexisting-b,identity-b}.stdout
record 0 reused-group-a root a 'getent group _dotm238_worker'
cmp "$out"/{partial-group-a,reused-group-a}.stdout

withdraw() {
    local node=$1 phase=$2
    shift 2
    record 0 "$phase-plan-$node" dotm_for "$node" plan
    python3 - "$out/$phase-plan-$node.stdout" "$@" > "$out/$phase-decisions-$node.json" <<'PY'
import json
import sys
from pathlib import Path

candidates = json.loads(Path(sys.argv[1]).read_text())["hosts"][0]["delete_candidates"]
assert {item["path"] for item in candidates} == set(sys.argv[2:]), candidates
print(json.dumps([{"path": item["path"], "fingerprint": item["fingerprint"], "action": "delete"} for item in candidates]))
PY
    on_a 'cat > decisions.json' < "$out/$phase-decisions-$node.json"
    record 0 "$phase-frame-$node" on_a 'dotm build --json --host lab | python frame.py decisions.json'
    record 0 "$phase-apply-$node" remote "admin-$node" 'sudo -n dotm __target --mode apply --json' < "$out/$phase-frame-$node.stdout"
}

on_a 'cat common.rb static.rb > hosts/lab.rb'
for node in a b; do
    record 0 "disable-vendor-$node" root "$node" 'systemctl disable --now dotm238-vendor.service'
    withdraw "$node" shared /etc/systemd/system/dotm238-vendor.service.d/50-user.conf
    record 0 "shared-remains-$node" root "$node" 'test -f /etc/sysusers.d/dotm-_dotm238_worker.conf && systemctl is-active dotm238-static.service'
done
on_a 'cat common.rb > hosts/lab.rb'
for node in a b; do
    record 0 "disable-static-$node" root "$node" 'systemctl disable --now dotm238-static.service'
    withdraw "$node" last-reference /etc/sysusers.d/dotm-_dotm238_worker.conf /etc/systemd/system/dotm238-static.service
    record 0 "withdrawn-$node" root "$node" 'set -e
      test ! -e /etc/sysusers.d/dotm-_dotm238_worker.conf
      getent passwd _dotm238_worker
      getent group _dotm238_worker
      grep -Fxq "worker data" /var/lib/dotm238-data'
    cmp "$out/identity-$node.stdout" "$out/withdrawn-$node.stdout"
done

python3 - "$out" <<'PY'
import json
import sys
from pathlib import Path

def report(label):
    return json.loads((Path(sys.argv[1]) / f"{label}.stdout").read_text())["hosts"][0]

def account(report_label):
    identity, = [item for item in report(report_label)["accounts"] if item["name"] == "_dotm238_worker"]
    return identity

config = "/etc/sysusers.d/dotm-_dotm238_worker.conf"
assert account("plan-a")["create"]
assert account("plan-a")["sysuser"]["group_create"]
assert account("retry-plan-a")["create"]
assert not account("retry-plan-a")["sysuser"]["group_create"]
assert not account("plan-b")["create"]
assert not account("plan-b")["sysuser"]["group_create"]
assert account("apply-a")["creation_result"] == "completed"
assert report("apply-a")["bundle_sha256"] == report("apply-b")["bundle_sha256"]
for node in ("a", "b"):
    assert [c["path"] for c in report(f"plan-{node}")["changes"]].count(config) == 1
    account_changes = report(f"repeat-{node}").get("accounts", [])
    assert not any(a["create"] for a in account_changes), account_changes
    repeat = report(f"repeat-{node}")
    assert all(c["change"] == "unchanged" for c in repeat["changes"]), repeat
    assert not any(a.get("status") == "succeeded" for a in repeat["actions"]), repeat
PY
printf 'Verified static and dynamic service users, retries, reboot, withdrawal, and legacy rejection on Arch A/B.\n'
