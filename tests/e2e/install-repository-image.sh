#!/usr/bin/env bash
set -Eeuo pipefail
umask 077
export LC_ALL=C

[[ $EUID == 0 && $# == 2 && -f /etc/arch-release ]] || {
    printf 'Usage on a fresh Arch VM-A as root: %s root|socket RUNNER\n' "$0" >&2
    exit 2
}
systemd-detect-virt --vm --quiet
if [[ ${DOTM_TEST_REPO_IMAGE_NAMESPACE:-} != 1 ]]; then
    export DOTM_TEST_REPO_IMAGE_NAMESPACE=1
    exec unshare --mount --uts --propagation private -- bash "$0" "$@"
fi
mode=$1 runner=$2
[[ $mode == root || $mode == socket ]]
[[ $(id -u "$runner") != 0 ]]
[[ ! -L /etc/dotm && ! -e /etc/dotm/hosts && ! -e /etc/dotm/hosts.rb ]]
ruby --disable-gems -rerb -e 'abort "Ruby 3.4.x required" unless RUBY_VERSION.start_with?("3.4."); puts RUBY_VERSION'
dotm --version
pacman -Q dotm git fish

fixture=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)/livecd-acceptance/repository.sh
source "$fixture"
work=$(mktemp -d /var/tmp/dotm-repo-image.XXXXXXXX)
target=$work/target
mounted_repo=no
created_mountpoint=no
loop=
cleanup() {
    local result=$?
    if [[ $mounted_repo == yes ]]; then
        umount -- /etc/dotm
    fi
    if [[ $created_mountpoint == yes ]]; then rmdir -- /etc/dotm; fi
    if mountpoint -q "$target"; then umount -- "$target"; fi
    if [[ -n $loop ]]; then losetup -d -- "$loop"; fi
    rm -rf -- "$work"
    exit "$result"
}
trap cleanup EXIT

mkdir -p -- "$work"/{source/hosts,outside,target,home,config}
host=repo-image
plan_host=repo-discovery
cat > "$work/source/hosts/$host.rb" <<'RUBY'
boot bootloader: :systemd_boot
disks do
  disk :system, device: :runtime, preset: :gpt_xfs
end
packages 'sudo'
file '/etc/dotm-repo-evaluated-uid', content: Process.uid.to_s
account 'root', password_hash: secret('@/secrets/image-password.age')
RUBY
printf '%s\n' "file '/etc/dotm-repo-installed', content: 'embedded'" > "$work/source/hosts/$plan_host.rb"
export HOME=$work/home XDG_CONFIG_HOME=$work/config XDG_CACHE_HOME=$work/cache
export XDG_DATA_HOME=$work/data XDG_STATE_HOME=$work/state
(
    cd -- "$work/source"
    dotm secret key init --identity "$work/identity.txt" >/dev/null
    openssl rand -hex 12 | openssl passwd -6 -stdin | dotm secret encrypt secrets/image-password.age
)
prepare_repository "$work/source"

source=$work/source
head=main
owner=0
if [[ $mode == socket ]]; then
    systemctl is-active dotm.socket
    git -C "$source" worktree add --quiet --detach "$work/linked" main
    source=$work/linked
    head=HEAD
    owner=$(id -u "$runner")
fi
dirty_repository "$source"
image=$source/image.raw
printf '%s\n' 'previous image' > "$image"

(
    cd -- "$source"
    command=(dotm installer image build --host "$host" --identity "$work/identity.txt" --output "$image")
    if [[ -n ${DOTM_ARCH_MIRROR:-} ]]; then command+=(--mirror "$DOTM_ARCH_MIRROR"); fi
    if [[ $mode == socket ]]; then
        chown -R -- "$runner:$(id -gn "$runner")" "$work"
        runuser --preserve-environment -u "$runner" -- "${command[@]}"
    else
        "${command[@]}"
    fi
)

sha256sum -- "$image"
loop=$(losetup --find --show --read-only --partscan -- "$image")
udevadm settle
root_partition=$(lsblk -nrpo NAME,FSTYPE "$loop" | awk '$2 == "xfs" { print $1 }')
[[ $root_partition == "$loop"p[0-9]* ]]
mount -o ro -- "$root_partition" "$target"
[[ $(< "$target/etc/dotm-repo-evaluated-uid") == "$owner" ]]
[[ $(stat -c '%u:%g:%a' "$target/etc/dotm/.current/age.txt") == 0:0:600 ]]
{
    cat -- "$fixture"
    printf 'check_repository /etc/dotm %q\n' "$head"
} | arch-chroot "$target" /usr/bin/bash -seuo pipefail

# Use the installed tree with VM-A's Ruby/ERB while retaining the image's files.
if [[ ! -e /etc/dotm ]]; then
    mkdir -- /etc/dotm
    created_mountpoint=yes
fi
mount --bind "$target/etc/dotm" /etc/dotm
mounted_repo=yes
printf '%s\n' "$plan_host" > /proc/sys/kernel/hostname
mkdir -p -- "$work"/{configured/hosts,current/hosts,current/deep}
for kind in configured current; do
    printf "file '/etc/dotm-repo-%s', content: '%s'\n" "$kind" "$kind" > "$work/$kind/hosts/$plan_host.rb"
    touch -- "$work/$kind/hosts/only-$kind.rb"
done

check_discovery() (
    local cwd=$1 repo=$2 origin=$3 marker=$4 host_names=$5
    cd -- "$cwd"
    local row
    row=$(dotm config | sed -n '/^[[:space:]]*repo[[:space:]]/,/^[[:space:]]*jobs[[:space:]]/p')
    grep -F -- "$repo" <<< "$row"
    grep -F -- "$origin" <<< "$row"
    dotm plan --json | jq -ec --arg host "$plan_host" --arg marker "$marker" \
        '.hosts[] | select(.host == $host and .exit_code == 0 and any(.changes[]; .path == $marker))'
    local names
    names=$(fish --no-config -c '
        set -g fish_complete_path /usr/share/fish/vendor_completions.d
        complete -C "dotm build --host "
    ' | cut -f1 | sort)
    [[ $names == "$host_names" ]]
    printf 'Fish hosts: %s\n' "$names"
)

check_discovery "$work/outside" /etc/dotm '系统工作区' /etc/dotm-repo-installed $'repo-discovery\nrepo-image'
dotm config set repo "$work/configured"
check_discovery "$work/outside" "$work/configured" "$XDG_CONFIG_HOME/dotm/config.toml" \
    /etc/dotm-repo-configured $'only-configured\nrepo-discovery'
check_discovery "$work/current/deep" "$work/current" '当前工作区' /etc/dotm-repo-current $'only-current\nrepo-discovery'
dotm config set repo "$work/missing"
check_discovery "$work/outside" /etc/dotm '系统工作区' /etc/dotm-repo-installed $'repo-discovery\nrepo-image'
printf 'Installer repository image acceptance passed (%s).\n' "$mode"
