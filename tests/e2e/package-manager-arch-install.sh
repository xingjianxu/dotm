#!/usr/bin/env bash
set -euo pipefail
umask 077

# B needs a configured and trusted archlinuxcn repository with a synced database.
[[ $# == 1 && -f $1/current/ssh_config ]] || {
    echo 'Usage: package-manager-arch-install.sh /data/dotm/runs/<fresh-dual-run>' >&2
    exit 2
}
config=$1/current/ssh_config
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
    remote b '! pacman -Q paru && ! command -v paru && test ! -e /etc/paru.conf && test ! -e /etc/paru.conf.bak'
}

record 0 b-target-before target_only
record 0 b-paru-absent without_paru
record 0 b-paru-in-sync-db remote b 'pacman -Si archlinuxcn/paru'
record 0 b-host remote admin-b 'sudo -n dotm config set host lab'
record 0 a-workspace on_a 'mkdir hosts && cat > hosts/lab.rb' <<'RUBY'
use_module "package-manager/arch"
RUBY

record 0 b-first-plan on_a 'dotm plan --host lab --sudo --json'
jq -e '.hosts | length == 1 and .[0].host == "lab" and
    .[0].packages.official == ["paru"] and .[0].packages.aur == [] and
    any(.[0].changes[]; .path == "/etc/paru.conf" and .change == "add" and .backup_path == null)' \
    "$out/b-first-plan.stdout" >/dev/null
record 0 b-paru-absent-after-plan without_paru

record 1 b-first-apply on_a 'dotm apply --host lab --sudo --json'
jq -e '.hosts[0] |
    .packages.official == ["paru"] and
    any(.changes[]; .path == "/etc/pacman.conf" and .result == "completed") and
    any(.errors[]; .path == "/etc/paru.conf" and
        (.message | contains("an unplanned ordinary file would require a backup")))' \
    "$out/b-first-apply.stdout" >/dev/null
record 0 b-packaged-paru-config remote admin-b 'sudo -n bash -s' <<'GUEST'
set -euo pipefail
! compgen -G '/etc/paru.conf.bak*' || exit 1
package=$(LC_ALL=C pacman -Qii paru)
printf '%s\n' "$package" >&2
grep -F '/etc/paru.conf' <<<"$package" | grep -F '[unmodified]' >&2
cat /etc/paru.conf
GUEST

record 0 b-takeover-plan on_a 'dotm plan --host lab --sudo --json'
jq -e '.hosts[0] |
    ((.packages.official // []) | length == 0) and
    ((.packages.aur // []) | length == 0) and
    any(.changes[]; .path == "/etc/paru.conf" and .backup_path == "/etc/paru.conf.bak")' \
    "$out/b-takeover-plan.stdout" >/dev/null
record 0 b-takeover-apply on_a 'dotm apply --host lab --sudo --json'
jq -e '.hosts[0] |
    any(.changes[]; .path == "/etc/paru.conf" and .result == "completed" and
        .actual_backup_path == "/etc/paru.conf.bak")' \
    "$out/b-takeover-apply.stdout" >/dev/null
record 0 b-takeover-backup remote admin-b 'sudo -n cat /etc/paru.conf.bak'
cmp "$out/b-packaged-paru-config.stdout" "$out/b-takeover-backup.stdout"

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
record 0 b-repeat-apply on_a 'dotm apply --host lab --sudo --json'
jq -e '.hosts[0] |
    ((.packages.official // []) | length == 0) and
    ((.packages.aur // []) | length == 0) and
    (.changes | map(.path) | sort == ["/etc/pacman.conf", "/etc/paru.conf"]) and
    (.changes | all(.kind == "file" and .change == "unchanged"))' \
    "$out/b-repeat-apply.stdout" >/dev/null
record 0 b-after-repeat install_state
cmp "$out/b-before-repeat.stdout" "$out/b-after-repeat.stdout"
record 0 b-target-after target_only
