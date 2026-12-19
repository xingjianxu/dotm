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
    for path in "$work/root/boot" "$work/esp" "$work/root"; do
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

work, table, esp, esp_size, host, *kernels = sys.argv[1:]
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
install = dict(schema=1, host=host, kernels=kernels, kernel_params=["quiet", "loglevel=4"], dotm_channel="latest")
(work / "layout.json").write_text(json.dumps(layout))
(work / "install.json").write_text(json.dumps(install))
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

inputs gpt /boot 1024 lab linux-lts linux
check_plan uefi-native-intel uefi GenuineIntel systemd-boot-native intel-ucode systemd
boot_packages "$work" "$work" > "$work/packages.json"
python3 - "$work" <<'PYDATA'
import json
from pathlib import Path
import sys

work = Path(sys.argv[1])
packages = set(json.loads((work / "packages.json").read_text()))
plan = json.loads((work / "plan.json").read_text())
assert {"intel-ucode", "amd-ucode", "linux", "linux-lts",
        "systemd", "mkinitcpio", "linux-firmware"} <= packages, packages
assert not packages & {"grub", "systemd-ukify"}, packages
assert plan["kernel_params"] == ["quiet", "loglevel=4"], plan
PYDATA
inputs gpt /boot 1024 lab linux-zen linux-hardened
check_plan uefi-native-amd uefi AuthenticAMD systemd-boot-native amd-ucode systemd
reject_plan bios bios GenuineIntel
inputs mbr none 0 lab linux
reject_plan mbr uefi GenuineIntel
inputs gpt /efi 1024 lab linux
reject_plan wrong-esp-mount uefi GenuineIntel
for key in bootloader native_boot; do
    inputs gpt /boot 1024 lab linux
    python3 - "$work/install.json" "$key" <<'PYDATA'
import json
from pathlib import Path
import sys

path = Path(sys.argv[1])
install = json.loads(path.read_text())
install[sys.argv[2]] = "systemd_boot" if sys.argv[2] == "bootloader" else True
path.write_text(json.dumps(install))
PYDATA
    reject_plan "obsolete-install-key-$key" uefi GenuineIntel
done
inputs gpt /boot 32 lab linux
reject_plan undersized-esp uefi GenuineIntel
esp_options() {
    python3 - "$work/layout.json" "$1" <<'PYDATA'
import json
from pathlib import Path
import sys

path = Path(sys.argv[1])
layout = json.loads(path.read_text())
next(mount for mount in layout["mounts"] if mount["path"] == "/boot")["options"] = sys.argv[2]
path.write_text(json.dumps(layout))
PYDATA
}

for options in rw,ro fmask=0000 umask=0000 dmask=0002; do
    inputs gpt /boot 1024 lab linux
    esp_options "defaults,$options"
    reject_plan "unsafe-esp-options-$options" uefi GenuineIntel
done
inputs gpt /boot 1024 lab linux
esp_options 'defaults,fmask=0133,dmask=0022'
check_plan safe-esp-masks uefi GenuineIntel systemd-boot-native intel-ucode systemd
inputs gpt /boot 1024 lab linux linux
reject_plan repeated-kernel uefi GenuineIntel
inputs gpt /boot 1024 lab ../linux
reject_plan invalid-kernel uefi GenuineIntel
inputs gpt /boot 1024 ../other linux
reject_plan invalid-host uefi AuthenticAMD

inputs gpt /boot 1024 lab linux
cpu=$(awk '/^vendor_id/{print $NF; exit}' /proc/cpuinfo)
case $cpu in
    GenuineIntel|AuthenticAMD) ;;
    *) cpu=none ;;
esac
if [[ -d /sys/firmware/efi ]]; then
    boot_plan_with_hardware "$work" "$work" uefi "$cpu" > "$work/expected.json"
    boot_plan "$work" "$work" > "$work/actual.json"
    cmp -- "$work/expected.json" "$work/actual.json"
    printf 'boot_plan: firmware=uefi cpu=%s\n' "$cpu"
else
    if boot_plan "$work" "$work" > "$work/actual.json" 2> "$work/error"; then
        printf 'boot_plan unexpectedly accepted the current non-UEFI host\n' >&2
        exit 1
    fi
    [[ -s $work/error && ! -s $work/actual.json ]]
    printf 'boot_plan: current non-UEFI host rejected\n'
fi
