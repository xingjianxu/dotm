#!/usr/bin/env bash
set -euo pipefail
umask 077
[[ $# == 1 && -f $1/current/ssh_config ]] || {
    echo 'Usage: systemd-env.sh /data/dotm/runs/<fresh-dual-run>' >&2
    exit 2
}
run=$1
config=$run/current/ssh_config
out=$(mktemp -d "$run/systemd-env.XXXXXXXX")
printf 'Evidence %s\n' "$out"
remote() { ssh -T -F "$config" "$@"; }
root() { remote "admin-$1" "sudo -n bash -c $(printf '%q' "$2")"; }
repo=$(remote a 'mktemp -d /var/tmp/dotm-systemd-env.XXXXXXXX')
on_a() { remote a "cd '$repo' && $1"; }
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
elf=$(remote a 'sha256sum /usr/bin/dotm')
[[ $elf == "$(remote b 'sha256sum /usr/bin/dotm')" ]]
printf '%s\n' "$elf" > "$out/elf.sha256"
record 0 role-a remote a 'pacman -Q dotm systemd; ruby --disable-gems -rerb -e "puts RUBY_VERSION"'
record 0 role-b remote b 'pacman -Q dotm systemd && ! command -v ruby && ! command -v git && ! findmnt -rn -t 9p,virtiofs'
record 0 bind-a root a '/usr/bin/dotm config set host lab'
for node in a b; do
    record 0 "fixture-$node" remote "admin-$node" 'sudo -n bash -s' <<'BASH'
set -euo pipefail
if ! id bob >/dev/null 2>&1; then useradd -m -s /usr/bin/bash bob; fi
base=/run/dotm-env22
alice_home=$(getent passwd alice | cut -d: -f6)
bob_home=$(getent passwd bob | cut -d: -f6)
alice_uid=$(id -u alice)
bob_uid=$(id -u bob)
xdg="$alice_home/xdg % 22 [local]"
printf '%s\n' "$alice_home" "$bob_home" "$alice_uid" "$bob_uid" "$xdg"
install -d -m 0755 "$base" /usr/local/libexec /etc/environment.d "/etc/systemd/system/user@$alice_uid.service.d"
install -d -m 0755 -o alice -g "$(id -gn alice)" "$xdg" "$xdg/environment.d"
install -d -m 0755 -o bob -g "$(id -gn bob)" "$bob_home/.config" "$bob_home/.config/environment.d"
printf 'DOTM22_SYSTEM_ONLY=alice-manual\nDOTM22_SHARED=too-early-for-alice\n' > "$xdg/environment.d/65-dotm-env22-fixture.conf"
printf 'DOTM22_SYSTEM_ONLY=bob-manual\n' > "$bob_home/.config/environment.d/65-dotm-env22-fixture.conf"
root_xdg=${xdg//%/%%}
printf '[Service]\nEnvironment="XDG_CONFIG_HOME=%s"\n' "$root_xdg" > "/etc/systemd/system/user@$alice_uid.service.d/50-dotm-env22-fixture.conf"
printf 'DOTM22_OVERRIDE=manual\n' > /etc/environment.d/99-dotm-env22-fixture.conf
cat > /usr/local/libexec/dotm-env22-probe <<'PY'
#!/usr/bin/python3
import json
import os
from pathlib import Path
import sys
import time

value = {key: os.environ[key] for key in os.environ if key.startswith("DOTM22_") or key == "PATH"}
value["uid"] = os.getuid()
value["pid"] = os.getpid()
Path(sys.argv[1]).write_text(json.dumps(value, ensure_ascii=False))
while True:
    time.sleep(3600)
PY
chmod 0755 /usr/local/libexec/dotm-env22-probe
cat > "$base/vendor.env" <<'ENV'
DOTM22_SYSTEM_UNIT=vendor
ENV
install -d /etc/systemd/system/dotm22-system.service.d
printf '[Service]\nEnvironmentFile=%s/vendor.env\n' "$base" > /etc/systemd/system/dotm22-system.service.d/40-vendor.conf
systemctl daemon-reload
loginctl enable-linger alice
systemctl restart "user@$alice_uid.service"
[[ $(systemctl is-active "user@$alice_uid.service") == active ]]
[[ $(systemctl is-active "user@$bob_uid.service" || :) != active ]]
cp /usr/bin/systemctl "$base/systemctl.real"
install -m 0666 /dev/null "$base/reloads"
cat > "$base/systemctl" <<'SH'
#!/usr/bin/bash
set -euo pipefail
for arg; do
    if [[ $arg == daemon-reload ]]; then
        printf '%s\n' "$EUID" >> /run/dotm-env22/reloads
    fi
done
exec /run/dotm-env22/systemctl.real "$@"
SH
chmod 0755 "$base/systemctl"
mount --bind "$base/systemctl" /usr/bin/systemctl
BASH
done
cleanup() {
    for node in a b; do root "$node" 'if mountpoint -q /usr/bin/systemctl; then umount /usr/bin/systemctl; fi' || true; done
}
trap cleanup EXIT
record 0 repo on_a 'mkdir -p hosts features'
on_a 'cat > features/shared-service.rb' <<'RUBY'
systemd.env 'dotm22-system.service', { 'DOTM22_SYSTEM_UNIT' => default('fallback') }
RUBY
manifest() {
    local revision=$1
    {
        printf 'env "DOTM22_REV", "%s"\n' "$revision"
        cat <<'RUBY'
env 'DOTM22_SHARED', 'system'
env 'DOTM22_SYSTEM_ONLY', 'inherited'
env 'DOTM22_EMPTY', ''
env 'DOTM22_LITERAL', %q!  alpha # = \ " ' $HOME ${PATH} 中文  !
env 'DOTM22_OVERRIDE', 'managed'
env 'PATH', prepend: ['/opt/dotm22/global']
use_feature 'shared-service'

def probe(path, output, wanted_by)
  file path, content: "[Service]\nType=simple\nExecStart=/usr/local/libexec/dotm-env22-probe #{output}\n[Install]\nWantedBy=#{wanted_by}\n"
end

probe '/etc/systemd/system/dotm22-system.service', '/run/dotm-env22/system.json', 'multi-user.target'
probe '/etc/systemd/system/dotm22-unrelated.service', '/run/dotm-env22/unrelated.json', 'multi-user.target'
systemd.enable 'dotm22-system.service'
systemd.env 'dotm22-system.service', {
  'DOTM22_SYSTEM_UNIT' => 'dedicated',
  'DOTM22_UNIT_EMPTY' => '',
  'DOTM22_UNIT_LITERAL' => %q!  alpha # = \ " ' $HOME ${PATH} 中文  !
}
systemd.enable 'dotm22-unrelated.service'

for_user 'alice' do
  env 'DOTM22_SHARED', 'alice'
  env 'PATH', prepend: ['/opt/dotm22/alice'], append: ['/opt/dotm22/last']
  probe '~/xdg % 22 [local]/systemd/user/dotm22-alice.service', '%h/.dotm22-alice.json', 'default.target'
  probe '~/xdg % 22 [local]/systemd/user/dotm22-special.service', '%h/.dotm22-special.json', 'default.target'
  systemd.enable 'dotm22-alice.service'
  systemd.enable 'dotm22-special.service'
  systemd.env 'dotm22-special.service', {
    'DOTM22_ALICE_UNIT' => 'dedicated',
    'DOTM22_UNIT_LITERAL' => %q!  alpha # = \ " ' $HOME ${PATH} 中文  !,
    'PATH' => ['/opt/dotm22/unit', '/usr/bin']
  }
end

for_user 'bob' do
  probe '~/.config/systemd/user/dotm22-bob.service', '%h/.dotm22-bob.json', 'default.target'
  systemd.enable 'dotm22-bob.service'
end
RUBY
    } | on_a 'cat > hosts/lab.rb'
}
user_systemctl() {
    local node=$1 account=$2 args=$3
    root "$node" "uid=\$(id -u '$account'); runuser -u '$account' -- env XDG_RUNTIME_DIR=/run/user/\$uid /usr/bin/systemctl --user $args"
}
verify() {
    local node=$1 phase=$2
    remote "admin-$node" "sudo -n python3 - '$phase'" <<'PY'
import json
import os
from pathlib import Path
import pwd
import sys
import time

phase = sys.argv[1]
alice, bob = (pwd.getpwnam(name) for name in ("alice", "bob"))
home, bob_home = Path(alice.pw_dir), Path(bob.pw_dir)
literal = '''  alpha # = \\ " ' $HOME ${PATH} 中文  '''
base = Path("/run/dotm-env22")
checks = {"alice": home / ".dotm22-alice.json", "special": home / ".dotm22-special.json",
          "system": base / "system.json", "unrelated": base / "unrelated.json"}
if phase != "first":
    checks["bob"] = bob_home / ".dotm22-bob.json"
for path in checks.values():
    for _ in range(100):
        if path.exists():
            break
        time.sleep(0.03)
probe = {name: json.loads(path.read_text()) for name, path in checks.items()}
a, special, system, unrelated = (probe[name] for name in ("alice", "special", "system", "unrelated"))
assert a["uid"] == special["uid"] == alice.pw_uid
assert a["DOTM22_SHARED"] == special["DOTM22_SHARED"] == "alice"
assert a["DOTM22_SYSTEM_ONLY"] == special["DOTM22_SYSTEM_ONLY"] == "alice-manual"
assert a["DOTM22_LITERAL"] == special["DOTM22_LITERAL"] == literal
assert a["DOTM22_EMPTY"] == "" and a["DOTM22_OVERRIDE"] == "manual"
assert a["PATH"].startswith("/opt/dotm22/alice:/opt/dotm22/global:") and a["PATH"].endswith(":/opt/dotm22/last"), a
assert special["PATH"] == "/opt/dotm22/unit:/usr/bin" and special["DOTM22_UNIT_LITERAL"] == literal
assert special["DOTM22_ALICE_UNIT"] == "dedicated" and "DOTM22_ALICE_UNIT" not in a
assert system["DOTM22_SYSTEM_UNIT"] == "dedicated" and system["DOTM22_UNIT_LITERAL"] == literal
assert system["DOTM22_UNIT_EMPTY"] == ""
assert "DOTM22_SHARED" not in system and "DOTM22_SHARED" not in unrelated
assert "DOTM22_ALICE_UNIT" not in system and "DOTM22_SYSTEM_UNIT" not in unrelated
assert a["DOTM22_REV"] == ("second" if phase == "new" else "first"), a
assert f'DOTM22_REV={a["DOTM22_REV"]}'.encode() in Path(f'/proc/{a["pid"]}/environ').read_bytes().split(b'\0')
xdg = home / "xdg % 22 [local]"
assert (xdg / "environment.d/70-dotm-user.conf").is_file()
user_dir = xdg / "systemd/user/dotm22-special.service.d"
system_dir = Path("/etc/systemd/system/dotm22-system.service.d")
for directory, uid, gid, mode in (
    (system_dir, 0, 0, 0o644), (user_dir, alice.pw_uid, alice.pw_gid, 0o600)
):
    values = directory / "60-dotm-environment.env"
    reference = directory / "60-dotm-environment.conf"
    for path in (values, reference):
        stat = path.stat()
        assert (stat.st_uid, stat.st_gid, stat.st_mode & 0o777) == (uid, gid, mode), path
    assert "EnvironmentFile=" in reference.read_text()
    assert "60-dotm-environment.env" in reference.read_text()
assert not Path("/etc/dotm/.current/environment").exists()
assert not (xdg / "dotm/environment/units").exists()
assert not (home / ".config/environment.d/70-dotm-user.conf").exists()
assert not (bob_home / ".config/environment.d/70-dotm-user.conf").exists()
if phase != "first":
    b = probe["bob"]
    assert b["uid"] == bob.pw_uid and b["DOTM22_SYSTEM_ONLY"] == "bob-manual"
    assert b["DOTM22_SHARED"] == "system" and b["DOTM22_REV"] == "first"
    assert b["DOTM22_LITERAL"] == literal and "DOTM22_ALICE_UNIT" not in b
    assert b["PATH"].startswith("/opt/dotm22/global:") and "/opt/dotm22/alice" not in b["PATH"]
reloads = (base / "reloads").read_text().splitlines()
expected = { "first": (1, 1, 0), "kept": (0, 1, 1), "new": (0, 1, 1) }[phase]
assert [reloads.count(str(uid)) for uid in (0, alice.pw_uid, bob.pw_uid)] == list(expected), reloads
print(json.dumps(probe, ensure_ascii=False, sort_keys=True))
PY
}
apply_a() { on_a 'dotm apply --json'; }
apply_b() { on_a 'dotm apply --host lab --json'; }
manifest first
record 0 plan-a on_a 'dotm plan --json'
record 0 plan-b on_a 'dotm plan --host lab --json'
python3 - "$out/plan-a.stdout" "$out/plan-b.stdout" <<'PY'
import json
import sys
from pathlib import Path
for path in sys.argv[1:]:
    report = json.loads(Path(path).read_text())["hosts"][0]
    assert any(
        entry.get("entry") == "the next systemd service start"
        and any(item["name"] == "DOTM22_OVERRIDE" and item["path"].endswith("99-dotm-env22-fixture.conf") for item in entry.get("overrides", []))
        for entry in report["environment"]
    ), report["environment"]
    for account in ("alice", "bob"):
        overrides = [
            item for entry in report["environment"] if entry["account"] == account
            for item in entry.get("overrides", [])
        ]
        assert any(
            item["name"] == "DOTM22_SYSTEM_ONLY"
            and item["path"].endswith("65-dotm-env22-fixture.conf")
            and any(source["path"] == "hosts/lab.rb" for source in item["sources"])
            for item in overrides
        ), (account, report["environment"])
        if account == "alice":
            assert not any(
                item["name"] == "DOTM22_SHARED"
                and item["path"].endswith("65-dotm-env22-fixture.conf")
                for item in overrides
            ), overrides
PY
record 0 apply-a apply_a
record 0 apply-b apply_b
for node in a b; do
    record 0 "services-first-$node" verify "$node" first
    record 0 "start-bob-$node" root "$node" "loginctl enable-linger bob; systemctl start \"user@\$(id -u bob).service\""
    record 0 "start-bob-service-$node" user_systemctl "$node" bob 'start dotm22-bob.service'
    root "$node" ': > /run/dotm-env22/reloads'
done
manifest second
record 0 refresh-a apply_a
record 0 refresh-b apply_b
for node in a b; do
    record 0 "kept-process-$node" verify "$node" kept
    record 0 "restart-alice-$node" user_systemctl "$node" alice 'restart dotm22-alice.service'
    record 0 "new-process-$node" verify "$node" new
    root "$node" 'stat -c "%i %s %Y" /etc/environment.d/60-dotm-system.conf; sha256sum /etc/environment.d/60-dotm-system.conf; : > /run/dotm-env22/reloads' > "$out/before-$node"
done
record 0 repeat-a apply_a
record 0 repeat-b apply_b
for node in a b; do
    record 0 "unchanged-$node" root "$node" 'test ! -s /run/dotm-env22/reloads; stat -c "%i %s %Y" /etc/environment.d/60-dotm-system.conf; sha256sum /etc/environment.d/60-dotm-system.conf'
    cmp "$out/before-$node" "$out/unchanged-$node.stdout"
done
root b 'sha256sum /var/lib/dotm/state/state.db /etc/environment.d/60-dotm-system.conf' > "$out/preflight-before"
on_a 'cat > hosts/lab.rb' <<'RUBY'
file '/run/dotm-env22/untouched', content: 'must never be written'
systemd.env 'dotm22-system.service', { 'DOTM22_BAD' => "\uFEFF" }
RUBY
record 4 rejected-encoding on_a 'dotm apply --host lab --json'
record 0 no-write root b 'test ! -e /run/dotm-env22/untouched'
on_a 'cat > hosts/lab.rb' <<'RUBY'
systemd.env 'dotm22-system.service', { 'PATH' => { append: ['/bad'] } }
RUBY
record 2 rejected-dynamic-path on_a 'dotm plan --host lab --json'
on_a 'cat > hosts/lab.rb' <<'RUBY'
systemd.env 'dotm22-system.timer', { 'DOTM22_NOT_TIMER' => 'bad' }
RUBY
record 2 rejected-timer on_a 'dotm plan --host lab --json'
root b 'sha256sum /var/lib/dotm/state/state.db /etc/environment.d/60-dotm-system.conf' > "$out/preflight-after"
cmp "$out/preflight-before" "$out/preflight-after"
on_a 'cat > hosts/lab.rb' <<'RUBY'
systemd.env 'dotm22-system.service', { 'DOTM22_SYSTEM_UNIT' => 'collision' }
file '/etc/systemd/system/dotm22-system.service.d/60-dotm-environment.env', content: 'DOTM22_SYSTEM_UNIT=handwritten'
RUBY
record 4 rejected-values-path-collision on_a 'dotm plan --host lab --json'
rg -Fq 'generated systemd environment file conflicts with a declaration' "$out/rejected-values-path-collision.stdout"
record 0 role-b-final remote b '! command -v ruby && ! command -v git && ! findmnt -rn -t 9p,virtiofs'
printf 'Verified real system and user service environments, reloads, and preflight rejection on Arch A/B.\n'
