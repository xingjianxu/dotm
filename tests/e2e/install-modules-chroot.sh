#!/usr/bin/env bash
set -Eeuo pipefail
umask 077

# Provision a disposable Arch root with base, sudo, dotm, age, python, rustup,
# Codex, NetworkManager, wpa_supplicant, caddy, and nftables. RUST_DIST is the
# verified R1 mirror tree with official/dist/ and stable minimal + rustfmt
# + wasm32-unknown-unknown. PACMAN_SYNC is the verified Arch snapshot's
# sync database directory. Re-run against a fresh copy of the root.
# Install the same dotm package in the Arch VM to build the input configuration.
if [[ $# != 5 || $EUID != 0 ]] || ! systemd-detect-virt --vm --quiet; then
    echo 'Run as root in a disposable Arch VM: install-modules-chroot.sh TARGET_ROOT INSTALL_APPLY_SH RUST_DIST CODEX_PROBE_PY PACMAN_SYNC' >&2
    exit 2
fi
root=$(realpath -e -- "$1")
installer=$(realpath -e -- "$2")
rust_dist=$(realpath -e -- "$3")
codex_probe=$(realpath -e -- "$4")
pacman_sync=$(realpath -e -- "$5")
[[ $root == /var/tmp/*/root && -f $root/etc/arch-release && $(stat -c %u "$root") == 0 ]]
[[ ! -e $root/home/c2alice && ! -e $root/var/lib/dotm/install-resources && ! -S $root/run/systemd/private ]]
[[ -x $root/usr/bin/codex && -r $rust_dist/official/dist/channel-rust-stable.toml.sha256 ]]
[[ ! -e $root/usr/bin/ruby && ! -e $root/var/lib/pacman/sync/core.db && ! -e $root/var/lib/pacman/sync/extra.db ]]
[[ -s $pacman_sync/core.db && -s $pacman_sync/extra.db ]]
[[ $(ruby --disable-gems -rerb -e 'puts RUBY_VERSION') == 3.4.* ]]
initiator_dotm=/usr/bin/dotm
target_dotm=$root/usr/bin/dotm
pacman -Q dotm
cmp -- "$initiator_dotm" "$target_dotm"
# shellcheck source=/dev/null
source "$installer"

work=$(mktemp -d /var/tmp/dotm-c2-evidence.XXXXXXXX)
machine=${work##*/}
machine=${machine,,}
home=$root/home/c2alice
profile=/etc/NetworkManager/system-connections/50-dotm-wifi.nmconnection
firewall=/etc/nftables.conf
caddy=/etc/caddy/Caddyfile
auth=$home/.codex/auth.json
manifest=$home/.config/dotm/rust-toolchains.json
rust_resources=$root/var/lib/dotm/install-resources
first_id=0123456789abcdef0123456789abcdef
reinstall_id=abcdef0123456789abcdef0123456789
component_id=77777777777777777777777777777777
pid=
mounted=false

stop_target() {
    if [[ -n $pid ]]; then
        machinectl poweroff "$machine" 2>/dev/null || kill "$pid" 2>/dev/null || true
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
trap 'printf "C2 failed at line %s. Evidence %s\n" "$LINENO" "$work" >&2' ERR

record() {
    local expected=$1 name=$2 status=0
    shift 2
    "$@" > "$work/$name.json" 2> "$work/$name.err" || status=$?
    printf '%s\t%s\t%s\n' "$name" "$expected" "$status" | tee -a "$work/exits.tsv"
    if [[ $status != "$expected" ]]; then
        cat "$work/$name.json" "$work/$name.err" >&2
        return 1
    fi
}

guest_state() {
    uname -n
    cat /proc/sys/net/ipv4/ip_forward /proc/sys/net/ipv4/ip_unprivileged_port_start
    ip -j link show
    # Omit counters that may advance due to the SSH transport.
    nft -s list ruleset
    local path
    for path in /etc/hostname /etc/locale.conf /etc/locale.gen /etc/caddy/Caddyfile \
        /etc/nftables.conf /var/lib/dotm/state/state.db; do
        if [[ -f $path ]]; then sha256sum -- "$path"; else printf '%s absent\n' "$path"; fi
    done
    systemctl show -p ActiveState -p MainPID \
        NetworkManager.service nftables.service caddy.service || [[ $? == 1 ]]
}

printf 'Evidence %s\n' "$work"
uname -r
pacman --root "$root" -Q dotm systemd networkmanager wpa_supplicant nftables caddy rustup python age
"$initiator_dotm" --version
"$root/usr/bin/codex" --version
printf 'Ruby %s\n' "$(ruby --disable-gems -rerb -e 'puts RUBY_VERSION')"
sha256sum "$initiator_dotm" "$target_dotm" "$installer" "$rust_dist/official/dist/channel-rust-stable.toml"
unshare --net -- nft list ruleset
guest_state > "$work/guest-before.json"

chroot "$root" useradd --create-home --user-group --uid 1461 --shell /bin/bash c2alice
printf '%s\n' 'preserved user data' > "$work/user-data"
install -o 1461 -g 1461 "$work/user-data" "$home/user-data"

workspace=$work/workspace
mkdir -p "$workspace/hosts" "$workspace/keys"
export XDG_CACHE_HOME=$work/cache XDG_CONFIG_HOME=$work/config
cd "$workspace"
"$root/usr/bin/age-keygen" -o "$work/keys.txt" 2> "$work/age-keygen.err"
"$root/usr/bin/age-keygen" -y "$work/keys.txt" > keys/dotm.pub
install -D -o root -g root -m 0600 "$work/keys.txt" "$root/etc/dotm/.current/age.txt"
rm "$work/keys.txt"
wifi_marker=fixture-private-install-wifi
record 0 seed-wifi "$initiator_dotm" age encrypt secrets/install-wifi.age <<< "$wifi_marker"
python "$codex_probe" seed c2 | record 0 seed-codex "$initiator_dotm" age encrypt secrets/install-login.age

cat > "$work/manifest.rb" <<'RUBY'
default_user "c2alice"
account "c2alice"
use_module "system/base", hostname: "c2-install-lab",
  locale: {lang: "en_NZ.UTF-8"}, locale_gen: "en_NZ.UTF-8",
  sysctl: {"net.ipv4.ip_unprivileged_port_start" => 18000}
use_module "network/networkmanager", connections: {
  wifi: {type: :wifi, ssid: "dotm-install-wifi", psk_secret: "@/secrets/install-wifi.age",
    interface: "c2-wifi0"}
}
use_module "network/nftables", role: :host
use_module "network/caddy"
caddy.host "http://127.0.0.1:18091", body: "respond install-ready"
use_module "dev/rust", mirror: :official, base_devel: false, profile: :minimal,
  components: "rustfmt", targets: "wasm32-unknown-unknown"
use_module "ai/codex", package: nil, multi_agent: false, chatgpt_auth_secret: "@/secrets/install-login.age"
RUBY
cp "$work/manifest.rb" hosts/lab.rb

build_bundle() {
    record 0 "$1-build" "$initiator_dotm" build --json --host lab
    readarray -t built < <(python -c 'import json, sys; d=json.load(sys.stdin)["hosts"][0]; print(d["path"]); print(d["sha256"])' < "$work/$1-build.json")
    [[ ${#built[@]} == 2 ]]
}
frame() {
    python - "$1" "$2" <<'PY'
import json
import sys
from pathlib import Path

data = Path(sys.argv[1]).read_bytes()
frame = dict(frame_version=1, expect_sha256=sys.argv[2], bundle_size=len(data), delete_decisions=[])
sys.stdout.buffer.write(json.dumps(frame).encode() + b"\n" + data)
PY
}

build_bundle first
# Keep the verified input available across later builds and cache pruning.
bundle=$work/first.bundle
cp -- "${built[0]}" "$bundle"
sha=${built[1]}
[[ $(sha256sum "$bundle" | cut -d' ' -f1) == "$sha" ]]
frame "$bundle" "$sha" > "$work/ordinary.frame"
mount --bind "$root" "$root"
mounted=true

# A missing mirror must fail while this attempt can still be resumed.
record 1 missing-rust install_apply "$root" "$first_id" "$bundle" "$sha"
python - "$work/missing-rust.json" <<'PY'
import json
import sys
report = json.load(open(sys.argv[1]))["hosts"][0]
actions = {item["name"]: item["status"] for item in report["actions"]}
assert actions.get("install-rust-toolchains") == "failed", actions
assert actions.get("generate-system-locales") == "succeeded", actions
assert actions.get("initialize-codex-chatgpt") == "succeeded", actions
PY
chroot "$root" locale -a | grep -Fxi en_NZ.utf8
[[ $(stat -c '%u:%g %a' "$auth") == '1461:1461 600' ]]
auth_inode=$(stat -c %i "$auth")
manifest_inode=$(stat -c %i "$manifest")
[[ ! -d $home/.rustup/toolchains || -z $(ls -A "$home/.rustup/toolchains") ]]
install -m 0755 -d "$rust_resources/rust"
cp -a --no-preserve=ownership "$rust_dist/official" "$rust_resources/rust/"
chmod -R a+rX "$rust_resources/rust"

record 0 resumed install_apply "$root" "$first_id" "$bundle" "$sha"
record 0 same-install install_apply "$root" "$first_id" "$bundle" "$sha"
[[ -L $root/etc/systemd/system/multi-user.target.wants/nftables.service ]]
[[ -L $root/etc/systemd/system/multi-user.target.wants/NetworkManager.service ]]
[[ -L $root/etc/systemd/system/multi-user.target.wants/caddy.service ]]
[[ ! -S $root/run/systemd/private && ! -S $root/run/dbus/system_bus_socket ]]
[[ $(stat -c '%u:%g %a' "$root$profile") == '0:0 600' ]]
grep -Fqx 'id=wifi' "$root$profile"
grep -Fqx 'key-mgmt=wpa-psk' "$root$profile"
grep -Fq 'policy drop;' "$root$firewall"
diff -u "$work/guest-before.json" <(guest_state)

# Each bad input must leave the installed file and backups untouched.
invalid() {
    local label=$1 path=$2 id=$3 before neighbors
    before=$(sha256sum "$root$path")
    neighbors=$(ls -A -- "$(dirname "$root$path")")
    build_bundle "$label"
    record 1 "$label" install_apply "$root" "$id" "${built[@]}"
    grep -Fq 'file validation failed' "$work/$label.json" "$work/$label.err"
    grep -Fq "$path" "$work/$label.json" "$work/$label.err"
    [[ $(sha256sum "$root$path") == "$before" ]]
    [[ $(ls -A -- "$(dirname "$root$path")") == "$neighbors" ]]
}
cp "$work/manifest.rb" hosts/lab.rb
sed -i 's/role: :host$/role: :host, extra_config: "add rule inet dotm_filter input_extra nonsense_keyword"/' hosts/lab.rb
invalid invalid-nft "$firewall" 11111111111111111111111111111111
cp "$work/manifest.rb" hosts/lab.rb
sed -i 's/respond install-ready/unknown_directive private-caddy-test-argument/' hosts/lab.rb
invalid invalid-caddy "$caddy" 22222222222222222222222222222222

install -d -m 0755 "$root/home/c2-caddy-fixture"
install -m 0644 /dev/stdin "$root/home/c2-caddy-fixture/site.caddy" <<'CADDY'
http://127.0.0.1:18092 {
    respond import-fixture
}
CADDY
chroot "$root" runuser -u caddy -- test -r /home/c2-caddy-fixture/site.caddy
install -D -m 0644 /dev/stdin "$root/etc/caddy/conf.d/c2-home.caddy" \
    <<< 'import /home/c2-caddy-fixture/site.caddy'
cp "$work/manifest.rb" hosts/lab.rb
sed -i 's|^use_module "network/caddy"$|&, extra_config: "import /etc/caddy/conf.d/c2-home.caddy"|' hosts/lab.rb
invalid invalid-caddy-home "$caddy" 44444444444444444444444444444444

# Override the content while keeping the builtin's validator and sensitive backup policy.
cp "$work/manifest.rb" hosts/lab.rb
printf '%s\n' "file '$profile', content: force(secret('@/secrets/install-wifi.age'))" >> hosts/lab.rb
invalid invalid-wifi "$profile" 33333333333333333333333333333333
if grep -Fq -e "$wifi_marker" -e fixture-codex-refresh-c2 "$work"/*.json "$work"/*.err; then
    echo 'A fixture secret entered the install report' >&2
    exit 1
fi
python - "$work/invalid-caddy.json" "$work/invalid-caddy.err" <<'PYTHON'
import json
import sys
from pathlib import Path
report = json.loads(Path(sys.argv[1]).read_text())["hosts"][0]
diagnostics = json.dumps(report["errors"]) + Path(sys.argv[2]).read_text()
assert "private-caddy-test-argument" not in diagnostics
PYTHON

# An externally provided Caddy uses the same validator with an envfile.
# An unsupported shell-style assignment must be rejected before publication.
cp "$work/manifest.rb" hosts/lab.rb
sed -i 's/^use_module "network\/caddy"$/&, package: nil/; s/install-ready/envfile-ready/' hosts/lab.rb
envfile=$root/var/lib/caddy/envfile
[[ ! -e $envfile ]]
env_marker=fixture-caddy-environment-token
install -m 0600 /dev/stdin "$envfile" <<< "export CF_API_TOKEN=$env_marker"
invalid invalid-caddy-env "$caddy" 55555555555555555555555555555555
if grep -Fq "$env_marker" "$work/invalid-caddy-env.json" "$work/invalid-caddy-env.err"; then
    echo 'An envfile secret entered the install report' >&2
    exit 1
fi
install -m 0600 /dev/stdin "$envfile" <<< "CF_API_TOKEN=$env_marker"
build_bundle external-caddy
record 0 external-caddy install_apply "$root" 66666666666666666666666666666666 "${built[@]}"
grep -Fq 'respond envfile-ready' "$root$caddy"
rm -- "$envfile"

# Keep the HOME, including its manifest and login, but remove the installed
# toolchain before a new install ID applies the byte-identical configuration.
mapfile -t toolchains < <(find "$home/.rustup/toolchains" -mindepth 1 -maxdepth 1 -type d -name 'stable-*')
[[ ${#toolchains[@]} == 1 ]]
mv -- "${toolchains[0]}" "$work/replaced-toolchain"
record 0 kept-home install_apply "$root" "$reinstall_id" "$bundle" "$sha"
[[ $(stat -c %i "$auth") == "$auth_inode" && $(stat -c %i "$manifest") == "$manifest_inode" ]]
cmp "$work/user-data" "$home/user-data"
[[ -d ${toolchains[0]} ]]

offline_rustup() {
    unshare --mount --net --propagation private -- bash -ec '
        mount -t proc -o ro,nosuid,nodev,noexec proc "$1/proc"
        mount --bind /dev "$1/dev"
        root=$1
        shift
        exec chroot "$root" /usr/bin/runuser -u c2alice -- rustup "$@"
    ' bash "$root" "$@"
}
record 0 remove-rustfmt offline_rustup component remove rustfmt --toolchain stable
record 0 missing-rustfmt offline_rustup component list --installed --toolchain stable
if grep -q '^rustfmt-' "$work/missing-rustfmt.json"; then
    echo 'Rustfmt remained installed after the component removal' >&2
    exit 1
fi
record 0 kept-home-component install_apply "$root" "$component_id" "$bundle" "$sha"
record 0 restored-rustfmt offline_rustup run stable rustfmt --version
[[ $(stat -c %i "$auth") == "$auth_inode" && $(stat -c %i "$manifest") == "$manifest_inode" ]]

target_command() {
    nsenter --target "$leader" --mount --pid --uts --net --root --wdns=/ "$@"
}
systemd-nspawn --directory="$root" --machine="$machine" --boot --private-network \
    --capability=CAP_NET_ADMIN --link-journal=no --settings=no > "$work/target-boot.log" 2>&1 &
pid=$!
ready=false
for ((i=0; i<450; i++)); do
    leader=$(machinectl show "$machine" -p Leader --value 2>/dev/null || true)
    if [[ $leader =~ ^[1-9][0-9]*$ ]] && target_command /usr/bin/bash -ec \
        'for unit do systemctl is-active --quiet "$unit"; done' \
        bash nftables.service NetworkManager.service caddy.service 2> "$work/boot-readiness.err"; then
        ready=true
        break
    fi
    kill -0 "$pid"
    sleep .2
done
[[ $ready == true ]]
record 0 boot-rules target_command /usr/bin/nft list table inet dotm_filter
record 0 boot-wifi target_command /usr/bin/nmcli -g connection.type,connection.id connection show wifi
grep -Fxq '802-11-wireless' "$work/boot-wifi.json"
record 0 boot-caddy target_command /usr/bin/curl --fail --silent --show-error http://127.0.0.1:18091
grep -Fxq 'install-ready' "$work/boot-caddy.json"
record 0 boot-rust target_command /usr/bin/runuser -u c2alice -- rustup run stable rustc --version
record 0 boot-rustfmt target_command /usr/bin/runuser -u c2alice -- rustup run stable rustfmt --version
record 0 boot-rust-targets target_command /usr/bin/runuser -u c2alice -- rustup target list --installed
grep -Fxq 'wasm32-unknown-unknown' "$work/boot-rust-targets.json"

record 0 ordinary-plan target_command /usr/bin/dotm __target --mode plan --json < "$work/ordinary.frame"
record 0 ordinary-apply target_command /usr/bin/dotm __target --mode apply --json < "$work/ordinary.frame"
cp "$work/manifest.rb" hosts/lab.rb
sed -i 's/respond install-ready/respond runtime-ready/' hosts/lab.rb
build_bundle runtime
frame "${built[@]}" > "$work/ordinary-update.frame"
record 3 ordinary-update-no-sync target_command /usr/bin/dotm __target --mode apply --json < "$work/ordinary-update.frame"
grep -Fq 'read pacman package groups failed' "$work/ordinary-update-no-sync.json" "$work/ordinary-update-no-sync.err"
record 0 unchanged-caddy target_command /usr/bin/curl --fail --silent --show-error http://127.0.0.1:18091
grep -Fxq 'install-ready' "$work/unchanged-caddy.json"

# A new bundle can change package group membership. Feed the same Arch snapshot
# metadata to the regular apply path while the booted target stays disconnected.
install -D -m 0644 "$pacman_sync/core.db" "$root/var/lib/pacman/sync/core.db"
install -D -m 0644 "$pacman_sync/extra.db" "$root/var/lib/pacman/sync/extra.db"
record 0 ordinary-update target_command /usr/bin/dotm __target --mode apply --json < "$work/ordinary-update.frame"
record 0 runtime-caddy target_command /usr/bin/curl --fail --silent --show-error http://127.0.0.1:18091
grep -Fxq 'runtime-ready' "$work/runtime-caddy.json"
stop_target
guest_state > "$work/guest-after.json"
cmp "$work/guest-before.json" "$work/guest-after.json"

python - "$work" "$sha" <<'PY'
import json
import sys
from pathlib import Path

work, sha = Path(sys.argv[1]), sys.argv[2]

def report(name):
    return json.loads((work / f"{name}.json").read_text())["hosts"][0]

for stage, initializer, rust in [
    ("resumed", "already_succeeded", "succeeded"),
    ("same-install", "already_succeeded", "already_succeeded"),
    ("kept-home", "succeeded", "succeeded"),
    ("kept-home-component", "succeeded", "succeeded"),
]:
    host = report(stage)
    assert host["bundle_sha256"] == sha, host
    actions = {item["name"]: item for item in host["actions"]}
    for name in ("generate-system-locales", "initialize-codex-chatgpt"):
        assert actions[name]["status"] == initializer, actions
    assert actions["install-rust-toolchains"]["status"] == rust, actions
    for name in ("apply-system-hostname", "apply-system-sysctl", "networkmanager-00-reload",
                 "reload nftables.service", "apply-caddy-config"):
        assert actions[name]["status"] == "skipped_install" and actions[name]["sources"], actions
    units = {item["name"]: item for item in host["systemd_units"]}
    for unit in ("nftables.service", "NetworkManager.service", "caddy.service"):
        assert units[unit]["enablement_status"] == "on_boot", units
        assert units[unit]["running_status"] == "skipped_install", units

for stage in ("ordinary-plan", "ordinary-apply"):
    host = report(stage)
    assert not host["will_bind"] and not host["actions"], host
    assert all(change["change"] == "unchanged" for change in host["changes"]), host

actions = {item["name"]: item for item in report("ordinary-update")["actions"]}
assert set(actions) == {"apply-caddy-config"}, actions
PY

printf 'C2 native installation, retry, retained HOME and first boot passed\n'
