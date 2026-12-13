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
mkdir "$root" "$esp" "$work/uki" "$work/bls" "$work/bios"
minimum=$((576 * 1024 * 1024))
partition_disk uefi.img 2G <<'SFDISK'
label: gpt
start=2048,size=1310720,type=U
start=1312768,type=L
SFDISK
gpt=$disk
esp_partition=${gpt}p1
root_partition=${gpt}p2
mkfs.fat -F 32 "$esp_partition" > "$work/mkfs-fat.log"
mkfs.btrfs -q "$root_partition"
mount "$root_partition" "$root"
btrfs subvolume create "$root/@root"
umount "$root"
mount -o subvol=@root "$root_partition" "$root"
mount "$esp_partition" "$esp"
mkdir -p "$esp/EFI/other" "$esp/loader/entries"
printf 'other system EFI fixture\n' > "$esp/EFI/other/loader.efi"
printf 'other system menu fixture\n' > "$esp/loader/entries/other.conf"
mount -o remount,ro "$esp"

inputs gpt /efi remaining auto lab linux-lts linux
boot_plan_with_hardware "$work" "$work" uefi GenuineIntel > "$work/uki/boot.json"
reject missing-planned-size 'provide the planned size' boot_preflight "$work/uki" "$gpt" format
reject too-small-planned-esp 'planned ESP requires 576 MiB' \
    boot_preflight "$work/uki" "$gpt" format --esp-bytes "$((minimum - 1))"
boot_preflight "$work/uki" "$gpt" format --esp-bytes "$minimum"
boot_preflight "$work/uki" "$gpt" preserve "$esp"

inputs gpt /boot 640 auto lab linux linux-lts
boot_plan_with_hardware "$work" "$work" uefi AuthenticAMD > "$work/bls/boot.json"
boot_paths "$work" "$work" > "$work/bls/paths.json"
mount -o remount,rw "$esp"
printf 'other host microcode fixture\n' > "$esp/intel-ucode.img"
mount -o remount,ro "$esp"
reject foreign-boot-file 'intel-ucode.img' boot_preflight "$work/bls" "$gpt" preserve "$esp"
[[ $(cat "$esp/intel-ucode.img") == 'other host microcode fixture' ]]
mount -o remount,rw "$esp"
rm "$esp/intel-ucode.img"
dd if=/dev/zero of="$esp/foreign.fill" bs=1M count=96 status=none
mount -o remount,ro "$esp"
reject insufficient-preserved-space 'has ' boot_preflight "$work/bls" "$gpt" preserve "$esp"
mount -o remount,rw "$esp"
rm "$esp/foreign.fill"
mount -o remount,ro "$esp"
boot_preflight "$work/bls" "$gpt" preserve "$esp"
[[ $(cat "$esp/EFI/other/loader.efi") == 'other system EFI fixture' ]]
[[ $(cat "$esp/loader/entries/other.conf") == 'other system menu fixture' ]]
umount "$esp"

for position in efi boot; do
    plan=$work/uki
    if [[ $position == boot ]]; then
        plan=$work/bls
    fi
    mkdir "$root/$position"
    mount "$esp_partition" "$root/$position"
    boot_bind "$root" "$plan" "$gpt"
    boot_prepare "$root" "$plan" > "$plan/prepared.json"
    boot_prepare "$root" "$plan" > "$plan/prepared-again.json"
    cmp -- "$plan/prepared.json" "$plan/prepared-again.json"
    python3 - "$plan" "$(blkid -o value -s UUID "$root_partition")" <<'PY'
import json
from pathlib import Path
import sys

plan = Path(sys.argv[1])
binding = json.loads((plan / "bound.json").read_text())
assert binding["cmdline"] == f"root=UUID={sys.argv[2]} rootflags=subvol=@root rw", binding
prepared = json.loads((plan / "prepared.json").read_text())
hooks = Path(prepared["hook_dir"])
assert len(list(hooks.glob("*mkinitcpio*.hook"))) == 2
assert all(path.is_symlink() and str(path.readlink()) == "/dev/null" for path in hooks.iterdir())
PY
    [[ $(cat "$root/$position/loader/entries/other.conf") == 'other system menu fixture' ]]
    umount "$root/$position"
    printf '/%s: real ESP, Btrfs root UUID and hooks verified\n' "$position"
done
umount "$root"

partition_disk bios.img 700M <<'SFDISK'
label: dos
start=2048,type=83
SFDISK
bios=$disk
inputs mbr none 0 auto lab linux-lts linux
boot_plan_with_hardware "$work" "$work" bios none > "$work/bios/boot.json"
boot_preflight "$work/bios" "$bios" none
printf 'EXISTING-MBR' | dd of="$bios" conv=notrunc status=none
reject foreign-mbr-code 'existing MBR boot code conflicts' boot_preflight "$work/bios" "$bios" none
boot_preflight "$work/bios" "$bios" none --rebuild
[[ $(head -c 12 "$bios") == EXISTING-MBR ]]
