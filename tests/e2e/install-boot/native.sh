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
mkdir "$root" "$esp" "$work/uki" "$work/format" "$work/bls" "$work/grub" "$work/bios" "$work/native"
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
inputs gpt /efi remaining auto lab linux-lts linux
boot_plan_with_hardware "$work" "$work" uefi GenuineIntel > "$work/format/boot.json"
reject missing-planned-size 'provide the planned size' boot_preflight "$work/format" "$gpt" format
reject insufficient-raw-esp 'ESP' boot_preflight "$work/format" "$gpt" format --esp-bytes "$minimum"
planned_size=$(blockdev --getsize64 "$esp_partition")
[[ $planned_size == "$((esp_sectors * 512))" ]]
reject raw-esp-one-sector-short 'ESP' boot_preflight "$work/format" "$gpt" format --esp-bytes "$((planned_size - 512))"
boot_preflight "$work/format" "$gpt" format --esp-bytes "$planned_size"
mkfs.fat -F 32 "$esp_partition" > "$work/mkfs-fat.log"
mkfs.btrfs -q "$root_partition"
mount "$root_partition" "$root"
btrfs subvolume create "$root/@root"
umount "$root"
mount -o subvol=@root "$root_partition" "$root"
mkdir "$root/efi"
mount "$esp_partition" "$root/efi"
boot_bind "$root" "$work/format" "$gpt"
umount "$root/efi"
printf 'raw ESP: %s bytes accepted before formatting and bound afterward\n' "$planned_size"
mount "$esp_partition" "$esp"
mkdir -p "$esp/EFI/other" "$esp/loader/entries"
printf 'other system EFI fixture\n' > "$esp/EFI/other/loader.efi"
printf 'other system menu fixture\n' > "$esp/loader/entries/other.conf"
mount -o remount,ro "$esp"

native_inputs /boot "$raw_size_mib" linux
boot_plan_with_hardware "$work" "$work" uefi GenuineIntel > "$work/native/boot.json"
reject native-preserved-esp 'ESP' boot_preflight "$work/native" "$gpt" preserve "$esp"
[[ ! -e $work/native/preflight.json ]]
[[ $(cat "$esp/loader/entries/other.conf") == 'other system menu fixture' ]]

inputs gpt /efi remaining auto lab linux-lts linux
boot_plan_with_hardware "$work" "$work" uefi GenuineIntel > "$work/uki/boot.json"
boot_preflight "$work/uki" "$gpt" preserve "$esp"

mount -o remount,rw "$esp"
app=$esp/EFI/dotm-lab
mkdir "$app"
cp /usr/lib/systemd/boot/efi/linuxx64.efi.stub "$app/linux.efi"
read -r uki_hash _ < <(sha256sum "$app/linux.efi")
printf '{"schema":1,"host":"lab","files":{"EFI/dotm-lab/linux.efi":["%s"]}}\n' "$uki_hash" > "$app/owner.json"
mount -o remount,ro "$esp"
boot_preflight "$work/uki" "$gpt" preserve "$esp"
mount -o remount,rw "$esp"
printf 'changed UKI fixture\n' >> "$app/linux.efi"
mount -o remount,ro "$esp"
reject changed-owned-uki 'linux.efi' boot_preflight "$work/uki" "$gpt" preserve "$esp"
mount -o remount,rw "$esp"
cp /usr/lib/systemd/boot/efi/linuxx64.efi.stub "$app/linux.efi"
cp /usr/lib/systemd/boot/efi/linuxx64.efi.stub "$app/linux-lts.efi"
mount -o remount,ro "$esp"
reject occupied-new-uki 'linux-lts.efi' boot_preflight "$work/uki" "$gpt" preserve "$esp"
mount -o remount,rw "$esp"
rm -r "$app"
mount -o remount,ro "$esp"

inputs gpt /boot "$raw_size_mib" grub lab linux linux-lts
boot_plan_with_hardware "$work" "$work" uefi AuthenticAMD > "$work/grub/boot.json"
inputs gpt /boot "$raw_size_mib" auto lab linux linux-lts
boot_plan_with_hardware "$work" "$work" uefi AuthenticAMD > "$work/bls/boot.json"
boot_paths "$work" "$work" > "$work/bls/paths.json"
mount -o remount,rw "$esp"
mkdir -p "$app" "$esp/dotm-lab/grub"
printf 'owned GRUB configuration from an earlier installation\n' > "$esp/dotm-lab/grub/grub.cfg"
read -r grub_hash _ < <(sha256sum "$esp/dotm-lab/grub/grub.cfg")
printf '{"schema":1,"host":"lab","files":{"dotm-lab/grub/grub.cfg":["%s"]}}\n' "$grub_hash" > "$app/owner.json"
printf 'ordinary file in the images directory path\n' > "$esp/dotm-lab/images"
mount -o remount,ro "$esp"
for strategy in bls grub; do
    reject "$strategy-images-blocked" 'dotm-lab/images' boot_preflight "$work/$strategy" "$gpt" preserve "$esp"
    [[ ! -e $work/$strategy/preflight.json ]]
done
[[ $(cat "$esp/dotm-lab/images") == 'ordinary file in the images directory path' ]]
mount -o remount,rw "$esp"
rm "$esp/dotm-lab/images"
printf '{"schema":1,"host":"lab","files":{}}\n' > "$app/owner.json"
printf 'unowned GRUB configuration fixture\n' > "$esp/dotm-lab/grub/grub.cfg"
mount -o remount,ro "$esp"
reject foreign-grub-config 'grub.cfg' boot_preflight "$work/grub" "$gpt" preserve "$esp"
[[ $(cat "$esp/dotm-lab/grub/grub.cfg") == 'unowned GRUB configuration fixture' ]]
mount -o remount,rw "$esp"
rm "$esp/dotm-lab/grub/grub.cfg"
printf 'unknown content fixture\n' > "$esp/dotm-lab/grub/foreign.txt"
mount -o remount,ro "$esp"
reject unexpected-grub-directory-content 'foreign.txt' boot_preflight "$work/grub" "$gpt" preserve "$esp"
[[ $(cat "$esp/dotm-lab/grub/foreign.txt") == 'unknown content fixture' ]]
mount -o remount,rw "$esp"
rm -r "$app" "$esp/dotm-lab"
mount -o remount,ro "$esp"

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
    mkdir -p "$root/$position"
    mount "$esp_partition" "$root/$position"
    boot_bind "$root" "$plan" "$gpt"
    boot_prepare "$root" "$plan" > "$plan/prepared.json"
    for directory in etc etc/pacman.d etc/pacman.d/hooks; do
        mode=$(stat -c '%a' "$root/$directory")
        [[ $mode == 755 ]] || { printf 'boot_prepare under umask 077: %s mode=%s, expected 755\n' "$directory" "$mode" >&2; exit 1; }
    done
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

partition_disk native.img 2G <<'SFDISK'
label: gpt
start=2048,size=2097152,type=U
start=2099200,type=L
SFDISK
native=$disk
native_esp=${native}p1
native_root=${native}p2
native_inputs /boot 1024 linux
boot_plan_with_hardware "$work" "$work" uefi GenuineIntel > "$work/native/boot.json"
boot_preflight "$work/native" "$native" format --esp-bytes "$((1024 * 1024 * 1024))"
mkfs.fat -F 32 "$native_esp" > "$work/mkfs-native-fat.log"
mkfs.btrfs -q "$native_root"
mount "$native_root" "$root"
btrfs subvolume create "$root/@root"
umount "$root"
mount -o subvol=@root "$native_root" "$root"
mkdir "$root/boot"
mount "$native_esp" "$root/boot"
boot_bind "$root" "$work/native" "$native"
boot_prepare "$root" "$work/native"
boot_prepare "$root" "$work/native"
binding=$root/etc/dotm-install/boot-binding.json
[[ $(stat -c '%u:%g:%a' "$binding") == 0:0:600 ]]
[[ ! -L $root/etc/pacman.d/hooks/60-mkinitcpio-remove.hook ]]
[[ ! -L $root/etc/pacman.d/hooks/90-mkinitcpio-install.hook ]]
python3 - "$binding" "$(blkid -o value -s UUID "$native_root")" \
    "$(blkid -o value -s UUID "$native_esp")" "$(blkid -o value -s PARTUUID "$native_esp")" <<'PY'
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
PY
umount "$root/boot"
umount "$root"

partition_disk bios.img 700M <<'SFDISK'
label: dos
start=2048,type=83
SFDISK
bios=$disk
inputs mbr none 0 auto lab linux-lts linux
boot_plan_with_hardware "$work" "$work" bios none > "$work/bios/boot.json"
mkfs.btrfs -q "${bios}p1"
mount "${bios}p1" "$root"
btrfs subvolume create "$root/@root"
umount "$root"
mount -o subvol=@root "${bios}p1" "$root"
boot_preflight "$work/bios" "$bios" none
printf 'EXISTING-MBR' | dd of="$bios" conv=notrunc status=none
reject changed-mbr-after-preflight 'MBR' boot_bind "$root" "$work/bios" "$bios"
[[ ! -e $work/bios/bound.json ]]
reject foreign-mbr-code 'existing MBR boot code conflicts' boot_preflight "$work/bios" "$bios" none
boot_preflight "$work/bios" "$bios" none --rebuild
[[ $(head -c 12 "$bios") == EXISTING-MBR ]]
