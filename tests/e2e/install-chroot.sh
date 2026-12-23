#!/usr/bin/env bash
set -euo pipefail
umask 077

# The caller provisions an expendable native Arch root, with base, sudo, dotm,
# xorg-fonts and the hello test package installed, on a dedicated Arch VM overlay.
# Install the same dotm package in the Arch VM to build the input configuration.
if [[ $# != 2 || $EUID != 0 ]] || ! systemd-detect-virt --vm --quiet; then
    echo 'Run in a disposable Arch VM as root: install-chroot.sh TARGET_ROOT INSTALL_APPLY_SH' >&2
    exit 2
fi
root=$(realpath -e -- "$1")
installer=$(realpath -e -- "$2")
[[ $root == /var/tmp/*/root && -f $root/etc/arch-release && -x $root/usr/bin/dotm ]]
[[ $(stat -c %u "$root") == 0 ]]
[[ ! -e $root/etc/dotm-c1.conf && ! -e $root/home/c1alice ]]
[[ $(ruby --disable-gems -rerb -e 'puts RUBY_VERSION') == 3.4.* ]]
initiator_dotm=/usr/bin/dotm
target_dotm=$root/usr/bin/dotm
pacman -Q dotm
cmp -- "$initiator_dotm" "$target_dotm"
# shellcheck source=/dev/null
source "$installer"
work=$(mktemp -d /var/tmp/dotm-c1-evidence.XXXXXXXX)
machine=${work##*/}
machine=${machine,,}
db=$root/var/lib/dotm/state/state.db
user_home=$root/home/c1alice
first_id=0123456789abcdef0123456789abcdef
second_id=abcdef0123456789abcdef0123456789
bad_id=00112233445566778899aabbccddeeff
pid=
mounted=false

stop_target() {
    if [[ -n $pid ]]; then
        kill "$pid" 2>/dev/null || true
        wait "$pid" || true
        pid=
    fi
}

cleanup() {
    stop_target
    if [[ $mounted == true ]]; then
        umount "$root"
    fi
}
trap cleanup EXIT
trap 'printf "C1 failed at line %s. Evidence %s\n" "$LINENO" "$work" >&2' ERR

record() {
    local expected=$1 name=$2 code=0
    shift 2
    "$@" > "$work/$name.json" 2> "$work/$name.err" || code=$?
    printf '%s\t%s\t%s\n' "$name" "$expected" "$code" >> "$work/exits.tsv"
    if [[ $expected == reject && $code -ne 0 || $expected == "$code" ]]; then
        return 0
    fi
    cat "$work/$name.json" "$work/$name.err" >&2
    printf 'Expected %s, observed %s for %s\n' "$expected" "$code" "$name" >&2
    return 1
}

fingerprint() {
    if [[ -f $1 ]]; then
        sha256sum -- "$1"
    else
        printf '%s absent\n' "$1"
    fi
}

printf 'Evidence %s\n' "$work"
uname -r
pacman --root "$root" -Q base systemd dotm xorg-font-util xorg-fonts-encodings hello
"$initiator_dotm" --version
sha256sum "$initiator_dotm" "$target_dotm" "$installer"
printf 'Ruby %s\n' "$(ruby --disable-gems -rerb -e 'puts RUBY_VERSION')"
[[ ! -e $root/usr/bin/ruby && ! -e $root/var/lib/pacman/sync/core.db ]]
chroot "$root" pacman -T sh
chroot "$root" useradd --create-home --user-group --uid 1460 --shell /bin/bash c1alice
install -d -o 1460 -g 1460 "$user_home/.dotm-c1"
printf 'retained from an existing installation\n' > "$work/preserved"
install -o 1460 -g 1460 "$work/preserved" "$user_home/.dotm-c1/preserved"
printf 'managed content\n' > "$work/input"
install -o 1460 -g 1460 -m 0644 "$work/input" "$user_home/.dotm-c1/input"
home_inode=$(stat -c %i "$user_home/.dotm-c1/input")
printf 'existing config\n' > "$root/etc/dotm-c1.conf"

workspace=$work/workspace
mkdir -p "$workspace/hosts"
export XDG_CACHE_HOME=$work/cache XDG_CONFIG_HOME=$work/config
cd "$workspace"
cat > hosts/lab.rb <<'RUBY'
default_user 'c1alice'
account 'c1alice', linger: true
packages 'sh', 'xorg-fonts'
aur_packages 'hello'

for_system do
  file '/etc/dotm-c1.conf', content: "new config\n", mode: 0o640, owner: 0, group: 0,
    validate: ['/usr/bin/bash', '-ec', 'test "$DOTM_INSTALL_MODE" = 1 && grep -Fxq "new config" "$1"', 'validate', '%s']
end

systemd.service 'dotm-c1.service', scope: :system do
  exec_start ['/usr/bin/sleep', 'infinity']
  wanted_by 'multi-user.target'
end
systemd.enable 'dotm-c1.service', scope: :system

systemd.service 'dotm-c1-disable.service', scope: :system do
  exec_start ['/usr/bin/true']
  wanted_by 'multi-user.target'
end
systemd.disable 'dotm-c1-disable.service', scope: :system

systemd.service 'dotm-c1-user.service' do
  exec_start ['/usr/bin/sleep', 'infinity']
  wanted_by 'default.target'
end
systemd.enable 'dotm-c1-user.service'

file '~/.dotm-c1/input', content: "managed content\n", mode: 0o644
initialize = <<~'SH'
  test "$DOTM_INSTALL_MODE" = 1
  test "$DOTM_INSTALL_RUST_DIST_DIR" = /var/lib/dotm/install-resources/rust
  test ! -S /run/systemd/private
  test ! -e /sys/class/net
  awk -F: 'NR > 2 && $1 !~ /^[[:space:]]*lo[[:space:]]*$/ { exit 1 }' /proc/net/dev
  cat /etc/dotm-c1.conf >> /var/tmp/dotm-c1-runs
SH
action 'a-initialize', scope: :system, watch: '/etc/dotm-c1.conf', on_install: :run,
  command: ['/usr/bin/bash', '-ec', initialize]
action 'z-retry', scope: :system, watch: '/etc/dotm-c1.conf', on_install: :run,
  command: ['/usr/bin/bash', '-ec', 'test -f /var/tmp/dotm-c1-allow-retry || { echo fixture-intentional-failure >&2; exit 43; }; echo retry >> /var/tmp/dotm-c1-retries']
action 'explicit-skip', scope: :system, watch: '/etc/dotm-c1.conf', on_install: :skip,
  command: ['/usr/bin/touch', '/var/tmp/dotm-c1-explicit-skip']
action 'implicit-skip', scope: :system, watch: '/etc/dotm-c1.conf',
  command: ['/usr/bin/touch', '/var/tmp/dotm-c1-implicit-skip']
action 'user-initialize', watch: '~/.dotm-c1/input', on_install: :run,
  command: ['/usr/bin/bash', '-ec', 'test "$HOME" = /home/c1alice; test "$(id -u)" = 1460; cat "$HOME/.dotm-c1/input" >> "$HOME/.dotm-c1/calls"']
RUBY

build_bundle() {
    "$initiator_dotm" build --json --host "${2:-lab}" > "$work/$1.json"
    readarray -t build_info < <(python -c 'import json, sys; d=json.load(sys.stdin); print(d["path"]); print(d["sha256"])' < "$work/$1.json")
}
build_bundle bundle
bundle=${build_info[0]}
sha=${build_info[1]}
printf 'Bundle SHA-256 %s\n' "$sha"

frame() {
    python - "$bundle" "$sha" "$1" <<'PY'
import json, sys
from pathlib import Path

bundle, sha, install_id = sys.argv[1:]
data = Path(bundle).read_bytes()
header = dict(frame_version=1, expect_sha256=sha, bundle_size=len(data), delete_decisions=[])
if install_id:
    header["install_id"] = install_id
sys.stdout.buffer.write(json.dumps(header).encode() + b"\n" + data)
PY
}
frame "$first_id" > "$work/install.frame"
frame '' > "$work/normal.frame"
guest_before=$(fingerprint /var/lib/dotm/state/state.db)
guest_file_before=$(fingerprint /etc/dotm-c1.conf)
record reject ordinary-root env DOTM_INSTALL_CONTEXT=1 DOTM_INSTALL_MODE=1 \
    "$target_dotm" __install-apply --bundle - --json < "$work/install.frame"
grep -Fq 'installation requires an isolated target chroot' "$work/ordinary-root.json" "$work/ordinary-root.err"
record reject ordinary-frame "$target_dotm" __target --mode plan --json < "$work/install.frame"
grep -Fq 'install_id is only accepted by installation mode' "$work/ordinary-frame.json" "$work/ordinary-frame.err"
[[ $(fingerprint /var/lib/dotm/state/state.db) == "$guest_before" ]]
[[ $(fingerprint /etc/dotm-c1.conf) == "$guest_file_before" ]]

record reject unmounted-root install_apply "$root" "$first_id" "$bundle" "$sha"
grep -Fq 'requires a mounted target distinct from the LiveCD root' "$work/unmounted-root.json" "$work/unmounted-root.err"
mount --bind "$root" "$root"
mounted=true
state_before=$(fingerprint "$db")
file_before=$(fingerprint "$root/etc/dotm-c1.conf")
record reject wrong-digest install_apply "$root" "$first_id" "$bundle" "$(printf '%064d' 0)"
grep -Eiq 'SHA-256 mismatch|digest mismatch' "$work/wrong-digest.json" "$work/wrong-digest.err"
[[ $(fingerprint "$db") == "$state_before" ]]
[[ $(fingerprint "$root/etc/dotm-c1.conf") == "$file_before" ]]

cp hosts/lab.rb "$work/manifest"
printf '%s\n' "file '/etc/dotm-c1.conf', content: 'bad candidate', owner: 0, group: 0, validate: ['/usr/bin/false', '%s']" > hosts/lab.rb
build_bundle invalid-validator
record 1 invalid-validator install_apply "$root" "$bad_id" "${build_info[@]}"
grep -Fq 'file validation failed' "$work/invalid-validator.json" "$work/invalid-validator.err"
[[ $(fingerprint "$root/etc/dotm-c1.conf") == "$file_before" && ! -e $root/etc/dotm-c1.conf.bak ]]
mv "$work/manifest" hosts/lab.rb

# Start with an existing enablement link so disablement has an observable effect.
install -d "$root/etc/systemd/system/multi-user.target.wants"
ln -s ../dotm-c1-disable.service "$root/etc/systemd/system/multi-user.target.wants/dotm-c1-disable.service"
record 1 action-failed install_apply "$root" "$first_id" "$bundle" "$sha"
grep -Eq 'z-retry.*exit status: 43' "$work/action-failed.json" "$work/action-failed.err"
[[ $(< "$root/var/tmp/dotm-c1-runs") == 'new config' ]]

printf '\n# changed bundle identity\nfile "/etc/dotm-c1-unexpected", content: "wrong identity"\n' >> hosts/lab.rb
build_bundle wrong-identity
bound_state=$(fingerprint "$db")
record reject wrong-identity install_apply "$root" "$first_id" "${build_info[@]}"
grep -Fq 'install_id belongs to a different bundle' "$work/wrong-identity.json" "$work/wrong-identity.err"
[[ $(fingerprint "$db") == "$bound_state" && ! -e $root/etc/dotm-c1-unexpected ]]
printf '%s\n' 'file "/etc/dotm-c1-unexpected", content: "wrong host"' > hosts/wrong.rb
build_bundle wrong-host wrong
record reject wrong-host install_apply "$root" "$second_id" "${build_info[@]}"
grep -Fq 'host binding conflict' "$work/wrong-host.json" "$work/wrong-host.err"
[[ $(fingerprint "$db") == "$bound_state" && ! -e $root/etc/dotm-c1-unexpected ]]

touch "$root/var/tmp/dotm-c1-allow-retry"
record 0 retry install_apply "$root" "$first_id" "$bundle" "$sha"
record 0 repeated install_apply "$root" "$first_id" "$bundle" "$sha"
[[ $(wc -l < "$root/var/tmp/dotm-c1-runs") == 1 ]]
[[ $(wc -l < "$root/var/tmp/dotm-c1-retries") == 1 ]]
[[ $(wc -l < "$user_home/.dotm-c1/calls") == 1 ]]
record 0 reinstall install_apply "$root" "$second_id" "$bundle" "$sha"
[[ $(wc -l < "$root/var/tmp/dotm-c1-runs") == 2 ]]
[[ $(wc -l < "$root/var/tmp/dotm-c1-retries") == 2 ]]
[[ $(wc -l < "$user_home/.dotm-c1/calls") == 2 ]]
[[ $(stat -c %i "$user_home/.dotm-c1/input") == "$home_inode" ]]
[[ $(stat -c %u "$user_home/.dotm-c1/calls") == 1460 ]]
cmp "$work/preserved" "$user_home/.dotm-c1/preserved"
[[ $(< "$root/etc/dotm-c1.conf") == 'new config' && $(stat -c '%u:%g %a' "$root/etc/dotm-c1.conf") == '0:0 640' ]]
[[ $(< "$root/etc/dotm-c1.conf.bak") == 'existing config' ]]
[[ ! -e $root/var/tmp/dotm-c1-explicit-skip && ! -e $root/var/tmp/dotm-c1-implicit-skip ]]
[[ -L $root/etc/systemd/system/multi-user.target.wants/dotm-c1.service ]]
[[ ! -L $root/etc/systemd/system/multi-user.target.wants/dotm-c1-disable.service ]]
[[ -L $user_home/.config/systemd/user/default.target.wants/dotm-c1-user.service ]]
[[ -f $root/var/lib/systemd/linger/c1alice && ! -S $root/run/systemd/private ]]
[[ $(sqlite3 -readonly "$db" 'SELECT host FROM host_binding') == lab ]]
[[ $(sqlite3 -readonly "$db" 'SELECT bundle_sha256 FROM last_success') == "$sha" ]]
[[ $(sqlite3 -readonly "$db" 'SELECT count(*) FROM pending_actions') == 0 ]]

target_command() {
    nsenter --target "$leader" --mount --pid --uts --net --root --wd=/ "$@"
}
boot_target() {
    local stage=$1 i
    systemd-nspawn --directory="$root" --machine="$machine" --boot --private-network \
        --link-journal=no --settings=no > "$work/$stage-boot.log" 2>&1 &
    pid=$!
    for ((i=0; i<100; i++)); do
        leader=$(machinectl show "$machine" -p Leader --value 2>/dev/null || true)
        if [[ $leader =~ ^[1-9][0-9]*$ ]] && target_command \
            /usr/bin/bash -ec 'systemctl is-active --quiet dotm-c1.service &&
                runuser -u c1alice -- env XDG_RUNTIME_DIR=/run/user/1460 systemctl --user is-active --quiet dotm-c1-user.service' \
            2> "$work/$stage-boot-readiness.err"; then
            return 0
        fi
        kill -0 "$pid"
        sleep .2
    done
    return 1
}

# Boot this same target in a private-network container for the ordinary plan.
boot_target normal
record 0 ordinary-plan target_command /usr/bin/dotm __target --mode plan --json < "$work/normal.frame"
record 0 ordinary-apply target_command /usr/bin/dotm __target --mode apply --json < "$work/normal.frame"
[[ ! -e $root/var/lib/pacman/sync/core.db && ! -e $root/var/lib/pacman/sync/extra.db ]]
[[ $(wc -l < "$root/var/tmp/dotm-c1-runs") == 2 ]]
[[ $(wc -l < "$root/var/tmp/dotm-c1-retries") == 2 ]]
[[ $(wc -l < "$user_home/.dotm-c1/calls") == 2 ]]
[[ ! -e $root/var/tmp/dotm-c1-explicit-skip && ! -e $root/var/tmp/dotm-c1-implicit-skip ]]

record 0 remove-group-member target_command pacman -R --noconfirm xorg-font-util
record 0 stale-plan target_command /usr/bin/dotm __target --mode plan --json < "$work/normal.frame"
record 3 stale-apply target_command /usr/bin/dotm __target --mode apply --json < "$work/normal.frame"
record reject group-member-still-missing target_command pacman -Q xorg-font-util
[[ ! -e $root/var/lib/pacman/sync/core.db && ! -e $root/var/lib/pacman/sync/extra.db ]]
stop_target

stale_state=$(fingerprint "$db")
record 3 stale-install-retry install_apply "$root" "$second_id" "$bundle" "$sha"
grep -Fq 'installation requires preinstalled packages' "$work/stale-install-retry.json"
[[ $(fingerprint "$db") == "$stale_state" ]]
boot_target after-rejected-retry
record 0 post-retry-plan target_command /usr/bin/dotm __target --mode plan --json < "$work/normal.frame"

python - "$work" "$first_id" "$second_id" "$sha" <<'PY'
import json, sys
from pathlib import Path

work, first_id, second_id, sha = sys.argv[1:]

def report(name):
    result = json.loads((Path(work) / f"{name}.json").read_text())
    return result, result["hosts"][0]

for step, install_id, initial, retry in [
    ("action-failed", first_id, "succeeded", "failed"),
    ("retry", first_id, "already_succeeded", "succeeded"),
    ("repeated", first_id, "already_succeeded", "already_succeeded"),
    ("reinstall", second_id, "succeeded", "succeeded"),
]:
    result, host = report(step)
    assert result["command"] == "install-apply" and result["install_id"] == install_id, result
    assert host["bundle_sha256"] == sha, host
    actions = {entry["name"]: entry for entry in host["actions"]}
    assert actions["a-initialize"]["status"] == initial, actions
    assert actions["z-retry"]["status"] == retry, actions
    for name in ["explicit-skip", "implicit-skip"]:
        assert actions[name]["status"] == "skipped_install", actions[name]
        assert actions[name]["sources"][0]["path"] == "hosts/lab.rb", actions[name]
    if step == "reinstall":
        for unit in host["systemd_units"]:
            assert unit["enablement_status"] == "on_boot", unit
            assert unit["running_status"] == "skipped_install", unit

for command in ["plan", "apply"]:
    result, host = report(f"ordinary-{command}")
    assert result["command"] == command, result
    assert host["host"] == "lab" and host["bundle_sha256"] == sha and not host["will_bind"], host
    assert all(change["change"] == "unchanged" for change in host["changes"]), host["changes"]
    assert not host["actions"], host["actions"]
    for unit in host["systemd_units"]:
        assert unit["enabled"]["before"] == unit["enabled"]["after"], unit
        assert unit["running"]["before"] == unit["running"]["after"], unit

for label in ["stale-plan", "stale-install-retry", "post-retry-plan"]:
    _, stale = report(label)
    assert stale["packages"]["official"] == ["xorg-font-util"], stale
PY
printf '%s\n' 'Verified digest and installation identity, validator, offline unit enablement, action recovery, retained HOME, and ordinary plan and apply.'
