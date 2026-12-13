# shellcheck shell=bash

check_isolation() {
    [[ $EUID == 0 && -e /etc/arch-release && -d /sys/firmware/efi ]]
    [[ $(systemd-detect-virt --vm) == kvm ]]
    [[ $(lsblk -dn -o SERIAL /dev/vda) == DOTM-SYSTEM ]]
    [[ $(lsblk -dn -o SERIAL /dev/vdb) == DOTM-DATA ]]
    [[ $(ip -j link show | jq -cr 'map(.ifname)') == '["lo"]' ]]
    [[ -z $(ip route show default) && -z $(ip -6 route show default) ]]
    [[ -z $(findmnt -rn -t 9p,virtiofs) ]]
}

assert_data_marker() {
    local actual expected
    actual=$(dd if=/dev/vdb iflag=skip_bytes,count_bytes skip=1048576 count=4096 status=none | sha256sum)
    expected=$(head -c 4096 /dev/zero | tr '\000' Z | sha256sum)
    [[ $actual == "$expected" ]]
    printf 'Untouched DOTM-DATA marker SHA-256 %s\n' "${actual%% *}"
}

check_version() {
    local root=$1 reference=$2
    [[ $(pacman --root "$root" -Q dotm) == "dotm $(< "$reference/expected-version")" ]]
    [[ $(sha256sum < "${root%/}/usr/bin/dotm" | cut -d ' ' -f1) == "$(< "$reference/generator.sha256")" ]]
    printf 'Signed dotm Git %s, package %s, binary SHA-256 %s\n' \
        "$(< "$reference/expected-sha")" "$(< "$reference/expected-version")" "$(< "$reference/generator.sha256")"
}

check_root_subvolumes() {
    local root=$1 nested directory path inode mode
    nested=$(btrfs subvolume list -p -u -o -- "$root")
    if [[ -n $nested ]]; then
        printf 'Unexpected nested subvolumes below the installed root\n%s\n' "$nested" >&2
        return 1
    fi
    printf 'No nested subvolumes below the installed root\n'
    for directory in machines portables; do
        path=${root%/}/var/lib/$directory
        [[ -d $path && ! -L $path ]]
        read -r inode mode < <(stat -c '%i %u:%g:%a' -- "$path")
        # Btrfs reserves inode 256 for the root directory of a subvolume.
        [[ $inode =~ ^[0-9]+$ && $inode != 256 && $mode == 0:0:700 ]]
        printf 'Ordinary directory /var/lib/%s, inode %s, UID:GID:mode %s\n' "$directory" "$inode" "$mode"
    done
}
