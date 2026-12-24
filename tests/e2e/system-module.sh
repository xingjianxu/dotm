#!/usr/bin/env bash
set -euo pipefail
source "$(dirname "$0")/original-fixture.sh"
umask 077

[[ $# == 1 && -f $1/current/ssh_config ]] || {
    echo 'Usage: system-module.sh /data/dotm/runs/<fresh-dual-run>' >&2
    exit 2
}
run=$1
config=$run/current/ssh_config
out=$(mktemp -d "$run/system-module.XXXXXXXX")
printf 'Evidence directory %s\n' "$out"

remote() { timeout 3m ssh -T -o BatchMode=yes -o ConnectTimeout=5 -F "$config" "$@"; }
root_guest() {
    local role=$1
    shift
    remote "admin-$role" "sudo -n $*"
}
record() {
    local expected=$1 label=$2 actual=0
    shift 2
    "$@" > "$out/$label.stdout" 2> "$out/$label.stderr" || actual=$?
    printf '%s\t%s\t%s\n' "$label" "$expected" "$actual" | tee -a "$out/status"
    if (( actual != expected )); then
        cat "$out/$label.stdout" "$out/$label.stderr" >&2
        return 1
    fi
}
workspace=$(remote admin-a 'mktemp -d /var/tmp/dotm-system.XXXXXXXX')
on_a() { remote admin-a "cd '$workspace' && $1"; }
dropin=/etc/sysctl.d/60-dotm-system.conf
override=/etc/sysctl.d/90-dotm-system-test.conf
target_only='! command -v git && ! findmnt -rn -t 9p,virtiofs'

record 0 a-version remote admin-a 'sha256sum /usr/bin/dotm && pacman -Q dotm systemd tzdata && uname -r && ruby --disable-gems -rerb -e "puts RUBY_VERSION"'
record 0 b-version remote admin-b "$target_only && sha256sum /usr/bin/dotm && pacman -Q dotm systemd tzdata && uname -r"
diff <(head -n 1 "$out/a-version.stdout") <(head -n 1 "$out/b-version.stdout")

on_a 'mkdir hosts'
for role in a b; do
    record 0 "$role-baseline" root_guest "$role" "bash -s -- '$dropin' '$override'" <<'GUEST'
set -euo pipefail
[[ ! -e $1 && ! -e $2 && ! -e /etc/hostname.bak && ! -e /etc/localtime.bak ]]
mkdir -m 0700 /var/tmp/dotm-system-before
cp -a /etc/hostname /etc/localtime /var/tmp/dotm-system-before/
sysctl -n vm.swappiness > /var/tmp/dotm-system-before/swappiness
sysctl -n vm.dirty_background_ratio > /var/tmp/dotm-system-before/background-ratio
printf 'preserve_hostname: true\n' > /etc/cloud/cloud.cfg.d/99-dotm-system-test.cfg
dotm config set host lab
GUEST
done
record 0 b-fixture root_guest b "bash -s -- '$override'" <<'GUEST'
set -euo pipefail
cp -L /etc/localtime /var/tmp/dotm-system-before/tzfile
rm /etc/localtime
install -m 0644 /var/tmp/dotm-system-before/tzfile /etc/localtime
printf 'vm.swappiness = 27\n' > "$1"
GUEST

build_bundle() {
    local label=$1 archive
    record 0 "$label-build" on_a 'dotm build --json --host lab'
    archive=$(python3 -c 'import json, sys; print(json.load(sys.stdin)["hosts"][0]["path"])' < "$out/$label-build.stdout")
    on_a "cat -- $(printf '%q' "$archive")" > "$out/$label.bundle"
}
frame() {
    local label=$1 plan=${2-} keep=${3-}
    python3 - "$out/$label-build.stdout" "$out/$label.bundle" "$plan" "$keep" > "$out/$label.frame" <<'PY'
import hashlib
import json
import sys
from pathlib import Path

build = json.loads(Path(sys.argv[1]).read_text())["hosts"][0]
bundle = Path(sys.argv[2]).read_bytes()
digest = hashlib.sha256(bundle).hexdigest()
assert build["sha256"] == digest, build
decisions = []
if sys.argv[3]:
    host, = json.loads(Path(sys.argv[3]).read_text())["hosts"]
    assert host["bundle_sha256"] == digest, host
    candidates = host["delete_candidates"]
    paths = {
        "withdrawal": {"/etc/hostname", "/etc/localtime", "/etc/sysctl.d/60-dotm-system.conf"},
        "baseline-withdrawal": {
            "/etc/locale.conf", "/etc/locale.gen", "/etc/vconsole.conf", "/etc/hosts",
            "/etc/modules-load.d/60-dotm-system.conf", "/etc/sysctl.d/60-dotm-system.conf",
        },
    }
    assert {entry["path"] for entry in candidates} == paths[Path(sys.argv[1]).name.removesuffix("-build.stdout")], candidates
    decisions = [
        dict(path=entry["path"], fingerprint=entry["fingerprint"],
             action="keep" if entry["path"] == sys.argv[4] else "delete")
        for entry in candidates
    ]
header = dict(frame_version=1, expect_sha256=digest, bundle_size=len(bundle), delete_decisions=decisions)
sys.stdout.buffer.write(json.dumps(header).encode() + b"\n" + bundle)
PY
}

record 0 b-link-permissions-fixture root_guest b 'bash -s' <<'GUEST'
set -euo pipefail
private=/var/tmp/dotm-system-before/private
install -d -m 0700 "$private"
install -d -m 0755 "$private/inner"
touch "$private/inner/referent"
GUEST
on_a 'cat > hosts/lab.rb' <<'RUBY'
for_user "runner" do
  symlink "/var/tmp/dotm-system-before/private/inner/alias", to: "referent",
    validate: ["/usr/bin/test", "-f", "%s"]
end
RUBY
build_bundle inaccessible-link
frame inaccessible-link
record 1 b-inaccessible-link root_guest b '/usr/bin/dotm __target --mode apply --json' < "$out/inaccessible-link.frame"
grep -qF 'symlink validation failed: cannot start: Permission denied' "$out/b-inaccessible-link.stdout"
record 0 b-no-published-link root_guest b 'test ! -L /var/tmp/dotm-system-before/private/inner/alias'

on_a 'cat > hosts/lab.rb' <<'RUBY'
use_module "system/base", timezone: "Dotm/Missing"
RUBY
build_bundle invalid-zone
frame invalid-zone
record 1 b-invalid-zone root_guest b '/usr/bin/dotm __target --mode apply --json' < "$out/invalid-zone.frame"
grep -qF 'symlink validation failed' "$out/b-invalid-zone.stdout"
record 0 b-original-zone root_guest b "bash -ec 'test ! -L /etc/localtime && test ! -e /etc/localtime.bak && cmp /etc/localtime /var/tmp/dotm-system-before/tzfile'"

write_config() {
    local swappiness=$1
    on_a 'cat > hosts/lab.rb' <<RUBY
use_module "system/base", hostname: "dotm-system-lab", timezone: "Asia/Shanghai",
  sysctl: { "vm.swappiness" => $swappiness },
  extra_config: "; optional kernel setting\nvm.dirty_background_ratio = 7\n-vm.dotm_optional_missing = 1"
RUBY
}
snapshot() {
    root_guest "$1" "bash -s -- '$dropin'" <<'GUEST'
set -euo pipefail
stat -c '%i %a %U:%G %N' /etc/hostname /etc/localtime
sha256sum /etc/hostname /etc/localtime
if [[ -e $1 ]]; then
    stat -c '%i %a %U:%G %N' "$1"
    sha256sum "$1"
fi
cat /proc/sys/kernel/hostname
sysctl -n vm.swappiness vm.dirty_background_ratio
GUEST
}
check_settings() {
    local payload
    payload=$(fixture_original_payload "$out/$1-apply.stdout" /etc/hostname)
    root_guest "$1" "bash -s -- '$dropin' '$2' '$payload'" <<'GUEST'
set -euo pipefail
[[ $(cat /proc/sys/kernel/hostname) == dotm-system-lab ]]
[[ $(hostnamectl --static hostname) == dotm-system-lab ]]
[[ $(sysctl -n vm.swappiness) == "$2" ]]
[[ $(sysctl -n vm.dirty_background_ratio) == 7 ]]
[[ $(readlink /etc/localtime) == /usr/share/zoneinfo/Asia/Shanghai ]]
[[ $(timedatectl show -p Timezone --value) == Asia/Shanghai ]]
[[ $(stat -c '%a:%U:%G' /etc/hostname "$1" | sort -u) == 644:root:root ]]
[[ $(stat -c '%U:%G' /etc/localtime) == root:root ]]
cmp "$3" /var/tmp/dotm-system-before/hostname
GUEST
}

write_config 10
build_bundle initial
frame initial
for role in a b; do
    record 0 "$role-before-plan" snapshot "$role"
done
record 0 a-plan on_a 'dotm plan --json'
record 0 b-plan root_guest b '/usr/bin/dotm __target --mode plan --json' < "$out/initial.frame"
for role in a b; do
    record 0 "$role-after-plan" snapshot "$role"
    cmp "$out/$role-before-plan.stdout" "$out/$role-after-plan.stdout"
done
record 0 a-apply on_a 'dotm apply --json'
record 0 b-apply root_guest b '/usr/bin/dotm __target --mode apply --json' < "$out/initial.frame"
python3 - "$out/initial-build.stdout" "$out/a-apply.stdout" "$out/b-apply.stdout" <<'PY'
import json
import sys
from pathlib import Path

read = lambda path: json.loads(Path(path).read_text())
expected = read(sys.argv[1])["hosts"][0]["sha256"]
for report in sys.argv[2:]:
    host, = read(report)["hosts"]
    assert host["bundle_sha256"] == expected, host
PY
record 0 a-runtime check_settings a 10
record 0 b-runtime check_settings b 27
payload=$(fixture_original_payload "$out/b-apply.stdout" /etc/localtime)
record 0 b-timezone-backup root_guest b "cmp '$payload' /var/tmp/dotm-system-before/tzfile"
for role in a b; do
    record 0 "$role-unset-preset" root_guest "$role" 'dotm config unset host'
    record 0 "$role-before-repeat" snapshot "$role"
done
record 0 a-repeat on_a 'dotm apply --json'
record 0 b-repeat root_guest b '/usr/bin/dotm __target --mode apply --json' < "$out/initial.frame"
for role in a b; do
    record 0 "$role-after-repeat" snapshot "$role"
    cmp "$out/$role-before-repeat.stdout" "$out/$role-after-repeat.stdout"
done
python3 - "$out/a-repeat.stdout" "$out/b-repeat.stdout" <<'PY'
import json
import sys
for filename in sys.argv[1:]:
    with open(filename) as stream:
        host, = json.load(stream)["hosts"]
        assert len(host["changes"]) == 3, host
        assert all(item["change"] == "unchanged" and not item["diff"] for item in host["changes"]), host
        assert not host["actions"], host
PY

record 0 b-directory-override root_guest b "bash -s -- '$override'" <<'GUEST'
set -euo pipefail
value=$(sysctl -n net.ipv4.conf.all.log_martians)
printf 'net.ipv4.conf.all.log_martians = %s\n' "$((1 - value))" >> "$1"
GUEST
record 0 b-before-directory-key root_guest b 'sysctl -n net.ipv4.conf.all.log_martians'
on_a 'cat > hosts/lab.rb' <<'RUBY'
use_module "system/base", hostname: "dotm-system-lab", timezone: "Asia/Shanghai",
  sysctl: { "net.ipv4.conf" => 1 }
RUBY
build_bundle directory-key
frame directory-key
record 1 b-directory-key-rejected root_guest b '/usr/bin/dotm __target --mode apply --json' < "$out/directory-key.frame"
grep -qF 'found directory /proc/sys/net/ipv4/conf' "$out/b-directory-key-rejected.stdout"
record 0 b-after-directory-key root_guest b 'sysctl -n net.ipv4.conf.all.log_martians'
cmp "$out/b-before-directory-key.stdout" "$out/b-after-directory-key.stdout"

write_config 11
build_bundle retry
frame retry
record 0 b-invalid-value root_guest b "bash -c 'echo vm.swappiness = invalid > $override'"
record 1 b-sysctl-failed root_guest b '/usr/bin/dotm __target --mode apply --json' < "$out/retry.frame"
record 0 b-retry-plan root_guest b '/usr/bin/dotm __target --mode plan --json' < "$out/retry.frame"
grep -qF 'apply-system-sysctl' "$out/b-retry-plan.stdout"
record 0 b-before-retry root_guest b "stat -c %i '$dropin'"
record 0 b-correct-value root_guest b "bash -c 'echo vm.swappiness = 29 > $override'"
record 0 b-retried root_guest b '/usr/bin/dotm __target --mode apply --json' < "$out/retry.frame"
record 0 b-after-retry root_guest b "stat -c %i '$dropin'"
cmp "$out/b-before-retry.stdout" "$out/b-after-retry.stdout"
record 0 b-runtime-retry check_settings b 29

reboot() {
    local role=$1 boot_id current deadline=$((SECONDS + 120))
    boot_id=$(remote "admin-$role" 'cat /proc/sys/kernel/random/boot_id')
    remote "admin-$role" 'sudo -n systemctl --no-block reboot'
    while (( SECONDS < deadline )); do
        if current=$(remote "admin-$role" 'cat /proc/sys/kernel/random/boot_id && sudo -n cloud-init status --wait >/dev/null') &&
            [[ $current != "$boot_id" ]]; then
            printf '%s → %s\n' "$boot_id" "$current"
            return 0
        fi
        sleep 2
    done
    return 1
}
for role in a b; do
    record 0 "$role-reboot" reboot "$role"
done
record 0 a-persistent check_settings a 10
record 0 b-persistent check_settings b 29

on_a 'echo "# Withdraw builtin/system" > hosts/lab.rb'
build_bundle withdrawal
for role in a b; do
    frame withdrawal
    record 0 "$role-withdrawal-preview" root_guest "$role" '/usr/bin/dotm __target --mode plan --json' < "$out/withdrawal.frame"
    keep=
    if [[ $role == a ]]; then keep=/etc/localtime; fi
    frame withdrawal "$out/$role-withdrawal-preview.stdout" "$keep"
    record 0 "$role-withdraw" root_guest "$role" '/usr/bin/dotm __target --mode apply --json' < "$out/withdrawal.frame"
    payload=$(fixture_original_payload "$out/$role-apply.stdout" /etc/hostname)
    record 0 "$role-restore" root_guest "$role" "bash -s -- '$dropin' '$override' '$keep' '$payload'" <<'GUEST'
set -euo pipefail
[[ ! -e /etc/hostname && ! -e $1 ]]
if [[ -n $3 ]]; then
    [[ $(readlink /etc/localtime) == /usr/share/zoneinfo/Asia/Shanghai ]]
    rm /etc/localtime
else
    [[ ! -e /etc/localtime && ! -L /etc/localtime ]]
fi
install -m 0644 "$4" /etc/hostname
cp -a /var/tmp/dotm-system-before/localtime /etc/localtime
rm -f -- "$2"
hostnamectl --transient hostname ""
[[ $(cat /proc/sys/kernel/hostname) == "$(cat /var/tmp/dotm-system-before/hostname)" ]]
for key in swappiness background-ratio; do
    value=$(cat "/var/tmp/dotm-system-before/$key")
    case $key in
        swappiness) name=vm.swappiness ;;
        background-ratio) name=vm.dirty_background_ratio ;;
    esac
    sysctl -w "$name=$value"
    [[ $(sysctl -n "$name") == "$value" ]]
done
[[ $(readlink /etc/localtime) == "$(readlink /var/tmp/dotm-system-before/localtime)" ]]
GUEST
done

for role in a b; do
    record 0 "$role-baseline-fixture" root_guest "$role" 'bash -s' <<'GUEST'
set -euo pipefail
printf 'manage_etc_hosts: false\n' > /etc/cloud/cloud.cfg.d/99-dotm-system-hosts-test.cfg
printf '192.0.2.15 old-dotm-entry.lab\n' >> /etc/hosts
cp -a /etc/{locale.conf,locale.gen,vconsole.conf,hosts} /var/tmp/dotm-system-before/
test ! -d /sys/module/dummy
test ! -e /etc/modules-load.d/60-dotm-system.conf
GUEST
done
record 0 b-vga root_guest b 'test -c /dev/tty1'

on_a 'cat > hosts/lab.rb' <<'RUBY'
use_module "system/base", locale: {lang: "qq_ZZ.UTF-8"}
RUBY
build_bundle unavailable-locale
frame unavailable-locale
record 1 b-unavailable-locale root_guest b '/usr/bin/dotm __target --mode apply --json' < "$out/unavailable-locale.frame"
grep -qF 'Locale is unavailable' "$out/b-unavailable-locale.stdout"
record 0 b-original-locale root_guest b 'cmp /etc/locale.conf /var/tmp/dotm-system-before/locale.conf && test ! -e /etc/locale.conf.bak'

on_a 'cat > hosts/lab.rb' <<'RUBY'
use_module "system/base", vconsole: {font: "README.eurlatgr"}
RUBY
build_bundle unavailable-font
frame unavailable-font
record 1 b-unavailable-font root_guest b '/usr/bin/dotm __target --mode apply --json' < "$out/unavailable-font.frame"
grep -qF 'Invalid PSF console font' "$out/b-unavailable-font.stdout"
record 0 b-original-console root_guest b 'cmp /etc/vconsole.conf /var/tmp/dotm-system-before/vconsole.conf && test ! -e /etc/vconsole.conf.bak'

record 0 b-install-font-fixture root_guest b 'bash -s' <<'GUEST'
set -euo pipefail
cd /usr/share/kbd/consolefonts
cp eurlatgr.psfu.gz dotm-font-priority.psf.gz
printf 'invalid font contents\n' | gzip -c > dotm-font-priority.psfu.gz
GUEST
on_a 'cat > hosts/lab.rb' <<'RUBY'
use_module "system/base", vconsole: {font: "dotm-font-priority"}
RUBY
build_bundle invalid-priority-font
frame invalid-priority-font
record 1 b-invalid-priority-font root_guest b '/usr/bin/dotm __target --mode apply --json' < "$out/invalid-priority-font.frame"
grep -qF 'Invalid PSF console font' "$out/b-invalid-priority-font.stdout"
record 0 b-remove-font-fixture root_guest b 'bash -s' <<'GUEST'
set -euo pipefail
cd /usr/share/kbd/consolefonts
rm dotm-font-priority.psf.gz dotm-font-priority.psfu.gz
cmp /etc/vconsole.conf /var/tmp/dotm-system-before/vconsole.conf
test ! -e /etc/vconsole.conf.bak
GUEST

write_baseline_config() {
    local other_locale=${1-}
    on_a 'cat > hosts/lab.rb' <<RUBY
use_module "system/base",
  locale: {lang: "de_DE.UTF-8", lc_time: "en_US.UTF-8"},
  locale_gen: ["de_DE.UTF-8", "en_US.UTF-8"$other_locale],
  vconsole: {keymap: "de-latin1", font: "eurlatgr"},
  hosts: {"192.0.2.55" => {name: "repo.lab", aliases: "repo"},
          "2001:db8::55" => {name: "repo.lab", aliases: "repo"}},
  kernel_modules: "dummy"
RUBY
}
write_baseline_config
build_bundle baseline
frame baseline
for role in a b; do
    record 0 "$role-baseline-before-plan" root_guest "$role" 'sha256sum /etc/{locale.conf,locale.gen,vconsole.conf,hosts} /usr/lib/locale/locale-archive'
    record 0 "$role-baseline-plan" root_guest "$role" '/usr/bin/dotm __target --mode plan --json' < "$out/baseline.frame"
    grep -qF old-dotm-entry.lab "$out/$role-baseline-plan.stdout"
    grep -qF repo.lab "$out/$role-baseline-plan.stdout"
    record 0 "$role-baseline-after-plan" root_guest "$role" 'sha256sum /etc/{locale.conf,locale.gen,vconsole.conf,hosts} /usr/lib/locale/locale-archive'
    cmp "$out/$role-baseline-before-plan.stdout" "$out/$role-baseline-after-plan.stdout"
    record 0 "$role-baseline-apply" root_guest "$role" '/usr/bin/dotm __target --mode apply --json' < "$out/baseline.frame"
    for file in locale.conf locale.gen vconsole.conf hosts; do
        payload=$(fixture_original_payload "$out/$role-baseline-apply.stdout" "/etc/$file")
        root_guest "$role" "cmp '$payload' '/var/tmp/dotm-system-before/$file'"
    done
    record 0 "$role-baseline-runtime" root_guest "$role" 'bash -s' <<'GUEST'
set -euo pipefail
locale -a | grep -qx de_DE.utf8
env -u LANG -u LC_TIME sudo -n -iu runner env | grep -Fx LANG=de_DE.UTF-8
getent -s files hosts 192.0.2.55 | grep -wF repo.lab
getent -s files hosts 2001:db8::55 | grep -wF repo.lab
if getent -s files hosts old-dotm-entry.lab; then
    printf 'Old hosts entry remains after takeover\n' >&2
    exit 1
fi
test ! -d /sys/module/dummy
GUEST
    record 0 "$role-baseline-repeat" root_guest "$role" '/usr/bin/dotm __target --mode apply --json' < "$out/baseline.frame"
done
python3 - "$out/baseline-build.stdout" "$out/a-baseline-repeat.stdout" "$out/b-baseline-repeat.stdout" <<'PY'
import json
import sys
from pathlib import Path

read = lambda name: json.loads(Path(name).read_text())
for path in sys.argv[2:]:
    host, = read(path)["hosts"]
    assert host["bundle_sha256"] == read(sys.argv[1])["hosts"][0]["sha256"], host
    assert len(host["changes"]) == 6, host
    assert all(item["change"] == "unchanged" and not item["diff"] for item in host["changes"]), host
    assert not host["actions"], host
PY
check_tty() {
    root_guest b 'bash -s' <<'GUEST'
set -euo pipefail
systemctl is-active systemd-vconsole-setup.service
dumpkeys --console=/dev/tty1 --keys-only | grep -E '^keycode +21 += +\+?z( |$)'
fonts=$(mktemp -d)
trap 'rm -rf -- "$fonts"' EXIT
setfont -C /dev/tty1 -o "$fonts/live"
gzip -dc /usr/share/kbd/consolefonts/eurlatgr.psfu.gz > "$fonts/expected"
psfstriptable "$fonts/live" "$fonts/live-glyphs"
psfstriptable "$fonts/expected" "$fonts/expected-glyphs"
cmp "$fonts/live-glyphs" "$fonts/expected-glyphs"
GUEST
}
record 0 b-vconsole-live check_tty

write_baseline_config ', "qq_ZZ.UTF-8"'
build_bundle locale-retry
frame locale-retry
record 0 b-before-locale-gen-failure root_guest b 'sha256sum /usr/lib/locale/locale-archive'
record 0 b-broken-locale-source root_guest b 'bash -s' <<'GUEST'
set -euo pipefail
install -d /usr/local/share/i18n/locales
printf 'invalid test source\n' > /usr/local/share/i18n/locales/qq_ZZ
GUEST
record 1 b-locale-gen-rejected root_guest b '/usr/bin/dotm __target --mode apply --json' < "$out/locale-retry.frame"
grep -qF 'locale-gen reported a failed or missing localedef invocation' "$out/b-locale-gen-rejected.stdout"
record 0 b-after-locale-gen-failure root_guest b 'sha256sum /usr/lib/locale/locale-archive'
cmp "$out/b-before-locale-gen-failure.stdout" "$out/b-after-locale-gen-failure.stdout"
record 0 b-locale-gen-retry-plan root_guest b '/usr/bin/dotm __target --mode plan --json' < "$out/locale-retry.frame"
grep -qF generate-system-locales "$out/b-locale-gen-retry-plan.stdout"
record 0 b-repair-locale-source root_guest b 'cp /usr/share/i18n/locales/de_DE /usr/local/share/i18n/locales/qq_ZZ'
record 0 b-retry-locale-gen root_guest b '/usr/bin/dotm __target --mode apply --json' < "$out/locale-retry.frame"
record 0 b-generated-retried-locale root_guest b 'locale -a | grep -Fx qq_ZZ.utf8'

for role in a b; do
    record 0 "$role-baseline-reboot" reboot "$role"
    record 0 "$role-boot-module" root_guest "$role" 'test -d /sys/module/dummy'
done
record 0 b-vconsole-after-reboot check_tty

on_a 'echo "# Withdraw system baseline" > hosts/lab.rb'
build_bundle baseline-withdrawal
for role in a b; do
    frame baseline-withdrawal
    record 0 "$role-baseline-withdraw-plan" root_guest "$role" '/usr/bin/dotm __target --mode plan --json' < "$out/baseline-withdrawal.frame"
    frame baseline-withdrawal "$out/$role-baseline-withdraw-plan.stdout"
    record 0 "$role-baseline-withdraw" root_guest "$role" '/usr/bin/dotm __target --mode apply --json' < "$out/baseline-withdrawal.frame"
    for file in locale.conf locale.gen vconsole.conf hosts; do
        payload=$(fixture_original_payload "$out/$role-baseline-apply.stdout" "/etc/$file")
        root_guest "$role" "bash -ec 'test ! -e /etc/$file; install -m 0644 $payload /etc/$file'"
    done
    record 0 "$role-baseline-restore" root_guest "$role" 'bash -s' <<'GUEST'
set -euo pipefail
test ! -e /etc/modules-load.d/60-dotm-system.conf
test ! -e /etc/sysctl.d/60-dotm-system.conf
test -d /sys/module/dummy
locale-gen
locale -a | grep -Fx en_US.utf8
if locale -a | grep -Fx qq_ZZ.utf8; then
    printf 'Previously managed locale remains after regenerating the restored list\n' >&2
    exit 1
fi
getent -s files hosts old-dotm-entry.lab
systemctl restart systemd-vconsole-setup.service
GUEST
    record 0 "$role-withdrawal-reboot" reboot "$role"
    record 0 "$role-module-withdrawn" root_guest "$role" 'test ! -d /sys/module/dummy'
done
record 0 b-target-only remote admin-b "$target_only"
printf 'System module acceptance passed. Evidence directory %s\n' "$out"
