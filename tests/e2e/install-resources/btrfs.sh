#!/usr/bin/env bash
set -Eeuo pipefail
umask 077
export LC_ALL=C

[[ $# == 5 && $EUID == 0 && $(readlink /proc/self/ns/mnt) != "$(readlink /proc/1/ns/mnt)" ]]
module=$(realpath -e -- "$1")
disk_module=$(realpath -e -- "$2")
requirements=$(realpath -e -- "$3")
archive=$(realpath -e -- "$4")
digest=$5
[[ $digest =~ ^[a-f0-9]{64}$ ]]
# shellcheck source=/dev/null
source "$module/resources.sh"

work=$(mktemp -d /var/tmp/dotm-resource-btrfs.XXXXXXXX)
root=$work/root
top=$work/top
image=$work/disk.img
loop=

close_target() {
    local path
    for path in "$root/home" "$root" "$top"; do
        if mountpoint -q -- "$path"; then
            umount -- "$path" || return
        fi
    done
}

cleanup() {
    local status=$?
    trap - EXIT
    close_target || exit 1
    if [[ $loop ]]; then
        losetup --detach "$loop" || exit 1
    fi
    rm -rf -- "$work"
    printf 'Removed test image, loop device, and isolated files\n'
    exit "$status"
}
trap cleanup EXIT
trap 'printf "Btrfs resource test failed at line %s\n" "$LINENO" >&2' ERR
mount -t tmpfs -o mode=0755,nosuid,nodev tmpfs /run
export DOTM_ARCH_WORK_DIR=$work

mkdir "$root" "$top"
truncate -s 8G "$image"
mkfs.btrfs -q "$image"
loop=$(losetup --find --show -- "$image")
[[ $loop =~ ^/dev/loop[0-9]+$ && $(losetup -n -O BACK-FILE -- "$loop") == "$image" ]]

mount -o subvolid=5 "$loop" "$top"
btrfs subvolume create "$top/@root"
btrfs subvolume create "$top/@home"
home_uuid=$(btrfs subvolume show -- "$top/@home" | awk '$1 == "UUID:" {print $2}')
[[ $home_uuid ]]
mkdir "$top/@root/home"
mount -o subvol=@root "$loop" "$root"
mount -o subvol=@home "$loop" "$root/home"
printf 'preserved HOME\n' > "$root/home/keep"
install -d -m 0755 "$root/etc/pacman.d/hooks"
for hook in 60-mkinitcpio-remove.hook 90-mkinitcpio-install.hook; do
    ln -s /dev/null "$root/etc/pacman.d/hooks/$hook"
done

printf '\nActual offline package transaction on a fresh Btrfs root\n'
sha256sum "$module/resources.py"
uname -r
pacman -Q systemd btrfs-progs
resources_unpack "$archive" "$digest" "$requirements" "$work/resources"
if ! resources_install "$work/resources" "$requirements" "$root" >"$work/install.out" 2>"$work/install.err"; then
    tail -80 "$work/install.err" >&2
    exit 1
fi
grep -F 'Creating temporary files...' "$work/install.err"
pacman --root "$root" -Q base filesystem systemd
printf 'Nested subvolumes immediately after installing packages\n'
btrfs subvolume list -o -- "$top/@root" | tee "$work/first-subvolumes"
[[ ! -s $work/first-subvolumes ]]
for path in "$root/var/lib/machines" "$root/var/lib/portables"; do
    [[ -d $path && ! -L $path && $(stat -c '%u:%g:%a' "$path") == 0:0:700 ]]
done

# The public D2 disk binding rejects loop devices. Exercise its actual
# read-only Btrfs inventory on the private loop's known identity instead.
inventory() (
    # shellcheck source=/dev/null
    source "$disk_module/runtime.sh"
    # shellcheck source=/dev/null
    source "$disk_module/reinstall.sh"
    trap 'if [[ $CLEANUP_TEMP ]]; then reinstall_close_inspection; fi' EXIT
    local M_PART=(0 0) M_SUBVOL=(@root @home) M_STORE=(0 0) P_FS=(btrfs) P_DISK=(0)
    local REINSTALL_CANONICAL_MOUNT=(0 1) REINSTALL_MOUNT_ACTION=(rebuild keep)
    local REINSTALL_DISK_ACTION=(keep) REINSTALL_PART_ACTION=(keep)
    local REINSTALL_STAGE_MOUNT=(1 2) REINSTALL_POSITION=0
    local REINSTALL_SUBVOL_ID=() REINSTALL_HISTORY=() REINSTALL_HISTORY_PARENTS=()
    local VERIFIED_PATH=("$loop") VERIFIED_NUMBER=() VERIFIED_UUID=()
    VERIFIED_NUMBER[0]=$(device_number "$loop")
    VERIFIED_UUID[0]=$(blkid -p -s UUID -o value -- "$loop")
    reinstall_btrfs_inventory 0
)

close_target
inventory
printf 'D2 read-only inventory accepts the installed root for rebuild\n'

mount -o subvolid=5 "$loop" "$top"
mount -o subvol=@root "$loop" "$root"
machines=$root/var/lib/machines
rmdir -- "$machines"
btrfs subvolume create "$machines"
chmod 0700 "$machines"
btrfs subvolume create "$root/srv/operator-volume"
printf 'existing content\n' > "$machines/keep"
printf 'unselected content\n' > "$root/srv/operator-volume/keep"

nested_state() {
    for path in "$machines" "$root/srv/operator-volume"; do
        btrfs subvolume show -- "$path" | awk '$1 == "UUID:" || ($1 == "Subvolume" && $2 == "ID:")'
        stat -c '%u:%g:%a' "$path"
        sha256sum -- "$path/keep"
    done
}
nested_state >"$work/before"
python3 -I - "$module/resources.py" "$root" <<'PYTHON'
from pathlib import Path
import runpy
import sys

module = runpy.run_path(sys.argv[1])
module["prepare_btrfs_system_dirs"](Path(sys.argv[2]))
PYTHON
cmp -- "$work/before" <(nested_state)
close_target

if inventory >"$work/rejected" 2>&1; then
    printf 'D2 accepted a rebuild with existing nested subvolumes\n' >&2
    exit 1
fi
grep -Fx 'dotm disk: refusing to remove subvolume @root with nested subvolumes' "$work/rejected"
mount -o ro,rescue=nologreplay,subvolid=5 "$loop" "$top"
mount -o ro,rescue=nologreplay,subvol=@root "$loop" "$root"
cmp -- "$work/before" <(nested_state)
[[ $(btrfs subvolume show -- "$top/@home" | awk '$1 == "UUID:" {print $2}') == "$home_uuid" ]]
grep -Fx 'preserved HOME' "$top/@home/keep"
printf 'Existing nested subvolumes and HOME identity remained intact\n'
