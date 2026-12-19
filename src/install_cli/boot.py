#!/usr/bin/env python3
"""Arch boot planning, installation and on-target package refresh."""

import argparse
import fcntl
import gzip
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import stat
import subprocess
import sys
import tempfile


MIB = 1024 * 1024
KERNELS = {"linux", "linux-lts", "linux-zen", "linux-hardened"}
MICROCODE = {"GenuineIntel": "intel-ucode", "AuthenticAMD": "amd-ucode", "none": None}
FS_PACKAGE = {"btrfs": "btrfs-progs", "xfs": "xfsprogs", "ext4": "e2fsprogs"}
FALLBACK = "EFI/BOOT/BOOTX64.EFI"
LOADER_CONF = "loader/loader.conf"
HELPER = "/usr/lib/dotm-install/boot.py"
CONFIG = "/etc/dotm-install/boot.json"
HOOK_DIR = "/etc/pacman.d/hooks"
MASKS = ("60-mkinitcpio-remove.hook", "90-mkinitcpio-install.hook")
GUARD_HOOK = "05-dotm-install-boot-check.hook"
REFRESH_HOOK = "95-dotm-install-boot-refresh.hook"
ESP_GUID = "c12a7328-f81f-11d2-ba4b-00a0c93ec93b"
UUID = r"[0-9a-fA-F]{4,36}(?:-[0-9a-fA-F]{1,12}){0,4}"
NATIVE = "systemd-boot-native"
NATIVE_BINDING = "/etc/dotm-install/boot-binding.json"
NATIVE_LOADER = "EFI/systemd/systemd-bootx64.efi"
NATIVE_UPDATE_UNIT = "systemd-boot-update.service"
KERNEL_PARAM = r"[A-Za-z0-9][A-Za-z0-9_.-]*(?:=[A-Za-z0-9_.,:/@%+=-]+)?"
BOOT_FLAGS = {"root", "rootflags", "rootfstype", "ro", "rw", "initrd"}
KERNEL_PARAMS_LIMIT = 1536
CMDLINE_LIMIT = 2047


class BootError(Exception):
    pass


def require(condition, message):
    if not condition:
        raise BootError(message)


def encode(value):
    return (json.dumps(value, ensure_ascii=False, sort_keys=True) + "\n").encode()


def load(path):
    with path.open(encoding="utf-8") as handle:
        value = json.load(handle)
    require(isinstance(value, dict) and type(value.get("schema")) is int and value["schema"] == 1,
            f"{path.name} requires schema 1")
    return value


def match(pattern, value, name):
    require(isinstance(value, str) and re.fullmatch(pattern, value), f"invalid {name}")
    return value


def index(items, offset, name):
    require(type(offset) is int and 0 <= offset < len(items), f"invalid {name} index")
    return items[offset]


def command(*argv, capture=False, check=True):
    result = subprocess.run(argv, stdout=subprocess.PIPE if capture else sys.stderr,
                            text=True, env={**os.environ, "LC_ALL": "C"}, check=False)
    require(not check or result.returncode == 0, f"{Path(argv[0]).name} failed ({result.returncode})")
    return result.stdout if capture and result.returncode == 0 else None


def digest(path):
    with path.open("rb") as handle:
        return hashlib.file_digest(handle, "sha256").hexdigest()


def atomic(path, data, mode=0o644):
    with tempfile.NamedTemporaryFile(dir=path.parent, prefix=".dotm-", delete=False) as handle:
        temp = Path(handle.name)
        try:
            with handle:
                if isinstance(data, Path):
                    with data.open("rb") as source:
                        shutil.copyfileobj(source, handle)
                else:
                    handle.write(data)
                if mode is not None:
                    os.fchmod(handle.fileno(), mode)
                handle.flush()
                os.fsync(handle.fileno())
            os.replace(temp, path)
        finally:
            temp.unlink(missing_ok=True)


def protected_path(base, relative, mkdir=False):
    path = base
    parts = Path(relative.lstrip("/")).parts
    require(parts and ".." not in parts, "invalid boot path")
    for component in parts[:-1]:
        path /= component
        require(not path.is_symlink(), f"symbolic link conflicts with boot path {path}")
        if mkdir:
            path.mkdir(mode=0o755, exist_ok=True)
        require(not path.exists() or path.is_dir(), f"directory required for boot path {path}")
    path /= parts[-1]
    require(not path.is_symlink(), f"symbolic link conflicts with boot path {path}")
    return path


def expected_file(path):
    require(path.is_file() and not path.is_symlink() and path.stat().st_size > 0,
            f"missing or empty boot file {path}")
    return path


def place(base, relative, data, mode=0o644, owned=False):
    path = protected_path(base, relative, mkdir=True)
    if path.exists() and not owned:
        equal = (digest(path) == digest(data) if isinstance(data, Path) else path.read_bytes() == data)
        require(path.is_file() and equal, f"existing file conflicts with boot path {path}")
    else:
        atomic(path, data, mode)
    return path


def input_layout(layout_dir, install_dir):
    layout = load(Path(layout_dir) / "layout.json")
    install = load(Path(install_dir) / "install.json")
    host = match(r"[a-zA-Z0-9][a-zA-Z0-9_.-]{0,62}", install["host"], "host name")
    declared = install["bootloader"]
    require(declared in ("auto", "systemd_boot", "grub"), "unsupported bootloader")
    kernels = install["kernels"]
    require(isinstance(kernels, list) and kernels
            and all(isinstance(kernel, str) and kernel in KERNELS for kernel in kernels)
            and len(set(kernels)) == len(kernels), "kernels must be distinct supported Arch kernel packages")
    native = install.get("native_boot", False)
    require(type(native) is bool and (not native or declared == "systemd_boot"), "invalid native boot declaration")
    kernel_params = install.get("kernel_params", [])
    require(isinstance(kernel_params, list)
            and (native or not kernel_params)
            and all(isinstance(param, str) and re.fullmatch(KERNEL_PARAM, param)
                    and param.partition("=")[0] not in BOOT_FLAGS for param in kernel_params),
            "invalid boot kernel parameters")
    require(sum(len(param) + 1 for param in kernel_params) <= KERNEL_PARAMS_LIMIT,
            f"内核自定义参数总长度不得超过 {KERNEL_PARAMS_LIMIT} 字节")
    mounts = layout["mounts"]
    root_mounts = [mount for mount in mounts if mount["path"] == "/"]
    require(len(root_mounts) == 1, "installation layout requires one root mount")
    root_mount = root_mounts[0]
    root_part = index(layout["partitions"], root_mount["part"], "root partition")
    disk_index = root_part["disk"]
    disk = index(layout["devices"], disk_index, "system disk")
    table = disk["table"]
    require(table in ("gpt", "mbr"), "unsupported system disk partition table")
    name = match(r"[a-z][a-z0-9_-]*", disk["name"], "system disk name")
    fs = root_part["fs"]
    require(root_part["type"] == "linux" and fs in ("btrfs", "xfs", "ext4"),
            "root must be a Linux btrfs, xfs or ext4 partition")
    subvol = root_mount["subvol"]
    if subvol:
        match(r"[A-Za-z0-9_@.-]+(?:/[A-Za-z0-9_@.-]+)*", subvol, "root subvolume")
        require(fs == "btrfs" and not {".", ".."}.intersection(subvol.split("/")),
                "unsupported root subvolume")
    require(isinstance(subvol, str), "invalid root subvolume")
    root = {"number": partition_number(root_part), "fs": fs, "subvol": subvol}
    esp = None
    boot_mounts = [mount for mount in mounts if any(mount["path"] == path or
                   mount["path"].startswith(path + "/") for path in ("/efi", "/boot"))]
    for mount in boot_mounts:
        part = index(layout["partitions"], mount["part"], "boot partition")
        require(part["disk"] == disk_index and part["type"] == "esp" and part["fs"] == "vfat"
                and mount["path"] in ("/efi", "/boot") and not mount["subvol"] and esp is None,
                f"unsupported installation boot mount {mount['path']}")
        require("ro" not in mount.get("options", "").split(","), f"ESP {mount['path']} must be writable")
        size = part["size"]
        require(size == "remaining" or (isinstance(size, str) and re.fullmatch(r"[1-9][0-9]{0,11}", size)),
                "invalid ESP size in MiB")
        esp = {"number": partition_number(part), "mountpoint": mount["path"], "size_mib": size}
        require(root["number"] != esp["number"], "the root and ESP resolve to the same partition number")
    boot = {"native_boot": True, "kernel_params": kernel_params} if native else {}
    plan = {"schema": 1, "host": host, "declared": declared, "kernels": kernels, **boot,
            "disk": {"name": name, "table": table}, "root": root, "esp": esp}
    if native:
        # The supported root filesystems use 36-byte UUIDs; check layout feasibility
        # before entering the disk transaction, then recheck the actual UUID at bind.
        kernel_cmdline(plan, "00000000-0000-0000-0000-000000000000")
    return plan


def kernel_cmdline(plan, root_uuid):
    rootflags = f" rootflags=subvol={plan['root']['subvol']}" if plan["root"]["subvol"] else ""
    cmdline = " ".join((f"root=UUID={root_uuid}{rootflags} rw", *plan.get("kernel_params", [])))
    require(not plan.get("native_boot") or len(cmdline.encode()) <= CMDLINE_LIMIT,
            f"内核命令行总长度不得超过 {CMDLINE_LIMIT} 字节")
    return cmdline


def partition_number(part):
    number = part["num"]
    require(type(number) is int and 1 <= number <= 128, "invalid partition number")
    return number


def minimum_raw_esp(usable_mib):
    # Two four-byte FAT32 entries per data cluster consume at most 1/64 of
    # the disk (512-byte clusters). Reserve another MiB for fixed metadata.
    return ((usable_mib + 1) * 64 + 62) // 63


def select(base, firmware, cpu):
    require(firmware in ("uefi", "bios"), "unsupported firmware mode")
    require(cpu in MICROCODE, "invalid CPU microcode vendor")
    plan = {**base, "firmware": firmware, "microcode": MICROCODE[cpu]}
    declared, table, esp = plan["declared"], plan["disk"]["table"], plan["esp"]
    native = plan.get("native_boot", False)
    if native:
        require(firmware == "uefi" and table == "gpt" and esp and esp["mountpoint"] == "/boot",
                "native systemd-boot requires UEFI, GPT and an ESP mounted at /boot")
    if firmware == "bios":
        require(declared != "systemd_boot" and table == "mbr" and esp is None,
                "BIOS requires GRUB on MBR without an ESP")
        strategy = "grub-bios"
    else:
        require(table == "gpt" and esp is not None,
                "UEFI requires a GPT system disk and an ESP mounted at /efi or /boot")
        if native:
            strategy = NATIVE
        elif declared == "grub":
            strategy = "grub-uefi"
        else:
            strategy = "systemd-boot-uki" if esp["mountpoint"] == "/efi" else "systemd-boot-bls"
        required = 64 if strategy == "grub-uefi" and esp["mountpoint"] == "/efi" \
            else 64 + 256 * len(plan["kernels"])
        raw = minimum_raw_esp(required)
        require(esp["size_mib"] == "remaining" or int(esp["size_mib"]) >= raw,
                f"ESP {esp['mountpoint']} requires at least {raw} MiB before FAT32 formatting "
                f"({required} MiB usable) for {len(plan['kernels'])} kernel(s)")
        plan["esp"] = {**esp, "minimum_bytes": required * MIB, "minimum_raw_bytes": raw * MIB}
    packages = {*plan["kernels"], "linux-firmware", "mkinitcpio", FS_PACKAGE[plan["root"]["fs"]]}
    if not native:
        packages.add("python")
    packages.add("grub" if strategy.startswith("grub") else "systemd")
    if firmware == "uefi":
        packages.add("efibootmgr")
    if strategy == "systemd-boot-uki":
        packages.add("systemd-ukify")
    if plan["microcode"]:
        packages.add(plan["microcode"])
    return {**plan, "strategy": strategy, "packages": sorted(packages)}


def all_plans(args):
    base = input_layout(args.layout, args.install)
    firmware = "uefi" if base["disk"]["table"] == "gpt" else "bios"
    return [select(base, firmware, cpu) for cpu in MICROCODE]


def hardware():
    require(os.uname().machine == "x86_64", "Arch boot installation requires x86_64")
    efi = Path("/sys/firmware/efi")
    firmware = "uefi" if efi.is_dir() else "bios"
    if firmware == "uefi":
        require((efi / "fw_platform_size").read_text().strip() == "64", "64-bit UEFI is required")
        secure_boot = efi / "efivars/SecureBoot-8be4df61-93ca-11d2-aa0d-00e098032b8c"
        require(not secure_boot.exists() or secure_boot.read_bytes()[4:] == b"\0",
                "Secure Boot is enabled; the installation boot images are unsigned")
    vendors = set(re.findall(r"^vendor_id\s*:\s*(\S+)\s*$", Path("/proc/cpuinfo").read_text(), re.M))
    require(len(vendors) == 1, "cannot determine one CPU vendor on the installation host")
    cpu = vendors.pop()
    return firmware, cpu if cpu in MICROCODE else "none"


def plan_from(args):
    if args.firmware is None:
        require(args.cpu is None, "hardware override requires firmware and CPU vendor")
        firmware, cpu = hardware()
    else:
        require(args.cpu is not None, "hardware override requires firmware and CPU vendor")
        firmware, cpu = args.firmware, args.cpu
    return select(input_layout(args.layout, args.install), firmware, cpu)


def token(plan):
    return "dotm-" + plan["host"].lower()


def entry_names(plan):
    return [f"{token(plan)}-{position:02}-{kernel}"
            for position, kernel in enumerate(plan["kernels"], 1)]


def app_dir(plan):
    return "EFI/" + token(plan)


def firmware_path(plan):
    if plan["strategy"] == NATIVE:
        return NATIVE_LOADER
    binary = "grubx64.efi" if plan["strategy"] == "grub-uefi" else "systemd-bootx64.efi"
    return f"{app_dir(plan)}/{binary}"


def native_entry(kernel):
    return "arch.conf" if kernel == "linux" else f"arch-{kernel}.conf"


def native_items(kernel):
    return f"/vmlinuz-{kernel}", f"/initramfs-{kernel}.img"


def target_paths(plan):
    if plan["strategy"] == NATIVE:
        paths = [NATIVE_BINDING, f"/boot/{LOADER_CONF}", f"/boot/{FALLBACK}", "/boot/EFI/systemd/",
                 "/boot/loader/random-seed", "/boot/loader/entries.srel",
                 f"/etc/systemd/system/sysinit.target.wants/{NATIVE_UPDATE_UNIT}"]
        paths.extend(f"{HOOK_DIR}/{hook}" for hook in (*MASKS, GUARD_HOOK, REFRESH_HOOK))
        paths.extend(f"/boot/{vendor}.img" for vendor in MICROCODE.values() if vendor)
        for kernel in sorted(KERNELS):
            paths.extend(f"/boot{path}" for path in native_items(kernel))
            paths.extend((f"/boot/initramfs-{kernel}-fallback.img", f"/boot/loader/entries/{native_entry(kernel)}"))
        return paths
    paths = [HELPER, CONFIG] + [f"{HOOK_DIR}/{hook}" for hook in (*MASKS, GUARD_HOOK, REFRESH_HOOK)]
    paths += [f"/boot/{vendor}.img" for vendor in MICROCODE.values() if vendor]
    if not plan["strategy"] == "systemd-boot-uki":
        paths.append(f"/boot/{token(plan)}/")
    if plan["esp"]:
        mount = plan["esp"]["mountpoint"]
        paths.extend([f"{mount}/{app_dir(plan)}/", f"{mount}/{FALLBACK}"])
        if plan["strategy"].startswith("systemd-boot"):
            paths += [f"{mount}/{LOADER_CONF}"]
            paths.extend(f"{mount}/loader/entries/{name}.conf" for name in entry_names(plan))
    return paths


def filesystem_mount(path):
    result = command("findmnt", "--json", "--mountpoint", str(path), "--output",
                     "SOURCE,MAJ:MIN,FSTYPE,FSROOT,OPTIONS", capture=True)
    rows = json.loads(result)["filesystems"]
    require(len(rows) == 1, f"expected a single exact mount at {path}")
    return rows[0]


def device_info(path):
    device = Path(path).resolve(strict=True)
    require(device.is_block_device(), f"not a block device: {device}")
    number = device.stat().st_rdev
    major_minor = f"{os.major(number)}:{os.minor(number)}"
    sysdir = (Path("/sys/dev/block") / major_minor).resolve(strict=True)
    return device, major_minor, sysdir


def disk_identity(path):
    disk, number, sysdir = device_info(path)
    require(not (sysdir / "partition").exists(), f"not a whole disk: {disk}")
    return {"device": str(disk), "number": number, "sysfs": str(sysdir)}


def probe(device, key):
    return command("blkid", "-p", "-s", key, "-o", "value", "--", str(device), capture=True).strip()


def partition_mount(path, disk, spec, is_esp=False, readonly=False):
    mount = filesystem_mount(path)
    device, major_minor, sysdir = device_info(mount["source"].split("[", 1)[0])
    # Btrfs reports a virtual ID for the mounted subvolume.
    require(mount["fstype"] == "btrfs" or major_minor == mount["maj:min"],
            f"mounted block device identity differs at {path}")
    require(str(sysdir.parent) == disk["sysfs"] and (sysdir / "partition").read_text().strip() == str(spec["number"]),
            f"wrong disk or partition mounted at {path}")
    mode = "ro" if readonly else "rw"
    require(mode in mount["options"].split(","), f"{path} must be mounted {mode}")
    fs = "vfat" if is_esp else spec["fs"]
    fsroot = "/" if is_esp else "/" + spec["subvol"]
    require(mount["fstype"] == fs and mount["fsroot"] == fsroot and probe(device, "TYPE") == fs,
            f"unexpected filesystem or subvolume at {path}")
    uuid = match(UUID, probe(device, "UUID"), "filesystem UUID")
    if is_esp:
        require(probe(device, "PART_ENTRY_TYPE").lower() == ESP_GUID, f"expected a GPT ESP at {path}")
    return {"device": str(device), "number": major_minor, "uuid": uuid,
            "partuuid": match(UUID, probe(device, "PART_ENTRY_UUID"), "partition UUID")}


def plan_files(directory):
    directory = Path(directory).resolve(strict=True)
    plan = load(directory / "boot.json")
    # Recompute file paths and package choices from the validated plan inputs.
    cpu = next((cpu for cpu, package in MICROCODE.items() if package == plan["microcode"]), None)
    match(r"[a-zA-Z0-9][a-zA-Z0-9_.-]{0,62}", plan["host"], "host name")
    require(isinstance(plan["kernels"], list) and plan["kernels"] and
            all(kernel in KERNELS for kernel in plan["kernels"]), "invalid planned kernel list")
    require(select(plan, plan["firmware"], cpu) == plan, "boot plan has inconsistent fields")
    return directory, plan


def secure_root(root):
    path = Path(root)
    require(path.is_absolute() and path != Path("/") and path.resolve(strict=True) == path,
            "boot installation requires a canonical absolute mounted root other than /")
    return path


def readable_vars():
    path = Path("/sys/firmware/efi/efivars")
    if not path.is_mount():
        return False
    mount = filesystem_mount(path)
    return mount["fstype"] == "efivarfs" and "rw" in mount["options"].split(",")


def firmware_entries():
    if readable_vars():
        return command("efibootmgr", "--verbose", capture=True, check=False)
    return None


def available(path):
    stats = os.statvfs(path)
    return stats.f_bavail * stats.f_frsize


def capacity(path, needed):
    free = available(path)
    require(free >= needed, f"{path} has {free // MIB} MiB free; boot installation requires "
            f"{(needed + MIB - 1) // MIB} MiB")


def marker(esp, plan):
    path = protected_path(esp, f"{app_dir(plan)}/owner.json")
    if path.parent.exists():
        require(path.is_file(), f"existing EFI directory has no dotm ownership record: {path.parent}")
        data = load(path)
        require(data["host"] == plan["host"] and isinstance(data.get("files"), dict),
                f"another installation owns {path.parent}")
        return path, data
    return path, {"schema": 1, "host": plan["host"], "files": {}}


def write_marker(path, owner):
    if path.parent.exists():
        atomic(path, encode(owner), None)
    else:
        path.parent.parent.mkdir(exist_ok=True)
        with tempfile.TemporaryDirectory(prefix=".dotm-", dir=path.parent.parent) as scratch:
            staged = Path(scratch)
            atomic(staged / path.name, encode(owner), None)
            staged.rename(path.parent)


def owned_file(esp, owner, relative):
    path = protected_path(esp, relative)
    return path.is_file() and digest(path) in owner["files"].get(relative, [])


def check_grub_tree(esp, owner, plan):
    directory = protected_path(esp, f"{token(plan)}/grub")
    owned_dirs = {parent for name in owner["files"] for parent in Path(name).parents}
    for item in directory.rglob("*"):
        relative = item.relative_to(esp)
        allowed = relative in owned_dirs if item.is_dir() else owned_file(esp, owner, str(relative))
        require(not item.is_symlink() and allowed, f"existing file conflicts with boot path {item}")
    require(not directory.exists() or (directory.is_dir() and directory.relative_to(esp) in owned_dirs),
            f"existing directory conflicts with boot path {directory}")


def esp_conflicts(esp, plan, check_microcode=True, check_space=True):
    if check_space:
        capacity(esp, plan["esp"]["minimum_bytes"])
    _, owner = marker(esp, plan)
    paths = [firmware_path(plan)]
    if plan["strategy"].startswith("systemd-boot"):
        paths.extend(f"loader/entries/{name}.conf" for name in entry_names(plan))
    if plan["strategy"] == "systemd-boot-uki":
        paths.extend(f"{app_dir(plan)}/{kernel}.efi" for kernel in plan["kernels"])
    if plan["esp"]["mountpoint"] == "/boot":
        data_dir = protected_path(esp, token(plan))
        require(not data_dir.exists() or data_dir.is_dir(), f"directory required for boot path {data_dir}")
        require(not data_dir.exists() or protected_path(esp, f"{app_dir(plan)}/owner.json").is_file(),
                f"other files already occupy boot directory {data_dir}")
        image_dir = protected_path(esp, f"{token(plan)}/images")
        require(not image_dir.exists() or image_dir.is_dir(), f"directory required for boot path {image_dir}")
        if plan["strategy"] == "grub-uefi":
            check_grub_tree(esp, owner, plan)
        if check_microcode:
            paths.extend(microcode_files())
    for relative in paths:
        path = protected_path(esp, relative)
        require(not path.exists() or owned_file(esp, owner, relative),
                f"existing file conflicts with boot path {path}")
    fallback = protected_path(esp, FALLBACK)
    return not fallback.exists() or owned_file(esp, owner, FALLBACK)


def preflight(args):
    directory, plan = plan_files(args.plan)
    disk = disk_identity(args.disk)
    if plan["firmware"] == "bios":
        require(args.policy == "none" and args.preserved is None, "BIOS takes no ESP")
        require(args.esp_bytes is None, "BIOS takes no ESP capacity")
        sector = command("blockdev", "--getss", disk["device"], capture=True).strip()
        require(sector == "512", "BIOS GRUB installation requires a 512-byte logical sector")
        before = check_bios_code(plan, disk, args.rebuild, args.preserved_bios_root)
        rec = {"fallback": False, "preserved": None, "mbr_before_sha256": before}
    else:
        require(not args.rebuild and args.preserved_bios_root is None,
                "BIOS rebuild and preserved-root options require BIOS firmware")
        require(args.policy in ("preserve", "format"), "UEFI requires a format or preserve ESP decision")
        if plan["strategy"] == NATIVE:
            require(args.policy == "format",
                    "原生 systemd-boot 要求新建或授权重建 ESP，不能保留现有 ESP")
            command("bootctl", "--variables=yes", "--install-source=image", "--version", capture=True)
        if args.policy == "preserve":
            require(args.preserved is not None, "provide the read-only mount of the preserved ESP")
            esp = secure_root(args.preserved)
            rec = {"preserved": partition_mount(esp, disk, plan["esp"], is_esp=True, readonly=True),
                   "fallback": esp_conflicts(esp, plan)}
            _, owner = marker(esp, plan)
            require("microcode_handoff" not in owner,
                    "ESP has an unfinished microcode handoff; resume the bound installation")
        else:
            require(args.preserved is None, "an ESP scheduled for formatting takes no preserved mount")
            require(plan["esp"]["size_mib"] != "remaining" or args.esp_bytes is not None,
                    "provide the planned size for an ESP with remaining capacity")
            if args.esp_bytes is not None:
                minimum = plan["esp"]["minimum_raw_bytes"] // MIB
                require(args.esp_bytes >= plan["esp"]["minimum_raw_bytes"],
                        f"planned ESP requires {minimum} MiB before FAT32 formatting")
            rec = {"preserved": None, "fallback": True}
        require(rec["fallback"] or firmware_entries() is not None,
                "existing ESP fallback belongs to another installation and EFI variables are unavailable")
    record = {"schema": 1, **rec, "plan_sha256": digest(directory / "boot.json"),
              "disk": disk, "policy": args.policy}
    atomic(directory / "preflight.json", encode(record), 0o600)
    return record


def read_binding(root, plan, disk):
    table = "dos" if plan["disk"]["table"] == "mbr" else "gpt"
    require(probe(disk["device"], "PTTYPE") == table, "system disk partition table differs from boot plan")
    root_id = partition_mount(root, disk, plan["root"])
    esp_id = None
    if plan["esp"]:
        esp_id = partition_mount(root / plan["esp"]["mountpoint"].lstrip("/"), disk, plan["esp"], is_esp=True)
    return {"disk": disk, "root": root_id, "esp": esp_id}


def bind(args):
    directory, plan = plan_files(args.plan)
    root = secure_root(args.root)
    prepared = load(directory / "preflight.json")
    disk = disk_identity(args.disk)
    require(disk == prepared["disk"] and prepared["plan_sha256"] == digest(directory / "boot.json"),
            "system disk or boot plan changed after preflight")
    binding = read_binding(root, plan, disk)
    if plan["esp"]:
        esp = root / plan["esp"]["mountpoint"].lstrip("/")
        require(not prepared["preserved"] or binding["esp"] == prepared["preserved"],
                "preserved ESP changed after preflight")
        if plan["strategy"] == NATIVE:
            require(prepared["policy"] == "format", "原生 systemd-boot 要求已授权重建 ESP")
            capacity(esp, plan["esp"]["minimum_bytes"])
        else:
            require(esp_conflicts(esp, plan) or firmware_entries() is not None,
                    "ESP fallback and NVRAM entry are both unavailable")
    cmdline = kernel_cmdline(plan, binding["root"]["uuid"])
    record = {"schema": 1, "plan_sha256": prepared["plan_sha256"], "root_path": str(root),
              "preflight_sha256": digest(directory / "preflight.json"),
              "devices": binding, "cmdline": cmdline}
    if not plan["esp"]:
        before_code, before_table = mbr(disk["device"])
        confirm_mbr_code(directory, prepared["mbr_before_sha256"], record, before_code, before_table)
    atomic(directory / "bound.json", encode(record), 0o600)
    return record


def verified_binding(args):
    directory, plan = plan_files(args.plan)
    root = secure_root(args.root)
    binding = load(directory / "bound.json")
    require(binding["root_path"] == str(root) and binding["plan_sha256"] == digest(directory / "boot.json"),
            "install root or boot plan changed after device binding")
    require(disk_identity(binding["devices"]["disk"]["device"]) == binding["devices"]["disk"],
            "system disk changed after boot binding")
    require(read_binding(root, plan, binding["devices"]["disk"]) == binding["devices"],
            "target mount identity changed after boot binding")
    if plan["strategy"] == NATIVE:
        require(binding["cmdline"] == kernel_cmdline(plan, binding["devices"]["root"]["uuid"]),
                "记录的内核命令行与实际引导绑定不一致")
    preflight_record(directory, binding)
    return directory, plan, root, binding


def preflight_record(directory, binding):
    prepared = load(directory / "preflight.json")
    require(prepared["disk"] == binding["devices"]["disk"] and prepared["plan_sha256"] == binding["plan_sha256"] and
            digest(directory / "preflight.json") == binding["preflight_sha256"],
            "boot preflight changed after device binding")
    return prepared


def mask_paths(root, check=False):
    directory = protected_path(root, HOOK_DIR)
    require(not directory.exists() or directory.is_dir(), f"hook path conflicts with {directory}")
    if not check:
        directory = protected_path(root, f"{HOOK_DIR}/placeholder", mkdir=True).parent
    for name in MASKS:
        path = directory / name
        if path.is_symlink():
            require(os.readlink(path) == "/dev/null", f"conflicting pacman hook {path}")
        elif check or path.exists():
            raise BootError(f"required boot hook mask is missing or conflicts with {path}")
        else:
            path.symlink_to("/dev/null")


def native_binding(plan, binding):
    devices = binding["devices"]
    return {"schema": 1, "root_uuid": devices["root"]["uuid"], "root_subvol": plan["root"]["subvol"],
            "esp_uuid": devices["esp"]["uuid"], "esp_partuuid": devices["esp"]["partuuid"]}


def check_native_binding(root, plan, binding):
    path = expected_file(protected_path(root, NATIVE_BINDING))
    info = path.stat()
    require(info.st_uid == 0 and stat.S_IMODE(info.st_mode) == 0o600
            and all(parent.stat().st_uid == 0 and parent.stat().st_mode & 0o022 == 0
                    for parent in (path.parent, path.parent.parent))
            and load(path) == native_binding(plan, binding),
            "目标端引导绑定与已验证的根文件系统或 ESP 不一致")


def prepare(args):
    _, plan, root, binding = verified_binding(args)
    if plan["strategy"] == NATIVE:
        place(root, NATIVE_BINDING, encode(native_binding(plan, binding)), 0o600)
        check_native_binding(root, plan, binding)
    else:
        if plan["esp"]:
            esp_conflicts(esp_dir(plan, root), plan, check_microcode=False, check_space=False)
        mask_paths(root)
        if plan["esp"] and plan["esp"]["mountpoint"] == "/boot":
            handoff_microcode(root, plan, binding["devices"]["root"]["uuid"])
    return {"strategy": plan["strategy"], "hook_dir": str(root / HOOK_DIR.lstrip("/"))}


def microcode_files():
    return [f"{vendor}.img" for vendor in MICROCODE.values() if vendor]


def packaged_microcode(root, name):
    database = protected_path(root, "/var/lib/pacman/local")
    matches = list(database.glob(f"{name.removesuffix('.img')}-*"))
    require(len(matches) < 2, f"ambiguous local package records for {name}")
    if not matches:
        return None
    record = protected_path(database, f"{matches[0].name}/mtree")
    with gzip.open(record, "rt", encoding="utf-8") as handle:
        for line in handle:
            fields = line.split()
            if fields and fields[0] == f"./boot/{name}":
                value = next((field[13:] for field in fields if field.startswith("sha256digest=")), None)
                return match(r"[0-9a-f]{64}", value, f"package file digest for {name}")
    raise BootError(f"local package record lacks /boot/{name}")


def handoff_path(esp, plan, root_uuid, name):
    return protected_path(esp, f"{app_dir(plan)}/.previous-{root_uuid}-{name}")


def handoff_microcode(root, plan, root_uuid):
    esp = esp_dir(plan, root)
    path, owner = marker(esp, plan)
    handoff = owner.get("microcode_handoff", {"root_uuid": root_uuid, "files": {}})
    require(handoff["root_uuid"] == root_uuid, "microcode handoff belongs to another installation root")
    for name in microcode_files():
        old = protected_path(esp, name)
        previous = handoff["files"].get(name)
        backup = handoff_path(esp, plan, root_uuid, name)
        require(not backup.exists() or digest(expected_file(backup)) == previous,
                f"microcode backup conflicts with {backup}")
        if not old.exists():
            require(previous is None or backup.exists() or handoff.get("verified") is True,
                    f"missing preserved microcode file {name}")
            continue
        checksum = digest(expected_file(old))
        packaged = packaged_microcode(root, name)
        if packaged is not None:
            require(checksum == packaged, f"microcode differs from the installed package at {old}")
            continue
        require(owned_file(esp, owner, name) and (previous is None or previous == checksum),
                f"existing file conflicts with boot path {old}")
        handoff["files"][name] = checksum
        owner["microcode_handoff"] = handoff
        write_marker(path, owner)
        if backup.exists():
            old.unlink()
        else:
            os.replace(old, backup)


def finish_microcode_handoff(root, plan, root_uuid):
    esp = esp_dir(plan, root)
    path, owner = marker(esp, plan)
    handoff = owner.get("microcode_handoff")
    if handoff is None:
        return
    require(handoff["root_uuid"] == root_uuid, "microcode handoff belongs to another installation root")
    handoff["verified"] = True
    write_marker(path, owner)
    for name in microcode_files():
        backup = handoff_path(esp, plan, root_uuid, name)
        if backup.exists():
            require(digest(expected_file(backup)) == handoff["files"].get(name), f"microcode backup changed at {backup}")
            backup.unlink()
    del owner["microcode_handoff"]
    write_marker(path, owner)


def boot_dir(plan):
    return f"/boot/{token(plan)}"


def esp_dir(plan, root=Path("/")):
    return root / plan["esp"]["mountpoint"].lstrip("/")


def ordinary_paths(plan, kernel, generation):
    leaf = f"images/{kernel}-{generation}"
    return [f"{boot_dir(plan)}/{leaf}/vmlinuz", f"{boot_dir(plan)}/{leaf}/initramfs.img"]


def check_update_mount(config):
    plan = config["boot"]
    mounted = filesystem_mount(Path("/"))
    device, _, sysdir = device_info(mounted["source"].split("[", 1)[0])
    disk = {"sysfs": str(sysdir.parent)}
    root = partition_mount(Path("/"), disk, plan["root"])
    require(root["uuid"] == config["root_uuid"] and root["partuuid"] == config["root_partuuid"],
            f"wrong mounted root for dotm boot refresh: {device}")
    if plan["esp"]:
        esp = partition_mount(esp_dir(plan), disk, plan["esp"], is_esp=True)
        require(esp["uuid"] == config["esp_uuid"] and esp["partuuid"] == config["esp_partuuid"],
                "wrong mounted ESP for dotm boot refresh")
    if not plan["esp"] or plan["esp"]["mountpoint"] != "/boot":
        boot = protected_path(Path("/"), "/boot")
        require(boot.is_dir() and boot.stat().st_dev == Path("/").stat().st_dev and not boot.is_mount(),
                "unexpected filesystem mounted at /boot")


def journal(esp, path, owner, relative, data):
    current = protected_path(esp, relative)
    require(not current.exists() or owned_file(esp, owner, relative),
            f"existing file conflicts with boot path {current}")
    checksum = digest(data) if isinstance(data, Path) else hashlib.sha256(data).hexdigest()
    previous = owner["files"].get(relative, [])
    owner["files"][relative] = sorted(set(previous) | {checksum})
    write_marker(path, owner)
    if not current.exists() or digest(current) != checksum:
        protected_path(esp, relative, mkdir=True)
        atomic(current, data, None)
    owner["files"][relative] = [checksum]
    write_marker(path, owner)


def publish_optional(esp, path, owner, relative, data):
    target = protected_path(esp, relative)
    if not target.exists() or owned_file(esp, owner, relative):
        journal(esp, path, owner, relative, data)


def remove_obsolete_entries(esp, path, owner, plan):
    keep = {f"loader/entries/{name}.conf" for name in entry_names(plan)} \
        if plan["strategy"].startswith("systemd-boot") else set()
    pattern = rf"loader/entries/{re.escape(token(plan))}-[0-9]{{2}}-linux(?:-[a-z-]+)?\.conf"
    for name in owner["files"].keys() - keep:
        if re.fullmatch(pattern, name) and owned_file(esp, owner, name):
            protected_path(esp, name).unlink()
            del owner["files"][name]
    write_marker(path, owner)


def reconcile_microcode(esp, path, owner):
    for name in microcode_files():
        target = protected_path(esp, name)
        packaged = packaged_microcode(Path("/"), name)
        if target.exists():
            checksum = digest(expected_file(target))
            require(checksum == packaged, f"microcode differs from the installed package at {target}")
            owner["files"][name] = [checksum]
        else:
            require(packaged is None, f"installed package's microcode file is missing at {target}")
            owner["files"].pop(name, None)
    write_marker(path, owner)


def vmlinuz_for(kernels, root=Path("/")):
    result = {}
    for pkgbase in (root / "usr/lib/modules").glob("*/pkgbase"):
        kernel = pkgbase.read_text().strip()
        if kernel in kernels:
            require(kernel not in result, f"more than one installed image for {kernel}")
            release = match(r"[A-Za-z0-9_.+-]+", pkgbase.parent.name, "installed kernel release")
            result[kernel] = (release, expected_file(pkgbase.parent / "vmlinuz"))
    require(set(result) == set(kernels), f"installed kernel missing: {', '.join(sorted(set(kernels) - result.keys()))}")
    return result


def stage_images(staging, config):
    plan = config["boot"]
    sources = vmlinuz_for(plan["kernels"])
    ucode = expected_file(Path(f"/boot/{plan['microcode']}.img")) if plan["microcode"] else None
    result = {}
    for kernel, (release, vmlinuz) in sources.items():
        initrd = staging / (kernel + ".img")
        command("mkinitcpio", "-k", release, "-S", "microcode", "-g", str(initrd))
        expected_file(initrd)
        if plan["strategy"] == "systemd-boot-uki":
            image = staging / (kernel + ".efi")
            microcode = ["--microcode", str(ucode)] if ucode else []
            command("ukify", "--config=/dev/null", "build", "--linux", str(vmlinuz), "--initrd", str(initrd),
                    *microcode, "--cmdline", config["cmdline"], "--uname", release, "--output", str(image))
            require(pe_image(image), f"invalid unified kernel image for {kernel}")
            result[kernel] = [image]
        else:
            result[kernel] = [vmlinuz, initrd]
    return result


def pe_image(path):
    with expected_file(path).open("rb") as handle:
        header = handle.read(64)
        if len(header) < 64 or header[:2] != b"MZ":
            return False
        handle.seek(int.from_bytes(header[60:64], "little"))
        return handle.read(6) == b"PE\x00\x00\x64\x86"


def bls_content(plan, kernel, number, paths, cmdline):
    common = f"title Arch Linux ({plan['host']}, {kernel})\nsort-key {token(plan)}-{number:02}\n"
    if plan["strategy"] == "systemd-boot-uki":
        return (common + f"efi /{paths[0]}\n").encode()
    vmlinuz, initrd = (path.removeprefix("/boot") for path in paths)
    microcode = f"initrd /{plan['microcode']}.img\n" if plan["microcode"] else ""
    return (common + f"linux {vmlinuz}\n{microcode}initrd {initrd}\noptions {cmdline}\n").encode()


def grub_content(config, images):
    plan = config["boot"]
    on_esp = plan["esp"] and plan["esp"]["mountpoint"] == "/boot"
    boot_uuid = config["esp_uuid"] if on_esp else config["root_uuid"]
    path_prefix = f"/{plan['root']['subvol']}" if plan["root"]["subvol"] else ""
    if on_esp:
        path_prefix = ""

    def grub_path(path):
        return path.removeprefix("/boot") if on_esp else path_prefix + path

    lines = ["set default=0", "set timeout=5", "insmod part_gpt" if plan["esp"] else "insmod part_msdos",
             f"search --no-floppy --fs-uuid --set=root {boot_uuid}"]
    for kernel in plan["kernels"]:
        vmlinuz, initrd = map(grub_path, images[kernel])
        microcode = grub_path(f"/boot/{plan['microcode']}.img") + " " if plan["microcode"] else ""
        lines += [f"menuentry 'Arch Linux ({plan['host']}, {kernel})' {{",
                  f"    linux {vmlinuz} {config['cmdline']}", f"    initrd {microcode}{initrd}", "}"]
    return ("\n".join(lines) + "\n").encode()


def install_images(config, payloads):
    plan = config["boot"]
    on_esp = bool(plan["esp"] and plan["esp"]["mountpoint"] == "/boot")
    uki = plan["strategy"] == "systemd-boot-uki"
    esp = esp_dir(plan) if plan["esp"] else None
    path, owner = marker(esp, plan) if esp else (None, None)
    images, previous = {}, config.get("images", {})
    for kernel, sources in payloads.items():
        if uki:
            images[kernel] = [f"{app_dir(plan)}/{kernel}.efi"]
        else:
            generation = hashlib.sha256(encode([digest(source) for source in sources])).hexdigest()[:16]
            images[kernel] = ordinary_paths(plan, kernel, generation)
    base = esp if uki or on_esp else Path("/boot")
    pending = sum(source.stat().st_size for kernel, sources in payloads.items()
                  for relative, source in zip(images[kernel], sources)
                  if not (base / relative.removeprefix("/boot/")).is_file() or uki)
    capacity(base, pending + 4 * MIB)
    for kernel, sources in payloads.items():
        for relative, source in zip(images[kernel], sources):
            if uki:
                journal(esp, path, owner, relative, source)
            else:
                place(Path("/"), relative, source, mode=None if on_esp else 0o644)
    if plan["strategy"].startswith("systemd-boot"):
        for number, (kernel, name) in enumerate(zip(plan["kernels"], entry_names(plan)), 1):
            journal(esp, path, owner, f"loader/entries/{name}.conf",
                    bls_content(plan, kernel, number, images[kernel], config["cmdline"]))
        publish_optional(esp, path, owner, LOADER_CONF,
                         f"default {entry_names(plan)[0]}.conf\ntimeout 5\n".encode())
    else:
        name = f"{boot_dir(plan)}/grub/grub.cfg"
        with tempfile.TemporaryDirectory(prefix="dotm-grub-", dir="/var/tmp") as scratch:
            staged = Path(scratch) / "grub.cfg"
            staged.write_bytes(grub_content(config, images))
            command("grub-script-check", str(staged))
            if on_esp:
                journal(esp, path, owner, name.removeprefix("/boot/"), staged)
            else:
                atomic(protected_path(Path("/"), name, mkdir=True), staged)
    if esp:
        remove_obsolete_entries(esp, path, owner, plan)
    config["images"] = images
    atomic(Path(CONFIG), encode(config))
    if not uki:
        current = {relative for names in images.values() for relative in names}
        for old_images in previous.values():
            remove_old_generation(plan, old_images, current)
    return images


def remove_old_generation(plan, old_images, current):
    if current.intersection(old_images):
        return
    pattern = rf"{re.escape(boot_dir(plan))}/images/([a-z-]+)-([0-9a-f]{{16}})/vmlinuz"
    generation = re.fullmatch(pattern, old_images[0])
    require(generation and old_images == ordinary_paths(plan, *generation.groups()),
            "invalid boot generation path in target state")
    paths = [protected_path(Path("/"), relative) for relative in old_images]
    if all(path.is_file() for path in paths):
        checksum = hashlib.sha256(encode([digest(path) for path in paths])).hexdigest()[:16]
        if checksum == generation[2]:
            for path in paths:
                path.unlink()
            if not any(paths[0].parent.iterdir()):
                paths[0].parent.rmdir()


def target_guard(_args):
    config = load(Path(CONFIG))
    plan = config["boot"]
    check_update_mount(config)
    mask_paths(Path("/"), check=True)
    if plan["esp"]:
        esp_conflicts(esp_dir(plan), plan, check_space=False)
    return {"guarded": True}


def target_refresh(_args):
    config = load(Path(CONFIG))
    check_update_mount(config)
    plan = config["boot"]
    if plan["esp"]:
        esp = esp_dir(plan)
        esp_conflicts(esp, plan, check_microcode=False, check_space=False)
        if plan["esp"]["mountpoint"] == "/boot":
            path, owner = marker(esp, plan)
            reconcile_microcode(esp, path, owner)
    with tempfile.TemporaryDirectory(prefix="dotm-boot-", dir="/var/tmp") as scratch:
        images = install_images(config, stage_images(Path(scratch), config))
    return {"images": images}


def chroot(root, *argv):
    return command("arch-chroot", str(root), *argv, capture=True)


def target_config(plan, binding):
    mounts = binding["devices"]
    return {"schema": 1, "boot": plan, "cmdline": binding["cmdline"],
            "root_uuid": mounts["root"]["uuid"], "root_partuuid": mounts["root"]["partuuid"],
            "esp_uuid": mounts["esp"]["uuid"] if mounts["esp"] else None,
            "esp_partuuid": mounts["esp"]["partuuid"] if mounts["esp"] else None}


def expected_packages(plan, root):
    chroot(root, "pacman", "-Q", "--", *plan["packages"])


def install_hooks(root, plan):
    targets = "".join(f"Target = {pkg}\n" for pkg in (*plan["kernels"], "mkinitcpio", "linux-firmware",
                                                    "intel-ucode", "amd-ucode"))
    triggers = f"[Trigger]\nOperation = Install\nOperation = Upgrade\nType = Package\n{targets}"
    guard = (triggers + "\n[Action]\nDescription = Verify the mounted dotm boot filesystems\n"
             f"When = PreTransaction\nExec = /usr/bin/python3 -I {HELPER} guard\nAbortOnFail\n")
    refresh = (triggers + "\n[Action]\nDescription = Refresh dotm boot images and entries\n"
               f"When = PostTransaction\nExec = /usr/bin/python3 -I {HELPER} refresh\n")
    # A selected kernel's old boot image must stay usable until its replacement exists.
    # The removal hook predates the installation hook and is masked along with it.
    place(root, f"{HOOK_DIR}/{GUARD_HOOK}", guard.encode())
    place(root, f"{HOOK_DIR}/{REFRESH_HOOK}", refresh.encode())


def efi_entry(plan, esp_id):
    output = firmware_entries()
    if output is None:
        return None
    loader = "\\" + firmware_path(plan).replace("/", "\\").lower()
    label = "linux boot manager" if plan["strategy"] == NATIVE else token(plan).lower()
    partuuid = esp_id["partuuid"].lower()
    order = re.search(r"^bootorder:[ \t]*([0-9a-f,]+)[ \t]*$", output.lower(), re.M)
    active = set(order[1].split(",")) if order else set()
    number = plan["esp"]["number"]
    for line in output.lower().splitlines():
        entry = re.match(rf"^boot([0-9a-f]{{4}})\*\s+{re.escape(label)}\s+"
                         rf"hd\({number},gpt,{re.escape(partuuid)},[^)]*\)/(.+)$", line)
        suffix = re.escape(loader)
        if entry and entry[1] in active and re.match(rf"(?:{suffix}|file\({suffix}\))(?:\s|$)", entry[2]):
            return entry[1].upper()
    return None


def standalone_grub(root, plan, binding, esp, path, owner, relative):
    # Keep GRUB modules inside its EFI image on a shared /boot. Stage the image
    # off the ESP, then publish it and the external menu through the ledger.
    with tempfile.TemporaryDirectory(prefix="dotm-grub-", dir=protected_path(root, "/var/tmp")) as scratch:
        stage = Path(scratch)
        early = stage / "load.cfg"
        uuid = binding["devices"]["esp"]["uuid"]
        early.write_text(f"search --no-floppy --fs-uuid --set=dotmboot {uuid}\n"
                         f"configfile ($dotmboot)/{token(plan)}/grub/grub.cfg\n", encoding="utf-8")
        image = stage / "grubx64.efi"
        stage_target = f"/{stage.relative_to(root)}"
        chroot(root, "grub-script-check", f"{stage_target}/{early.name}")
        chroot(root, "grub-mkstandalone", "--format=x86_64-efi",
               "--modules=part_gpt fat search search_fs_uuid configfile normal linux",
               f"--output={stage_target}/{image.name}", f"boot/grub/grub.cfg={stage_target}/{early.name}")
        require(pe_image(image), "grub-mkstandalone did not produce an x86-64 EFI executable")
        journal(esp, path, owner, relative, image)


def efi_install(plan, root, binding):
    esp = esp_dir(plan, root)
    path, owner = marker(esp, plan)
    relative = firmware_path(plan)
    if plan["strategy"] == "grub-uefi" and plan["esp"]["mountpoint"] == "/boot":
        check_grub_tree(esp, owner, plan)
        standalone_grub(root, plan, binding, esp, path, owner, relative)
    elif plan["strategy"] == "grub-uefi":
        with tempfile.TemporaryDirectory(prefix=".grub-", dir=path.parent) as stage:
            staged = Path(stage)
            chroot(root, "grub-install", "--target=x86_64-efi", "--no-nvram",
                   f"--efi-directory=/{staged.relative_to(root)}", f"--boot-directory={boot_dir(plan)}",
                   f"--bootloader-id={token(plan)}", "--recheck")
            loader = staged / relative
            require(pe_image(loader), "grub-install did not produce an x86-64 EFI executable")
            journal(esp, path, owner, relative, loader)
    else:
        loader = root / "usr/lib/systemd/boot/efi/systemd-bootx64.efi"
        require(pe_image(loader), "systemd package is missing the x86-64 systemd-boot executable")
        journal(esp, path, owner, relative, loader)
    loader = protected_path(esp, relative)
    require(pe_image(loader), f"invalid UEFI loader at {loader}")
    publish_optional(esp, path, owner, FALLBACK, loader)
    esp_id = binding["devices"]["esp"]
    with open("/run/dotm-efi-boot.lock", "a", encoding="utf-8") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX)
        if efi_entry(plan, esp_id) is None and readable_vars():
            command("efibootmgr", "--create", "--disk", binding["devices"]["disk"]["device"], "--part",
                    str(plan["esp"]["number"]), "--loader", "\\" + relative.replace("/", "\\"),
                    "--label", token(plan), check=False)
        return firmware_readback(plan, root, binding)


def mbr(disk):
    with open(disk, "rb") as handle:
        data = handle.read(512)
    require(len(data) == 512 and data[510:] == b"\x55\xaa", "invalid MBR signature on selected system disk")
    return data[:440], data[440:]


def check_bios_code(plan, disk, rebuild, preserved_root):
    require(not rebuild or preserved_root is None, "choose a BIOS disk rebuild or preserved-root check")
    if rebuild:
        return None
    sysfs = Path(disk["sysfs"])
    starts = [int(partition.with_name("start").read_text()) for partition in sysfs.glob("*/partition")]
    require(not starts or min(starts) >= 2048, "existing BIOS disk has less than 1 MiB for GRUB embedding")
    with open(disk["device"], "rb") as handle:
        code = handle.read(440)
    require(len(code) == 440, "could not read existing MBR boot code")
    checksum = hashlib.sha256(code).hexdigest()
    if not any(code):
        return checksum
    require(preserved_root is not None, "existing MBR boot code conflicts; check the old root or authorize whole-disk rebuild")
    root = secure_root(preserved_root)
    identity = partition_mount(root, disk, plan["root"], readonly=True)
    record = load(protected_path(root, f"{boot_dir(plan)}/owner.json"))
    require(record["host"] == plan["host"] and record.get("partuuid") == identity["partuuid"] and
            record.get("mbr_sha256") == checksum,
            "existing MBR boot code is not owned by this installation")
    return checksum


def confirm_mbr_code(directory, approved, binding, code, table):
    checksum = hashlib.sha256(code).hexdigest()
    identity = {"table_sha256": hashlib.sha256(table).hexdigest(),
                "binding_sha256": hashlib.sha256(encode(binding)).hexdigest()}
    if approved is not None and checksum != approved:
        installed_path = directory / "installed.json"
        prior = load(installed_path) if installed_path.exists() else {}
        require(prior.get("mbr_sha256") == checksum and all(prior.get(key) == value for key, value in identity.items()),
                "MBR boot code changed after preflight")
    return identity


def bios_install(directory, plan, root, binding):
    disk = binding["devices"]["disk"]["device"]
    approved = preflight_record(directory, binding)["mbr_before_sha256"]
    before_code, before_table = mbr(disk)
    identity = confirm_mbr_code(directory, approved, binding, before_code, before_table)
    chroot(root, "grub-install", "--target=i386-pc", f"--boot-directory={boot_dir(plan)}", "--recheck", disk)
    code, after_table = mbr(disk)
    require(before_table == after_table, "GRUB changed the selected disk's MBR partition data")
    require(b"GRUB" in code, "GRUB boot code is missing from the selected MBR")
    record = {"mbr_sha256": hashlib.sha256(code).hexdigest()}
    atomic(directory / "installed.json", encode({"schema": 1, **identity, **record}), 0o600)
    path = protected_path(root, f"{boot_dir(plan)}/owner.json")
    atomic(path, encode({"schema": 1, "host": plan["host"],
                         "partuuid": binding["devices"]["root"]["partuuid"], **record}))
    return record


def firmware_readback(plan, root, binding):
    esp = esp_dir(plan, root)
    _, owner = marker(esp, plan)
    loader = firmware_path(plan)
    require(owned_file(esp, owner, loader) and pe_image(protected_path(esp, loader)),
            "UEFI loader failed ownership or executable readback")
    fallback = owned_file(esp, owner, FALLBACK) and digest(protected_path(esp, FALLBACK)) == digest(protected_path(esp, loader))
    entry = efi_entry(plan, binding["devices"]["esp"])
    require(fallback or entry, "could not verify a usable EFI fallback loader or an active NVRAM entry")
    return {"efi_entry": entry, "fallback": fallback}


def native_menu_fields(file, fields):
    result = {}
    for line in expected_file(file).read_text(encoding="utf-8").splitlines():
        parts = line.split(maxsplit=1)
        if parts and parts[0] in fields:
            require(len(parts) == 2 and parts[0] not in result, f"启动项字段不明确：{file}")
            result[parts[0]] = parts[1]
    return result


def verify_native_images(root, plan, binding):
    check_native_binding(root, plan, binding)
    esp = esp_dir(plan, root)
    installed = vmlinuz_for(plan["kernels"], root)
    for kernel in plan["kernels"]:
        linux, initrd = native_items(kernel)
        image = expected_file(protected_path(esp, linux))
        require(digest(image) == digest(installed[kernel][1]), f"内核文件与已安装的软件包不一致：{image}")
        expected_file(protected_path(esp, initrd))
        chroot(root, "lsinitcpio", f"/boot{initrd}")
        file = protected_path(esp, f"loader/entries/{native_entry(kernel)}")
        expected = {"linux": linux, "initrd": initrd, "options": binding["cmdline"]}
        require(native_menu_fields(file, {*expected, "efi", "uki"}) == expected,
                f"启动项与已绑定的引导配置不一致：{file}")
    default = protected_path(esp, LOADER_CONF)
    require(native_menu_fields(default, {"default"}) == {"default": native_entry(plan["kernels"][0])},
            f"默认启动项与内核声明顺序不一致：{default}")


def verify_native_firmware(root, plan, binding):
    esp = esp_dir(plan, root)
    loader = protected_path(esp, NATIVE_LOADER)
    require(pe_image(loader), f"原生 EFI 引导器无效：{loader}")
    fallback = protected_path(esp, FALLBACK)
    has_fallback = fallback.is_file() and digest(fallback) == digest(loader)
    entry = efi_entry(plan, binding["devices"]["esp"])
    require(has_fallback or entry, "未找到可用的 EFI 回退文件或有效的固件启动项")
    return {"efi_entry": entry, "fallback": has_fallback}


def install_native(directory, root, plan, binding):
    require(preflight_record(directory, binding)["policy"] == "format",
            "原生 systemd-boot 要求已授权重建 ESP")
    verify_native_images(root, plan, binding)
    source = protected_path(root, "/usr/lib/systemd/boot/efi/systemd-bootx64.efi")
    signed_source = source.with_suffix(".efi.signed")
    if signed_source.exists() or signed_source.is_symlink():
        source = expected_file(signed_source)
    require(pe_image(source), f"目标 systemd 软件包缺少可用的 EFI 引导器：{source}")
    expected_digest = digest(source)
    esp = esp_dir(plan, root)
    with open("/run/dotm-efi-boot.lock", "a", encoding="utf-8") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX)
        loader = protected_path(esp, NATIVE_LOADER)
        fallback = protected_path(esp, FALLBACK)
        for path in (loader, fallback):
            require(not path.exists() or digest(expected_file(path)) == expected_digest,
                    f"原生引导路径已有其他文件：{path}")
        write_variables = readable_vars()
        existing_entry = efi_entry(plan, binding["devices"]["esp"])
        if not (loader.is_file() and fallback.is_file() and (existing_entry or not write_variables)):
            variables = "yes" if write_variables else "no"
            # Firmware write failures are recoverable when bootctl copied a usable fallback.
            command("bootctl", f"--root={root}", "--esp-path=/boot", "--install-source=image",
                    f"--variables={variables}", "install", check=not write_variables)
        firmware = verify_native_firmware(root, plan, binding)
    command("systemctl", f"--root={root}", "enable", NATIVE_UPDATE_UNIT)
    atomic(directory / "installed.json", encode({"schema": 1, **firmware}), 0o600)
    return firmware


def install(args):
    directory, plan, root, binding = verified_binding(args)
    if plan["strategy"] == NATIVE:
        expected_packages(plan, root)
        firmware = install_native(directory, root, plan, binding)
        return {"strategy": NATIVE, "cmdline": binding["cmdline"], "kernels": plan["kernels"], **firmware}
    mask_paths(root, check=True)
    expected_packages(plan, root)
    if plan["esp"]:
        esp = esp_dir(plan, root)
        esp_conflicts(esp, plan, check_microcode=False, check_space=False)
        marker_path, owner = marker(esp, plan)
        write_marker(marker_path, owner)
    if plan["strategy"] != "systemd-boot-uki" and (not plan["esp"] or plan["esp"]["mountpoint"] != "/boot"):
        namespace = protected_path(root, f"{boot_dir(plan)}/owner.json", mkdir=True)
        if namespace.exists():
            require(load(namespace)["host"] == plan["host"], f"another installation owns {namespace.parent}")
        else:
            require(not any(namespace.parent.iterdir()), f"another installation owns {namespace.parent}")
            atomic(namespace, encode({"schema": 1, "host": plan["host"]}))
    config = target_config(plan, binding)
    current = protected_path(root, CONFIG)
    if current.exists():
        existing = load(current)
        require({key: existing.get(key) for key in config} == config, f"conflicting boot state at {current}")
    else:
        place(root, CONFIG, encode(config))
    place(root, HELPER, Path(__file__).resolve(), mode=0o644)
    chroot(root, "/usr/bin/python3", "-I", HELPER, "refresh")
    if plan["esp"]:
        firmware = efi_install(plan, root, binding)
        atomic(directory / "installed.json", encode({"schema": 1, **firmware}), 0o600)
    else:
        bios_install(directory, plan, root, binding)
    install_hooks(root, plan)
    result = verify(args)
    if plan["esp"] and plan["esp"]["mountpoint"] == "/boot":
        finish_microcode_handoff(root, plan, binding["devices"]["root"]["uuid"])
    return result


def verify_images(root, config):
    plan = config["boot"]
    paths = config.get("images", {})
    require(set(paths) == set(plan["kernels"]), "boot images do not cover the declared kernels")
    kernel_sources = vmlinuz_for(plan["kernels"], root)
    microcode = None
    if plan["microcode"]:
        microcode = digest(expected_file(protected_path(root, f"/boot/{plan['microcode']}.img")))
    for kernel, files in paths.items():
        release, source = kernel_sources[kernel]
        kernel_hash = digest(source)
        if plan["strategy"] == "systemd-boot-uki":
            require(files == [f"{app_dir(plan)}/{kernel}.efi"], "unexpected UKI image path")
            mount = plan["esp"]["mountpoint"]
            name = f"{mount}/{files[0]}"
            require(pe_image(protected_path(root, name)), f"invalid UKI at {name}")
            parsed = json.loads(chroot(root, "ukify", "--json=short", "inspect", name))
            require(parsed[".cmdline"]["text"].rstrip("\0\n") == config["cmdline"],
                    f"UKI kernel command line readback failed for {kernel}")
            require(parsed[".linux"]["sha256"] == kernel_hash and parsed[".initrd"]["size"] > 0 and
                    parsed[".uname"]["text"].rstrip("\0\n") == release and
                    (not microcode or parsed[".ucode"]["sha256"] == microcode),
                    f"UKI kernel, initramfs or microcode readback failed for {kernel}")
        else:
            pattern = rf"{re.escape(boot_dir(plan))}/images/{re.escape(kernel)}-([0-9a-f]{{16}})/vmlinuz"
            generation = re.fullmatch(pattern, files[0])
            require(generation and files == ordinary_paths(plan, kernel, generation[1]),
                    f"unexpected ordinary boot image paths for {kernel}")
            pair = [digest(expected_file(protected_path(root, relative))) for relative in files]
            require(pair[0] == kernel_hash and hashlib.sha256(encode(pair)).hexdigest()[:16] == generation[1],
                    f"ordinary boot image readback failed for {kernel}")
            chroot(root, "lsinitcpio", files[1])
    if plan["strategy"].startswith("systemd-boot"):
        esp = esp_dir(plan, root)
        for number, (kernel, entry) in enumerate(zip(plan["kernels"], entry_names(plan)), 1):
            file = protected_path(esp, f"loader/entries/{entry}.conf")
            require(file.read_bytes() == bls_content(plan, kernel, number, paths[kernel], config["cmdline"]),
                    f"systemd-boot entry readback failed for {kernel}")
    else:
        name = f"{boot_dir(plan)}/grub/grub.cfg"
        require(protected_path(root, name).read_bytes() == grub_content(config, paths), "GRUB config readback failed")
        chroot(root, "grub-script-check", name)


def verify(args):
    directory, plan, root, binding = verified_binding(args)
    if plan["strategy"] == NATIVE:
        verify_native_images(root, plan, binding)
        command("systemctl", f"--root={root}", "is-enabled", NATIVE_UPDATE_UNIT, capture=True)
        firmware = verify_native_firmware(root, plan, binding)
        return {"strategy": NATIVE, "cmdline": binding["cmdline"], "kernels": plan["kernels"], **firmware}
    config = load(protected_path(root, CONFIG))
    require(all(config.get(key) == value for key, value in target_config(plan, binding).items()),
            "installed boot configuration differs from the bound root")
    mask_paths(root, check=True)
    for relative in (HELPER, f"{HOOK_DIR}/{GUARD_HOOK}", f"{HOOK_DIR}/{REFRESH_HOOK}"):
        expected_file(protected_path(root, relative))
    verify_images(root, config)
    if plan["esp"]:
        esp_conflicts(esp_dir(plan, root), plan, check_space=False)
        firmware = firmware_readback(plan, root, binding)
    else:
        firmware = {"mbr_sha256": hashlib.sha256(mbr(binding["devices"]["disk"]["device"])[0]).hexdigest()}
        installed = load(directory / "installed.json")
        require(firmware["mbr_sha256"] == installed["mbr_sha256"], "MBR boot code changed after installation")
    return {"strategy": plan["strategy"], "cmdline": binding["cmdline"], "kernels": plan["kernels"], **firmware}


def main():
    parser = argparse.ArgumentParser(prog="dotm boot")
    sub = parser.add_subparsers(dest="action", required=True)
    for action in ("plan", "paths", "packages"):
        entry = sub.add_parser(action)
        entry.add_argument("layout")
        entry.add_argument("install")
        if action == "plan":
            entry.add_argument("firmware", nargs="?")
            entry.add_argument("cpu", nargs="?")
    entry = sub.add_parser("preflight")
    entry.add_argument("plan")
    entry.add_argument("disk")
    entry.add_argument("policy", choices=("none", "preserve", "format"))
    entry.add_argument("preserved", nargs="?")
    entry.add_argument("--esp-bytes", type=int)
    entry.add_argument("--rebuild", action="store_true")
    entry.add_argument("--preserved-bios-root")
    for action in ("bind", "prepare", "install", "verify"):
        entry = sub.add_parser(action)
        entry.add_argument("root")
        entry.add_argument("plan")
        if action == "bind":
            entry.add_argument("disk")
    for action in ("guard", "refresh"):
        sub.add_parser(action)
    args = parser.parse_args()
    os.umask(0o022)
    if args.action == "plan":
        result = plan_from(args)
    elif args.action == "packages":
        result = sorted({package for plan in all_plans(args) for package in plan["packages"]})
    elif args.action == "paths":
        result = sorted({path for plan in all_plans(args) for path in target_paths(plan)})
    elif args.action in ("guard", "refresh"):
        require(os.geteuid() == 0, "target boot refresh must run as root")
        with open("/run/dotm-boot.lock", "w", encoding="utf-8") as lock:
            fcntl.flock(lock, fcntl.LOCK_EX)
            result = {"guard": target_guard, "refresh": target_refresh}[args.action](args)
    else:
        require(os.geteuid() == 0, "boot disk and installation calls must run as root")
        result = {"preflight": preflight, "bind": bind, "prepare": prepare,
                  "install": install, "verify": verify}[args.action](args)
    sys.stdout.buffer.write(encode(result))


if __name__ == "__main__":
    try:
        main()
    except (BootError, OSError, ValueError, KeyError, TypeError) as error:
        line = f"dotm boot: {error}"
        if sys.stderr.isatty() and not os.environ.get("NO_COLOR") and os.environ.get("TERM") != "dumb":
            line = f"\033[1;31m{line}\033[0m"
        print(line, file=sys.stderr)
        sys.exit(1)
