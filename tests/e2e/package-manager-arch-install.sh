#!/usr/bin/env bash
set -euo pipefail
umask 077

# B needs current official sync databases, the Arch keyring and no archlinuxcn setup.
# with-aur also needs base-devel, git, and runner authorized to run pacman via sudo.
[[ ($# == 1 || ($# == 2 && $2 == with-aur)) && -f $1/current/ssh_config ]] || {
    echo 'Usage: package-manager-arch-install.sh /data/dotm/runs/<fresh-dual-run> [with-aur]' >&2
    exit 2
}
config=$1/current/ssh_config
aur='[]'
if [[ ${2:-} == with-aur ]]; then
    aur='["hello"]'
fi
out=$(mktemp -d "$1/package-manager-arch-install.XXXXXXXX")
printf 'Evidence directory %s\n' "$out"

remote() { timeout 5m ssh -T -o BatchMode=yes -o ConnectTimeout=5 -F "$config" "$@"; }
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

guest_version() {
    remote "$1" 'pacman -Q dotm &&
        sha256sum /usr/bin/dotm /usr/share/dotm/builtin/modules/package-manager/arch/module.rb &&
        pacman -Q pacman && uname -r'
}
record 0 a-version guest_version a
record 0 a-ruby remote a 'ruby --disable-gems -rerb -e "puts RUBY_VERSION"'
grep -Eq '^3\.4\.' "$out/a-ruby.stdout"
record 0 b-version guest_version b
diff <(head -n 3 "$out/a-version.stdout") <(head -n 3 "$out/b-version.stdout")

workspace=$(remote a 'mktemp -d /var/tmp/dotm-package-manager-install.XXXXXXXX')
on_a() { remote a "cd '$workspace' && $1"; }
target_only() { remote b "! command -v ruby && test ! -e '$workspace' && ! findmnt -rn -t 9p,virtiofs"; }
without_paru() {
    remote b '! pacman -Q paru 2>/dev/null && ! pacman -Q archlinuxcn-keyring 2>/dev/null &&
        ! command -v paru &&
        test ! -e /etc/paru.conf && test ! -e /etc/paru.conf.bak &&
        test ! -e /var/lib/pacman/sync/archlinuxcn.db'
}
official_databases() {
    remote b 'sha256sum /var/lib/pacman/sync/{core,extra}.db &&
        stat -c "%n %Y %i" /var/lib/pacman/sync/{core,extra}.db'
}
pacman_state() {
    remote admin-b 'sudo -n sha256sum /etc/pacman.conf /var/log/pacman.log'
}
append_aur_request() {
    if [[ $aur != '[]' ]]; then
        on_a 'cat >> hosts/lab.rb' <<'RUBY'
aur_packages "hello"
RUBY
    fi
}

record 0 b-target-before target_only
record 0 b-paru-absent without_paru
record 0 b-official-databases-before official_databases
record 0 b-pacman-state-before pacman_state
record 0 b-repositories-before remote b 'pacman-conf --repo-list'
if grep -Fxq archlinuxcn "$out/b-repositories-before.stdout"; then
    echo 'VM-B already has archlinuxcn configured' >&2
    exit 1
fi
record 0 b-host remote admin-b 'sudo -n dotm config set host lab'
if [[ $aur != '[]' ]]; then
    record 0 b-build-user remote admin-b 'sudo -n dotm config set aur_user runner'
fi
record 0 a-workspace on_a 'mkdir hosts && cat > hosts/lab.rb' <<'RUBY'
use_module "package-manager/arch", pacman_repositories: { archlinuxcn: nil }
RUBY
record 3 b-disabled-plan on_a 'dotm plan --host lab --json'
grep -Fq 'installing paru requires the archlinuxcn repository' "$out/b-disabled-plan.stdout"
record 3 b-disabled-apply on_a 'dotm apply --host lab --json'
grep -Fq 'installing paru requires the archlinuxcn repository' "$out/b-disabled-apply.stdout"
record 0 b-pacman-state-after-disabled pacman_state
cmp "$out/b-pacman-state-before.stdout" "$out/b-pacman-state-after-disabled.stdout"

on_a 'cat > hosts/lab.rb' <<'RUBY'
use_module "package-manager/arch", paru_repositories: { evine: nil },
  pacman_repositories: { archlinuxcn: "https://127.0.0.1:1/$arch" }
RUBY
append_aur_request
record 0 b-first-plan on_a 'dotm plan --host lab --json'
jq -e --argjson aur "$aur" '.hosts | length == 1 and .[0].host == "lab" and
    .[0].packages.archlinuxcn == ["archlinuxcn/archlinuxcn-keyring", "archlinuxcn/paru"] and
    .[0].packages.official == [] and .[0].packages.aur == $aur and
    ($aur == [] or .[0].packages.aur_user == "runner") and
    any(.[0].changes[]; .path == "/etc/paru.conf" and .change == "add" and
        .conditional_backup == true and .backup_path == "/etc/paru.conf.bak")' \
    "$out/b-first-plan.stdout" >/dev/null
record 0 b-paru-absent-after-plan without_paru
record 0 b-pacman-state-after-plan pacman_state
cmp "$out/b-pacman-state-before.stdout" "$out/b-pacman-state-after-plan.stdout"

record 1 b-mirror-failure on_a 'dotm apply --host lab --json'
jq -e '.hosts[0] |
    any(.changes[]; .path == "/etc/pacman.conf" and .result == "completed") and
    any(.errors[]; .message | contains("synchronize archlinuxcn repository failed"))' \
    "$out/b-mirror-failure.stdout" >/dev/null
record 0 b-failed-server remote b 'pacman-conf --repo archlinuxcn Server'
grep -Fxq 'https://127.0.0.1:1/x86_64' "$out/b-failed-server.stdout"
record 0 b-paru-absent-after-failure without_paru
record 0 b-official-databases-after-failure official_databases
cmp "$out/b-official-databases-before.stdout" "$out/b-official-databases-after-failure.stdout"

on_a 'cat > hosts/lab.rb' <<'RUBY'
use_module "package-manager/arch", paru_repositories: { evine: nil }
RUBY
append_aur_request
record 0 b-retry-plan on_a 'dotm plan --host lab --json'
jq -e '.hosts[0].packages.archlinuxcn == ["archlinuxcn/archlinuxcn-keyring", "archlinuxcn/paru"]' \
    "$out/b-retry-plan.stdout" >/dev/null
record 0 b-retry-apply on_a 'dotm apply --host lab --json'
jq -e '.hosts[0] |
    any(.changes[]; .path == "/etc/pacman.conf" and .result == "completed") and
    any(.changes[]; .path == "/etc/paru.conf" and .result == "completed" and
        .actual_backup_path == "/etc/paru.conf.bak")' \
    "$out/b-retry-apply.stdout" >/dev/null
record 0 b-official-databases-after-install official_databases
cmp "$out/b-official-databases-before.stdout" "$out/b-official-databases-after-install.stdout"

record 0 b-package-install-order remote admin-b 'sudo -n bash -s' <<'GUEST'
set -euo pipefail
pacman -Q archlinuxcn-keyring paru
test -s /var/lib/pacman/sync/archlinuxcn.db
awk '
    /\[ALPM\] installed archlinuxcn-keyring \(/ { keyring = NR; print }
    /\[ALPM\] installed paru \(/ { paru = NR; print }
    END { exit !(keyring && paru && keyring < paru) }
' /var/log/pacman.log
GUEST

record 0 b-package-default-backup remote admin-b 'sudo -n bash -s' <<'GUEST'
set -euo pipefail
file_list="/var/lib/pacman/local/paru-$(pacman -Q paru | cut -d' ' -f2)/files"
expected=$(awk -F '\t' 'NF == 2 && $1 == "etc/paru.conf" {print $2}' "$file_list")
actual=$(md5sum /etc/paru.conf.bak | cut -d' ' -f1)
[[ "$expected" =~ ^[a-f0-9]{32}$ && "$expected" == "$actual" ]]
[[ $(stat -c '%a:%U' /etc/paru.conf.bak) == 600:root ]]
GUEST

record 0 b-effective remote b 'bash -s' <<'GUEST'
set -euo pipefail
pacman -Q paru
for config in /etc/{pacman,paru}.conf; do
    [[ $(stat -c '%a:%U:%G' "$config") == 644:root:root ]]
    [[ $(head -n 1 "$config") == '# Managed by dotm (builtin/package-manager/arch)' ]]
    sha256sum "$config"
done
repos=$(pacman-conf --repo-list)
diff <(printf '%s\n' "$repos") <(printf '%s\n' core extra archlinuxcn)
server=$(pacman-conf --repo archlinuxcn Server)
[[ $server == https://mirrors.tuna.tsinghua.edu.cn/archlinuxcn/x86_64 ]]
printf '[archlinuxcn]\n%s\n' "$server"
PARU_CONF=/etc/paru.conf paru --version
GUEST

install_state() {
    remote admin-b 'pacman -Q paru && sudo -n sha256sum /var/log/pacman.log /etc/{pacman,paru}.conf'
}
record 0 b-before-repeat install_state
record 0 b-repeat-apply on_a 'dotm apply --host lab --json'
jq -e '.hosts[0] |
    ((.packages.archlinuxcn // []) | length == 0) and
    ((.packages.official // []) | length == 0) and
    ((.packages.aur // []) | length == 0) and
    (.changes | map(.path) | sort == ["/etc/pacman.conf", "/etc/paru.conf"]) and
    (.changes | all(.kind == "file" and .change == "unchanged"))' \
    "$out/b-repeat-apply.stdout" >/dev/null
record 0 b-after-repeat install_state
cmp "$out/b-before-repeat.stdout" "$out/b-after-repeat.stdout"
if [[ $aur != '[]' ]]; then
    record 0 b-aur-effect remote admin-b 'sudo -n bash -s' <<'GUEST'
set -euo pipefail
pacman -Qm hello
hello
awk '
    /\[ALPM\] installed paru \(/ { paru = NR; print }
    /\[ALPM\] installed hello \(/ { hello = NR; print }
    END { exit !(paru && hello && paru < hello) }
' /var/log/pacman.log
GUEST
fi

on_a 'cat > hosts/lab.rb' <<'RUBY'
use_module "package-manager/arch", pacman_repositories: { archlinuxcn: nil }, paru_repositories: { evine: nil }
RUBY
record 0 b-existing-paru-no-source on_a 'dotm apply --host lab --json'
record 0 b-repos-without-source remote b 'pacman-conf --repo-list'
diff <(printf '%s\n' core extra) "$out/b-repos-without-source.stdout"

on_a 'cat > hosts/lab.rb' <<'RUBY'
use_module "package-manager/arch", package: nil, pacman_repositories: { archlinuxcn: nil },
  paru_repositories: { evine: nil }
RUBY
record 0 b-nil-apply on_a 'dotm apply --host lab --json'
jq -e '.hosts[0] | (.packages == null) and
    all(.changes[]; .change == "unchanged")' "$out/b-nil-apply.stdout" >/dev/null
record 0 b-package-state-at-end install_state
# Reconfiguring sources and opting out must not cause another pacman transaction or change paru.conf.
diff <(sed '/ \/etc\/pacman.conf$/d' "$out/b-after-repeat.stdout") \
    <(sed '/ \/etc\/pacman.conf$/d' "$out/b-package-state-at-end.stdout")
record 0 b-target-after target_only
