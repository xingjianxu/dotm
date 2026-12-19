#!/usr/bin/env bash
set -euo pipefail
umask 077

here=$(cd -- "$(dirname -- "$0")" && pwd)
source "$here/../../src/install_cli/boot.sh"
if [[ ${1:-} == --native ]]; then
    [[ $EUID == 0 && $(uname -m) == x86_64 && -e /etc/arch-release ]] || {
        printf 'Native acceptance requires root in an isolated x86_64 Arch guest.\n' >&2
        exit 2
    }
    exec unshare --mount --propagation private bash "$0" --native-isolated
fi
work=$(mktemp -d -p /var/tmp)
loops=()
cleanup() {
    local disk
    for path in "$work/root/efi" "$work/root/boot" "$work/esp" "$work/root"; do
        if mountpoint -q "$path"; then
            umount "$path"
        fi
    done
    for disk in "${loops[@]}"; do
        losetup --detach "$disk"
    done
    rm -rf -- "$work"
}
trap cleanup EXIT

inputs() {
    python3 - "$work" "$@" <<'PY'
import json
from pathlib import Path
import sys

work, table, esp, esp_size, loader, host, *kernels = sys.argv[1:]
work = Path(work)
partitions = [dict(disk=0, num=1, type="linux", name="root", size="remaining",
                   label="DOTM_ROOT", fs="btrfs", fslabel="DOTM_ROOT")]
mounts = [dict(part=0, path="/", subvol="@root", options="defaults", store=0)]
if esp != "none":
    partitions[0]["num"] = 2
    partitions.insert(0, dict(disk=0, num=1, type="esp", name="esp", size=esp_size,
                              label="DOTM_ESP", fs="vfat", fslabel="DOTM_ESP"))
    mounts[0]["part"] = 1
    mounts.append(dict(part=0, path=esp, subvol="", options="defaults", store=0))
layout = dict(schema=1, devices=[dict(name="system", device="runtime", table=table)],
              partitions=partitions, mounts=mounts, snapshots=[])
install = dict(schema=1, host=host, bootloader=loader, kernels=kernels, dotm_channel="latest")
(work / "layout.json").write_text(json.dumps(layout))
(work / "install.json").write_text(json.dumps(install))
PY
}

native_inputs() {
    local esp=$1 size=$2
    shift 2
    inputs gpt "$esp" "$size" systemd_boot lab "$@"
    python3 - "$work/install.json" <<'PY'
import json
from pathlib import Path
import sys

path = Path(sys.argv[1])
install = json.loads(path.read_text())
install.update(native_boot=True, kernel_params=["quiet", "loglevel=4"])
path.write_text(json.dumps(install))
PY
}

check_plan() {
    local name=$1 firmware=$2 cpu=$3 strategy=$4 selected_microcode=$5
    shift 5
    if ! boot_plan_with_hardware "$work" "$work" "$firmware" "$cpu" > "$work/plan.json" 2> "$work/error"; then
        printf 'Boot plan failed in %s\n' "$name" >&2
        cat "$work/error" >&2
        return 1
    fi
    python3 - "$work" "$strategy" "$selected_microcode" "$@" <<'PY'
import json
from pathlib import Path
import sys

work, strategy, selected_microcode, *required = sys.argv[1:]
work = Path(work)
plan = json.loads((work / "plan.json").read_text())
install = json.loads((work / "install.json").read_text())
assert plan["strategy"] == strategy, plan
assert plan["host"] == install["host"], plan
assert plan["kernels"] == install["kernels"], plan
packages = plan["packages"]
assert set(install["kernels"] + ["mkinitcpio", "linux-firmware"] + required) <= set(packages), packages
assert len(packages) == len(set(packages)), packages
expected = {selected_microcode} if selected_microcode != "none" else set()
assert set(packages) & {"intel-ucode", "amd-ucode"} == expected, packages
PY
    printf '%s: %s\n' "$name" "$strategy"
}

reject_plan() {
    local name=$1 firmware=$2 cpu=$3
    if boot_plan_with_hardware "$work" "$work" "$firmware" "$cpu" > "$work/rejected.json" 2> "$work/error"; then
        printf 'Boot plan accepted %s\n' "$name" >&2
        cat "$work/rejected.json" >&2
        return 1
    fi
    [[ -s $work/error && ! -s $work/rejected.json ]]
    printf '%s: rejected\n' "$name"
}

if [[ ${1:-} == --native-isolated ]]; then
    source "$here/install-boot/native.sh"
    exit
fi

inputs gpt /efi 1024 auto lab linux-lts linux
check_plan uefi-uki uefi GenuineIntel systemd-boot-uki intel-ucode systemd systemd-ukify efibootmgr
boot_packages "$work" "$work" > "$work/packages.json"
python3 - "$work/packages.json" <<'PY'
import json
from pathlib import Path
import sys

packages = json.loads(Path(sys.argv[1]).read_text())
assert {"intel-ucode", "amd-ucode", "linux", "linux-lts", "systemd",
        "systemd-ukify", "efibootmgr", "mkinitcpio", "linux-firmware"} <= set(packages), packages
PY

inputs gpt /boot 1024 auto lab linux linux-lts
check_plan uefi-bls uefi AuthenticAMD systemd-boot-bls amd-ucode systemd efibootmgr
inputs mbr none 0 auto lab linux-lts linux
check_plan bios-grub bios none grub-bios none grub
reject_plan uefi-mbr uefi GenuineIntel

inputs gpt /efi 1024 grub lab linux
check_plan uefi-explicit-grub uefi GenuineIntel grub-uefi intel-ucode grub efibootmgr
inputs gpt /boot 1024 systemd_boot lab linux-zen linux-hardened
check_plan uefi-explicit-systemd-boot uefi AuthenticAMD systemd-boot-bls amd-ucode systemd efibootmgr
reject_plan bios-systemd-boot bios GenuineIntel

native_inputs /boot 1024 linux-lts linux
check_plan uefi-native uefi GenuineIntel systemd-boot-native intel-ucode systemd
python3 - "$work/plan.json" <<'PY'
import json
from pathlib import Path
import sys

plan = json.loads(Path(sys.argv[1]).read_text())
assert plan["kernel_params"] == ["quiet", "loglevel=4"], plan
assert "systemd-ukify" not in plan["packages"], plan
PY
reject_plan bios-native bios GenuineIntel
native_inputs /efi 1024 linux
reject_plan native-without-boot-esp uefi GenuineIntel

inputs gpt /efi 32 auto lab linux
reject_plan undersized-esp uefi GenuineIntel
inputs gpt /esp 1024 auto lab linux
reject_plan unsupported-esp-mount uefi GenuineIntel
inputs gpt /efi 1024 auto lab linux
python3 - "$work/layout.json" <<'PY'
import json
from pathlib import Path
import sys

path = Path(sys.argv[1])
layout = json.loads(path.read_text())
next(mount for mount in layout["mounts"] if mount["path"] == "/efi")["options"] = "defaults,rw,ro"
path.write_text(json.dumps(layout))
PY
reject_plan read-only-esp uefi GenuineIntel
inputs gpt /efi 1024 auto lab linux linux
reject_plan repeated-kernel uefi GenuineIntel
inputs gpt /efi 1024 auto lab ../linux
reject_plan invalid-kernel uefi GenuineIntel
inputs gpt /efi 1024 auto ../other linux
reject_plan invalid-host uefi AuthenticAMD

firmware=bios
if [[ -d /sys/firmware/efi ]]; then
    firmware=uefi
    inputs gpt /efi 1024 auto lab linux
else
    inputs mbr none 0 auto lab linux
fi
cpu=$(awk '/^vendor_id/{print $NF; exit}' /proc/cpuinfo)
case $cpu in
    GenuineIntel|AuthenticAMD) ;;
    *) cpu=none ;;
esac
boot_plan_with_hardware "$work" "$work" "$firmware" "$cpu" > "$work/expected.json"
boot_plan "$work" "$work" > "$work/actual.json"
cmp -- "$work/expected.json" "$work/actual.json"
printf 'boot_plan: firmware=%s cpu=%s\n' "$firmware" "$cpu"
