#!/usr/bin/env bash
set -euo pipefail

[[ $# == 3 && -f $1/current/ssh_config && -f $2 && -f $3 ]] || {
    echo 'Usage: packages.sh /data/dotm/runs/<fresh-dual-run> <arch-package> <pre-package-support-arch-package>' >&2
    exit 2
}
run=$1
package=$2
previous=$3
config=$run/current/ssh_config
out=$run/package-acceptance
mkdir "$out"
remote() { ssh -T -F "$config" "$@"; }
root_a() { remote admin-a "cd '$repo' && sudo -n $1"; }
on_a() { remote a "cd '$repo' && $1"; }
result() {
    local expected=$1 label=$2 actual=0
    shift 2
    "$@" > "$out/$label.stdout" 2> "$out/$label.stderr" || actual=$?
    printf '%s\t%s\t%s\n' "$label" "$expected" "$actual" >> "$out/exits.tsv"
    if [[ $actual != "$expected" ]]; then
        cat "$out/$label.stdout" "$out/$label.stderr" >&2
        printf 'Expected exit %s for %s, got %s\n' "$expected" "$label" "$actual" >&2
        return 1
    fi
}
package_plan() {
    python3 - "$out/$1.stdout" "$2" "$3" "${4:-}" <<'PY'
import json, sys
with open(sys.argv[1]) as stream:
    host = json.load(stream)['hosts'][0]
expected = {'official': [p for p in sys.argv[2].split() if p],
            'aur': [p for p in sys.argv[3].split() if p]}
if sys.argv[4]:
    expected['aur_user'] = sys.argv[4]
if expected['official'] or expected['aur']:
    assert {k: v for k, v in host['packages'].items() if k != 'aur_authorization'} == expected, host
else:
    assert 'packages' not in host, host
PY
}
write_machine() { remote admin-a 'sudo -n install -d -m755 /etc/dotm && sudo -n tee /etc/dotm/config.toml >/dev/null'; }
aur_rules() { remote admin-a 'sudo -n tee /etc/sudoers.d/dotm-issue14-aur >/dev/null && sudo -n chmod 0440 /etc/sudoers.d/dotm-issue14-aur && sudo -n visudo -cf /etc/sudoers.d/dotm-issue14-aur'; }
admin_a() { remote admin-a "sudo -n $1"; }
db_sha() { remote "admin-$1" 'sudo -n sha256sum /var/lib/dotm/state.db'; }
cleanup() {
    # shellcheck disable=SC2016
    remote admin-a 'if test -f ~/dotm-issue14-mirrorlist; then sudo -n install -m644 ~/dotm-issue14-mirrorlist /etc/pacman.d/mirrorlist; fi
        if test -f ~/dotm-issue14-http.pid; then kill "$(cat ~/dotm-issue14-http.pid)" 2>/dev/null || true; fi
        if sudo -n test -f /usr/bin/paru.issue14-parked; then sudo -n mv /usr/bin/paru.issue14-parked /usr/bin/paru; fi
        sudo -n rm -f /etc/sudoers.d/zz-dotm-issue14-no-dotm' || true
}
trap cleanup EXIT
sha256sum "$package" "$previous" > "$out/package.sha256"
for guest in a b; do
    scp -q -F "$config" "$package" "admin-$guest:issue14-dotm.pkg.tar.zst"
    remote "admin-$guest" 'pacman --version; cat /etc/pacman.d/mirrorlist' > "$out/environment-$guest"
done
scp -q -F "$config" "$previous" admin-b:issue14-old-dotm.pkg.tar.zst
scp -q -F "$config" "$previous" a:issue14-old-dotm.pkg.tar.zst
result 0 install-new-a admin_a 'pacman -U --noconfirm /home/labadmin/issue14-dotm.pkg.tar.zst'
result 0 install-old-b remote admin-b 'sudo -n pacman -U --noconfirm ~/issue14-old-dotm.pkg.tar.zst'
remote a 'paru --version; makepkg --version | head -2; pacman -Q base-devel' >> "$out/environment-a"
remote b '! command -v ruby && ! command -v paru' > "$out/pure-b-before"
admin_a 'usermod -aG dotm runner'
remote admin-a 'id dotm-aur-build >/dev/null 2>&1 || sudo -n useradd --create-home --home-dir /srv/dotm-aur-build --shell /bin/bash dotm-aur-build'
write_machine <<'TOML'
host = "lab"
TOML
repo=$(remote a 'mktemp -d /var/tmp/dotm-packages.XXXXXXXX')
on_a 'chmod 0755 .'
on_a 'mkdir hosts features; cat > hosts/lab.rb' <<'RUBY'
default_user 'alice'
use_feature 'common'
for_user 'runner' do
  use_feature 'repeat'
end
RUBY
on_a 'cat > features/common.rb' <<'RUBY'
packages 'sh', 'awk', 'xorg-fonts', 'xorg-font-util'
aur_packages 'hello'
RUBY
on_a 'cat > features/repeat.rb' <<'RUBY'
packages 'xorg-fonts', 'awk'
aur_packages 'hello'
RUBY
on_a 'bsdtar -xOf ~/issue14-old-dotm.pkg.tar.zst usr/bin/dotm > old-dotm; chmod 0755 old-dotm'
result 0 legacy-cache on_a './old-dotm build --host lab'
result 0 rebuilt-cache on_a '/usr/bin/dotm build --host lab'
python3 - "$out/legacy-cache.stdout" "$out/rebuilt-cache.stdout" <<'PY'
import json, sys
with open(sys.argv[1]) as old, open(sys.argv[2]) as new:
    assert json.load(old)['sha256'] != json.load(new)['sha256']
PY
before_b=$(db_sha b)
result 4 old-receiver on_a '/usr/bin/dotm apply --host lab --sudo --json'
grep -F 'unsupported manifest format version 2' "$out/old-receiver.stderr"
[[ $(db_sha b) == "$before_b" ]]
remote b '! pacman -Q xorg-font-util'
result 0 install-new-b remote admin-b 'sudo -n pacman -U --noconfirm ~/issue14-dotm.pkg.tar.zst'
for guest in a b; do
    remote "$guest" 'sha256sum /usr/bin/dotm' > "$out/elf-$guest.sha256"
done
cmp "$out/elf-a.sha256" "$out/elf-b.sha256"
before_b=$(db_sha b)
result 3 remote-no-paru on_a '/usr/bin/dotm apply --host lab --sudo --json'
grep -F '/usr/bin/paru' "$out/remote-no-paru.stderr"
[[ $(db_sha b) == "$before_b" ]]
remote b '! pacman -Q xorg-font-util'
admin_a 'pacman -S --needed --noconfirm -- xorg-fonts-encodings'
on_a 'mkdir -p local-package; cat > local-package/PKGBUILD' <<'PKGBUILD'
pkgname=dotm-issue14-foreign
pkgver=1
pkgrel=1
pkgdesc='Exercise a locally installed provider that is not a group member'
arch=('any')
license=('MIT')
provides=('xorg-font-util')
package() {
    install -Dm644 /dev/null "$pkgdir/usr/share/dotm-issue14-foreign"
}
PKGBUILD
result 0 build-foreign-provider on_a 'cd local-package && makepkg --force --noconfirm'
result 0 install-foreign-provider root_a 'pacman -U --noconfirm local-package/dotm-issue14-foreign-1-1-any.pkg.tar.zst'
remote a 'pacman -T -- sh awk xorg-font-util && pacman -Qm dotm-issue14-foreign && ! pacman -Qq | grep -Fxq xorg-font-util' > "$out/foreign-provider"
on_a 'printf "aur_packages '\''dotm-issue14-foreign'\''\n" >> features/repeat.rb'
remote a 'pacman -T -- sh awk && ! pacman -Qq | grep -Fxq xorg-font-util && ! pacman -Q hello'
root_a 'cp /var/log/pacman.log /var/tmp/dotm-issue14-pacman-before'
before_a=$(db_sha a)
aur_rules <<'SUDOERS'
alice ALL=(root) NOPASSWD: /usr/bin/true
SUDOERS
result 3 no-pacman-permission root_a '/usr/bin/dotm apply --json'
package_plan no-pacman-permission 'xorg-font-util' hello alice
grep -F 'lacks non-interactive sudo permission' "$out/no-pacman-permission.stderr"
[[ $(db_sha a) == "$before_a" ]]
admin_a 'cmp /var/log/pacman.log /var/tmp/dotm-issue14-pacman-before'
aur_rules <<'SUDOERS'
alice ALL=(root) NOPASSWD: /usr/bin/true
alice ALL=(root) PASSWD: /usr/bin/pacman
SUDOERS
result 3 denied-build-account root_a '/usr/bin/dotm apply --json'
package_plan denied-build-account 'xorg-font-util' hello alice
grep -F 'lacks non-interactive sudo permission' "$out/denied-build-account.stderr"
[[ $(db_sha a) == "$before_a" ]]
remote a '! pacman -Qq | grep -Fxq xorg-font-util'
aur_rules <<'SUDOERS'
Defaults:alice,dotm-aur-build logfile="/var/log/dotm-issue14-aur-sudo.log", loglinelen=0
alice ALL=(root) NOPASSWD: /usr/bin/pacman
dotm-aur-build ALL=(root) NOPASSWD: /usr/bin/pacman
SUDOERS
result 0 default-build-account root_a '/usr/bin/dotm plan --json'
package_plan default-build-account 'xorg-font-util' hello alice
write_machine <<'TOML'
host = "lab"
aur_user = "dotm-aur-build"
TOML
result 0 explicit-build-account root_a '/usr/bin/dotm plan --json'
package_plan explicit-build-account 'xorg-font-util' hello dotm-aur-build
result 0 explicit-build-account-text root_a '/usr/bin/dotm plan'
grep -E 'xorg-font-util[[:space:]]+official' "$out/explicit-build-account-text.stdout"
grep -E 'hello[[:space:]]+AUR' "$out/explicit-build-account-text.stdout"
grep -F 'Install AUR packages with paru as dotm-aur-build' "$out/explicit-build-account-text.stdout"
admin_a 'cmp /var/log/pacman.log /var/tmp/dotm-issue14-pacman-before'
admin_a 'mv /usr/bin/paru /usr/bin/paru.issue14-parked'
result 3 missing-paru root_a '/usr/bin/dotm apply --json'
grep -F '/usr/bin/paru' "$out/missing-paru.stderr"
admin_a 'mv /usr/bin/paru.issue14-parked /usr/bin/paru'
write_machine <<'TOML'
host = "lab"
aur_user = "dotm-absent-build-account"
TOML
result 3 invalid-build-account root_a '/usr/bin/dotm apply --json'
grep -F 'non-root build account' "$out/invalid-build-account.stderr"
[[ $(db_sha a) == "$before_a" ]]
remote a '! pacman -Qq | grep -Fxq xorg-font-util'
write_machine <<'TOML'
host = "lab"
aur_user = "dotm-aur-build"
TOML
on_a 'cp hosts/lab.rb hosts/lab.saved; printf "aur_packages '\''hello'\''\n" > hosts/lab.rb'
aur_rules <<'SUDOERS'
Defaults:dotm-aur-build logfile="/var/log/dotm-issue14-aur-sudo.log", loglinelen=0
dotm-aur-build ALL=(root) NOPASSWD: /usr/bin/pacman --upgrade --noconfirm --noconfirm -- /srv/dotm-aur-build/.cache/paru/clone/hello/hello-0-1-x86_64.pkg.tar.zst
dotm-aur-build ALL=(root) NOPASSWD: /usr/bin/pacman --database --noconfirm --asexplicit -- hello
SUDOERS
result 0 conditional-authorization root_a '/usr/bin/dotm plan --json'
grep -F 'checked_at_install' "$out/conditional-authorization.stdout"
result 1 fake-archive-rule root_a '/usr/bin/dotm apply --json'
grep -Ei 'not allowed to execute|sudo: a password is required' "$out/fake-archive-rule.stderr"
remote a '! pacman -Q hello'
hello_archive=$(admin_a 'find /srv/dotm-aur-build/.cache/paru/clone/hello -maxdepth 1 -type f -name "hello-*.pkg.tar.zst" ! -name "hello-debug-*.pkg.tar.zst"')
[[ $hello_archive =~ ^/srv/dotm-aur-build/\.cache/paru/clone/hello/hello-[[:alnum:].+_-]+\.pkg\.tar\.zst$ ]]
aur_rules <<SUDOERS
Defaults:dotm-aur-build logfile="/var/log/dotm-issue14-aur-sudo.log", loglinelen=0
dotm-aur-build ALL=(root) NOPASSWD: /usr/bin/pacman --upgrade --noconfirm --noconfirm -- $hello_archive
dotm-aur-build ALL=(root) NOPASSWD: /usr/bin/pacman --database --noconfirm --asexplicit -- hello
SUDOERS
on_a 'mv hosts/lab.saved hosts/lab.rb'
result 0 exact-archive-rule root_a '/usr/bin/dotm plan --json'
grep -F 'checked_at_install' "$out/exact-archive-rule.stdout"
result 0 install-official-and-aur root_a '/usr/bin/dotm apply --json'
package_plan install-official-and-aur 'xorg-font-util' hello dotm-aur-build
remote admin-a 'pacman -Q xorg-fonts-encodings xorg-font-util hello; pacman -Qm hello; hello; sudo -n stat -c "%U:%G %n" /srv/dotm-aur-build/.cache/paru/clone/hello/PKGBUILD' > "$out/installed-a"
grep -F 'dotm-aur-build:dotm-aur-build /srv/dotm-aur-build/' "$out/installed-a"
remote admin-a 'sudo -n diff -u /var/tmp/dotm-issue14-pacman-before /var/log/pacman.log || test "$?" = 1' > "$out/pacman-a.diff"
python3 - "$out/pacman-a.diff" <<'PY'
from pathlib import Path
import sys
added = [l for l in Path(sys.argv[1]).read_text().splitlines() if l.startswith('+[')]
installed = [l for l in added if '[ALPM] installed ' in l]
assert len(installed) == 2, installed
assert 'xorg-font-util ' in installed[0] and 'hello ' in installed[1], installed
assert all(' -Sy' not in l and '--refresh' not in l and '--sysupgrade' not in l for l in added), added
PY
admin_a 'cat /var/log/dotm-issue14-aur-sudo.log' > "$out/aur-build-sudo.log"
admin_a 'cp /var/log/pacman.log /var/tmp/dotm-issue14-pacman-before'
remote admin-a 'sudo -n tee /etc/sudoers.d/zz-dotm-issue14-no-dotm >/dev/null && sudo -n chmod 0440 /etc/sudoers.d/zz-dotm-issue14-no-dotm' <<'SUDOERS'
runner ALL=(root) !/usr/bin/dotm
SUDOERS
result 0 populated-without-privilege on_a '/usr/bin/dotm apply --json'
package_plan populated-without-privilege '' ''
if grep -F 'sudo needed' "$out/populated-without-privilege.stderr"; then exit 1; fi
admin_a 'cmp /var/log/pacman.log /var/tmp/dotm-issue14-pacman-before'
on_a 'cat > features/common.rb' <<'RUBY'
packages 'sh', 'awk', 'xorg-fonts', 'xorg-font-util'
RUBY
on_a 'cat > features/repeat.rb' <<'RUBY'
packages 'xorg-fonts', 'awk'
RUBY
result 0 remote-preview on_a '/usr/bin/dotm plan --host lab --json'
package_plan remote-preview 'xorg-font-util xorg-fonts-encodings' ''
result 0 remote-install on_a '/usr/bin/dotm apply --host lab --sudo --json'
package_plan remote-install 'xorg-font-util xorg-fonts-encodings' ''
result 0 remote-repeat on_a '/usr/bin/dotm apply --host lab --sudo --json'
package_plan remote-repeat '' ''
remote b '! command -v ruby && ! command -v paru && pacman -Q xorg-fonts-encodings xorg-font-util' > "$out/pure-b-after"
on_a 'printf "# withdrawn\n" > hosts/lab.rb'
result 0 withdrawn on_a '/usr/bin/dotm apply --json'
package_plan withdrawn '' ''
remote a 'pacman -Q hello xorg-font-util'
on_a 'printf "packages '\''tree'\''\n" > hosts/lab.rb'
remote admin-a 'cp /etc/pacman.d/mirrorlist ~/dotm-issue14-mirrorlist; mkdir ~/dotm-issue14-empty
    nohup python3 -m http.server 18414 --bind 127.0.0.1 --directory ~/dotm-issue14-empty > ~/dotm-issue14-http.log 2>&1 < /dev/null &
    echo "$!" > ~/dotm-issue14-http.pid'
remote admin-a 'for _ in {1..20}; do if curl --silent --head http://127.0.0.1:18414/ >/dev/null; then exit 0; fi; sleep 0.2; done; exit 1'
remote admin-a 'printf "Server = http://127.0.0.1:18414\n" | sudo -n tee /etc/pacman.d/mirrorlist >/dev/null'
last_success() { admin_a "sqlite3 -readonly /var/lib/dotm/state.db 'SELECT run_id FROM last_success'"; }
last=$(last_success)
result 1 stale-index root_a '/usr/bin/dotm apply --json'
grep -F '404' "$out/stale-index.stderr"
grep -F 'pacman -Syu' "$out/stale-index.stderr"
[[ $(last_success) == "$last" ]]
remote a '! pacman -Q tree'
remote admin-a 'cat ~/dotm-issue14-http.log' > "$out/stale-index-http.log"
admin_a 'cat /var/log/pacman.log' > "$out/pacman-a.log"
remote admin-b 'sudo -n cat /var/log/pacman.log' > "$out/pacman-b.log"
printf 'Verified official groups, provides, AUR installation and rejection, package withdrawal, and stale index on live Arch A/B.\n'
