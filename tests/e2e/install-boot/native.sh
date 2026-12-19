# Sourced by install-boot.sh in its private Arch guest mount namespace.

reject() {
    local label=$1 expected=$2
    shift 2
    if "$@" > "$work/rejection.out" 2> "$work/rejection.err"; then
        printf '%s: unexpectedly succeeded\n' "$label" >&2
        return 1
    fi
    if ! grep -F -- "$expected" "$work/rejection.err"; then
        cat "$work/rejection.out" "$work/rejection.err" >&2
        return 1
    fi
    printf '%s: rejected\n' "$label"
}

partition_disk() {
    local image=$1 size=$2
    truncate -s "$size" "$work/$image"
    disk=$(losetup --find --show --partscan "$work/$image")
    loops+=("$disk")
    sfdisk --no-reread "$disk" > "$work/$image.partitions"
    udevadm settle
}

root=$work/root
esp=$work/esp
plan=$work/native
mkdir "$root" "$esp" "$plan"
minimum=$((576 * 1024 * 1024))
raw_size_mib=587
esp_sectors=$((raw_size_mib * 2048))
partition_disk uefi.img 2G <<SFDISK
label: gpt
start=2048,size=$esp_sectors,type=U
start=$((2048 + esp_sectors)),type=L
SFDISK
gpt=$disk
esp_partition=${gpt}p1
root_partition=${gpt}p2
inputs gpt /boot remaining lab linux-lts linux
boot_plan_with_hardware "$work" "$work" uefi GenuineIntel > "$plan/boot.json"
reject missing-planned-size '需要提供计划容量' boot_preflight "$plan" "$gpt" format
reject insufficient-raw-esp 'ESP' boot_preflight "$plan" "$gpt" format --esp-bytes "$minimum"
planned_size=$(blockdev --getsize64 "$esp_partition")
[[ $planned_size == "$((esp_sectors * 512))" ]]
reject raw-esp-one-sector-short 'ESP' boot_preflight "$plan" "$gpt" format --esp-bytes "$((planned_size - 512))"
mkfs.fat -F 32 "$esp_partition" > "$work/mkfs-fat.log"
mount "$esp_partition" "$esp"
mkdir -p "$esp/EFI/other" "$esp/loader/entries"
printf 'other system EFI fixture\n' > "$esp/EFI/other/loader.efi"
printf 'other system menu fixture\n' > "$esp/loader/entries/other.conf"
mount -o remount,ro "$esp"
reject native-preserved-esp 'ESP' boot_preflight "$plan" "$gpt" preserve
[[ ! -e $plan/preflight.json ]]
[[ $(cat "$esp/EFI/other/loader.efi") == 'other system EFI fixture' ]]
[[ $(cat "$esp/loader/entries/other.conf") == 'other system menu fixture' ]]
umount "$esp"
boot_preflight "$plan" "$gpt" format --esp-bytes "$planned_size"
mkfs.fat -F 32 "$esp_partition" > "$work/mkfs-target-fat.log"
mkfs.btrfs -q "$root_partition"
mount "$root_partition" "$root"
btrfs subvolume create "$root/@root"
umount "$root"
mount -o subvol=@root "$root_partition" "$root"
mkdir "$root/boot"
mount "$esp_partition" "$root/boot"
boot_bind "$root" "$plan" "$gpt"
boot_prepare "$root" "$plan" > "$plan/prepared.json"
boot_prepare "$root" "$plan" > "$plan/prepared-again.json"
cmp -- "$plan/prepared.json" "$plan/prepared-again.json"
binding=$root/etc/dotm-install/boot-binding.json
[[ $(stat -c '%u:%g:%a' "$binding") == 0:0:600 ]]
[[ ! -e $root/etc/pacman.d/hooks/60-mkinitcpio-remove.hook && ! -L $root/etc/pacman.d/hooks/60-mkinitcpio-remove.hook ]]
[[ ! -e $root/etc/pacman.d/hooks/90-mkinitcpio-install.hook && ! -L $root/etc/pacman.d/hooks/90-mkinitcpio-install.hook ]]
[[ ! -e $root/etc/pacman.d/hooks/95-dotm-install-boot-refresh.hook ]]
python3 - "$binding" "$(blkid -o value -s UUID "$root_partition")" \
    "$(blkid -o value -s UUID "$esp_partition")" "$(blkid -o value -s PARTUUID "$esp_partition")" <<'PYDATA'
import json
from pathlib import Path
import sys

path, root_uuid, esp_uuid, esp_partuuid = sys.argv[1:]
binding = json.loads(Path(path).read_text())
assert binding["schema"] == 1, binding
assert binding["root_uuid"] == root_uuid, binding
assert binding["root_subvol"] == "@root", binding
assert binding["esp_uuid"].casefold() == esp_uuid.casefold(), binding
assert binding["esp_partuuid"].casefold() == esp_partuuid.casefold(), binding
PYDATA

before=$(sha256sum "$binding")
umount "$root/boot"
reject native-missing-mounted-esp 'findmnt' boot_prepare "$root" "$plan"
[[ $(sha256sum "$binding") == "$before" ]]
mount -o fmask=0000,dmask=0022 "$esp_partition" "$root/boot"
before_plan=$(sha256sum "$plan/bound.json")
reject native-writable-fat-filesystem '/boot' boot_bind "$root" "$plan" "$gpt"
[[ $(sha256sum "$plan/bound.json") == "$before_plan" ]]
umount "$root/boot"
mkfs.fat -F 16 "$esp_partition" > "$work/mkfs-invalid-fat.log"
mount "$esp_partition" "$root/boot"
before_plan=$(sha256sum "$plan/bound.json")
reject native-wrong-fat-version 'FAT32' boot_bind "$root" "$plan" "$gpt"
[[ $(sha256sum "$plan/bound.json") == "$before_plan" ]]
umount "$root/boot"
umount "$root"
printf 'Native /boot ESP capacity, ownership, binding and unmasked hooks verified.\n'
