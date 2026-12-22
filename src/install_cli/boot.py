#!/usr/bin/env python3
"""Plan, install and verify Arch native systemd-boot."""

import argparse
import fcntl
import hashlib
import json
import os
from pathlib import Path
import re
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
ESP_GUID = "c12a7328-f81f-11d2-ba4b-00a0c93ec93b"
UUID = r"[0-9a-fA-F]{4,36}(?:-[0-9a-fA-F]{1,12}){0,4}"
NATIVE = "systemd-boot-native"
NATIVE_BINDING = "/var/lib/dotm/boot-binding.json"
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
            f"{path.name} 的 schema 必须为 1")
    return value


def match(pattern, value, name):
    require(isinstance(value, str) and re.fullmatch(pattern, value), f"{name}无效")
    return value


def index(items, offset, name):
    require(type(offset) is int and 0 <= offset < len(items), f"{name}索引无效")
    return items[offset]


def command(*argv, capture=False, check=True):
    result = subprocess.run(argv, stdout=subprocess.PIPE if capture else sys.stderr,
                            text=True, env={**os.environ, "LC_ALL": "C"}, check=False)
    require(not check or result.returncode == 0, f"{Path(argv[0]).name} 执行失败（退出码 {result.returncode}）")
    return result.stdout if capture and result.returncode == 0 else None


def digest(path):
    with path.open("rb") as handle:
        return hashlib.file_digest(handle, "sha256").hexdigest()


def atomic(path, data, mode=0o644):
    with tempfile.NamedTemporaryFile(dir=path.parent, prefix=".dotm-", delete=False) as handle:
        temp = Path(handle.name)
        try:
            with handle:
                handle.write(data)
                os.fchmod(handle.fileno(), mode)
                handle.flush()
                os.fsync(handle.fileno())
            os.replace(temp, path)
        finally:
            temp.unlink(missing_ok=True)


def protected_path(base, relative, mkdir=False):
    path = base
    parts = Path(relative.lstrip("/")).parts
    require(parts and ".." not in parts, "引导路径无效")
    for component in parts[:-1]:
        path /= component
        require(not path.is_symlink(), f"符号链接与引导路径冲突: {path}")
        if mkdir:
            path.mkdir(mode=0o755, exist_ok=True)
        require(not path.exists() or path.is_dir(), f"引导路径需要目录: {path}")
    path /= parts[-1]
    require(not path.is_symlink(), f"符号链接与引导路径冲突: {path}")
    return path


def expected_file(path):
    require(path.is_file() and not path.is_symlink() and path.stat().st_size > 0,
            f"引导文件缺失或为空: {path}")
    return path


def check_esp_masks(options, mounted=False):
    masks = {}
    for option in options:
        key, _, value = option.partition("=")
        if key in ("umask", "fmask", "dmask"):
            require(key not in masks and re.fullmatch(r"[0-7]{3,4}", value),
                    f"ESP /boot 权限掩码无效或重复: {option}")
            masks[key] = int(value, 8)
    require("umask" not in masks or len(masks) == 1, "ESP /boot 的 umask 不得与 fmask 或 dmask 混用")
    require(not mounted or masks.keys() == {"dmask", "fmask"},
            "ESP /boot 缺少可核对的文件或目录权限掩码")
    default = masks.get("umask", 0o077)
    require(all(masks.get(key, default) & 0o022 == 0o022 for key in ("fmask", "dmask")),
            "ESP /boot 的文件和目录权限掩码必须禁止组和其他用户写入（至少屏蔽 0022）")


def input_layout(layout_dir, install_dir):
    layout = load(Path(layout_dir) / "layout.json")
    install = load(Path(install_dir) / "install.json")
    host = match(r"[a-zA-Z0-9][a-zA-Z0-9_.-]{0,62}", install["host"], "主机名")
    require(not {"bootloader", "native_boot"}.intersection(install), "安装引导数据包含旧引导字段")
    kernels = install["kernels"]
    require(isinstance(kernels, list) and kernels
            and all(isinstance(kernel, str) and kernel in KERNELS for kernel in kernels)
            and len(set(kernels)) == len(kernels), "内核必须是不重复且受支持的 Arch 内核软件包")
    kernel_params = install["kernel_params"]
    require(isinstance(kernel_params, list)
            and all(isinstance(param, str) and re.fullmatch(KERNEL_PARAM, param)
                    and param.partition("=")[0] not in BOOT_FLAGS for param in kernel_params),
            "内核启动参数无效")
    require(sum(len(param) + 1 for param in kernel_params) <= KERNEL_PARAMS_LIMIT,
            f"内核自定义参数总长度不得超过 {KERNEL_PARAMS_LIMIT} 字节")
    mounts = layout["mounts"]
    root_mounts = [mount for mount in mounts if mount["path"] == "/"]
    require(len(root_mounts) == 1, "安装布局必须包含恰好一个根挂载 /")
    root_mount = root_mounts[0]
    root_part = index(layout["partitions"], root_mount["part"], "根分区")
    disk_index = root_part["disk"]
    disk = index(layout["devices"], disk_index, "系统盘")
    table = disk["table"]
    require(table == "gpt", "原生 systemd-boot 要求 GPT 系统盘")
    name = match(r"[a-z][a-z0-9_-]*", disk["name"], "系统盘名称")
    fs = root_part["fs"]
    require(root_part["type"] == "linux" and fs in ("btrfs", "xfs", "ext4"),
            "根分区必须为 Linux btrfs、xfs 或 ext4")
    subvol = root_mount["subvol"]
    if subvol:
        match(r"[A-Za-z0-9_@.-]+(?:/[A-Za-z0-9_@.-]+)*", subvol, "根子卷")
        require(fs == "btrfs" and not {".", ".."}.intersection(subvol.split("/")),
                "不支持的根子卷")
    require(isinstance(subvol, str), "根子卷无效")
    root = {"number": partition_number(root_part), "fs": fs, "subvol": subvol}
    esp = None
    boot_mounts = [mount for mount in mounts if any(mount["path"] == path or
                   mount["path"].startswith(path + "/") for path in ("/efi", "/boot"))]
    for mount in boot_mounts:
        part = index(layout["partitions"], mount["part"], "引导分区")
        require(part["disk"] == disk_index and part["type"] == "esp" and part["fs"] == "vfat"
                and mount["path"] == "/boot" and not mount["subvol"] and esp is None,
                f"不支持的安装引导挂载 {mount['path']}，ESP 必须挂载到 /boot")
        options = mount.get("options", "").split(",")
        require("ro" not in options, f"ESP {mount['path']} 必须可写")
        check_esp_masks(options)
        size = part["size"]
        require(size == "remaining" or (isinstance(size, str) and re.fullmatch(r"[1-9][0-9]{0,11}", size)),
                "ESP 大小（MiB）无效")
        esp = {"number": partition_number(part), "mountpoint": mount["path"], "size_mib": size}
        require(root["number"] != esp["number"], "根分区与 ESP 分区编号不能相同")
    require(esp is not None, "原生 systemd-boot 要求 ESP 挂载到 /boot")
    plan = {"schema": 1, "host": host, "kernels": kernels, "kernel_params": kernel_params,
            "disk": {"name": name, "table": table}, "root": root, "esp": esp}
    # Check the command line before writing any disk, then recheck the actual UUID at bind.
    kernel_cmdline(plan, "00000000-0000-0000-0000-000000000000")
    return plan


def kernel_cmdline(plan, root_uuid):
    rootflags = f" rootflags=subvol={plan['root']['subvol']}" if plan["root"]["subvol"] else ""
    cmdline = " ".join((f"root=UUID={root_uuid}{rootflags} rw", *plan["kernel_params"]))
    require(len(cmdline.encode()) <= CMDLINE_LIMIT,
            f"内核命令行总长度不得超过 {CMDLINE_LIMIT} 字节")
    return cmdline


def partition_number(part):
    number = part["num"]
    require(type(number) is int and 1 <= number <= 128, "分区编号无效")
    return number


def minimum_raw_esp(usable_mib):
    # Two four-byte FAT32 entries per data cluster consume at most 1/64 of
    # the disk (512-byte clusters). Reserve another MiB for fixed metadata.
    return ((usable_mib + 1) * 64 + 62) // 63


def select(base, firmware, cpu):
    require(firmware == "uefi", "原生 systemd-boot 要求 x86-64 UEFI")
    require(cpu in MICROCODE, "无效的 CPU 微码厂商")
    esp = base["esp"]
    require(base["disk"]["table"] == "gpt" and esp and esp["mountpoint"] == "/boot",
            "原生 systemd-boot 要求 GPT 系统盘及挂载到 /boot 的 ESP")
    required = 64 + 256 * len(base["kernels"])
    raw = minimum_raw_esp(required)
    require(esp["size_mib"] == "remaining" or int(esp["size_mib"]) >= raw,
            f"{len(base['kernels'])} 个内核要求 ESP /boot 在 FAT32 格式化前至少有 {raw} MiB（可用 {required} MiB）")
    esp = {**esp, "minimum_bytes": required * MIB, "minimum_raw_bytes": raw * MIB}
    packages = {*base["kernels"], "systemd", "mkinitcpio", "efibootmgr", "linux-firmware",
                FS_PACKAGE[base["root"]["fs"]]}
    microcode = MICROCODE[cpu]
    if microcode:
        packages.add(microcode)
    return {**base, "esp": esp, "firmware": firmware, "microcode": microcode,
            "strategy": NATIVE, "packages": sorted(packages)}


def all_plans(args):
    base = input_layout(args.layout, args.install)
    return [select(base, "uefi", cpu) for cpu in MICROCODE]


def hardware():
    require(os.uname().machine == "x86_64", "Arch 引导安装仅支持 x86_64")
    efi = Path("/sys/firmware/efi")
    require(efi.is_dir() and (efi / "fw_platform_size").read_text().strip() == "64", "需要 64 位 UEFI")
    secure_boot = efi / "efivars/SecureBoot-8be4df61-93ca-11d2-aa0d-00e098032b8c"
    require(not secure_boot.exists() or secure_boot.read_bytes()[4:] == b"\0",
            "当前已启用 Secure Boot，但安装引导镜像未签名")
    vendors = set(re.findall(r"^vendor_id\s*:\s*(\S+)\s*$", Path("/proc/cpuinfo").read_text(), re.M))
    require(len(vendors) == 1, "无法确定安装主机的唯一 CPU 厂商")
    cpu = vendors.pop()
    return "uefi", cpu if cpu in MICROCODE else "none"


def plan_from(args):
    if args.firmware is None:
        require(args.cpu is None, "覆盖硬件参数时须同时指定固件模式与 CPU 厂商")
        firmware, cpu = hardware()
    else:
        require(args.cpu is not None, "覆盖硬件参数时须同时指定固件模式与 CPU 厂商")
        firmware, cpu = args.firmware, args.cpu
    return select(input_layout(args.layout, args.install), firmware, cpu)


def native_entry(kernel):
    return "arch.conf" if kernel == "linux" else f"arch-{kernel}.conf"


def native_items(kernel):
    return f"/vmlinuz-{kernel}", f"/initramfs-{kernel}.img"


def target_paths():
    paths = [NATIVE_BINDING, f"/boot/{LOADER_CONF}", f"/boot/{FALLBACK}", "/boot/EFI/systemd/",
             "/boot/loader/random-seed", "/boot/loader/entries.srel",
             f"/etc/systemd/system/sysinit.target.wants/{NATIVE_UPDATE_UNIT}",
             "/etc/pacman.d/hooks/60-mkinitcpio-remove.hook", "/etc/pacman.d/hooks/90-mkinitcpio-install.hook"]
    paths.extend(f"/boot/{vendor}.img" for vendor in MICROCODE.values() if vendor)
    for kernel in sorted(KERNELS):
        paths.extend(f"/boot{path}" for path in native_items(kernel))
        paths.extend((f"/boot/initramfs-{kernel}-fallback.img", f"/boot/loader/entries/{native_entry(kernel)}"))
    return paths


def filesystem_mount(path):
    result = command("findmnt", "--json", "--mountpoint", str(path), "--output",
                     "SOURCE,MAJ:MIN,FSTYPE,FSROOT,OPTIONS", capture=True)
    rows = json.loads(result)["filesystems"]
    require(len(rows) == 1, f"{path} 处需要恰好一个精确挂载")
    return rows[0]


def device_info(path):
    device = Path(path).resolve(strict=True)
    require(device.is_block_device(), f"不是块设备: {device}")
    number = device.stat().st_rdev
    major_minor = f"{os.major(number)}:{os.minor(number)}"
    sysdir = (Path("/sys/dev/block") / major_minor).resolve(strict=True)
    return device, major_minor, sysdir


def disk_identity(path):
    disk, number, sysdir = device_info(path)
    require(not (sysdir / "partition").exists(), f"不是整盘设备: {disk}")
    return {"device": str(disk), "number": number, "sysfs": str(sysdir)}


def probe(device, key):
    return command("blkid", "-p", "-s", key, "-o", "value", "--", str(device), capture=True).strip()


def partition_mount(path, disk, spec, is_esp=False):
    mount = filesystem_mount(path)
    device, major_minor, sysdir = device_info(mount["source"].split("[", 1)[0])
    # Btrfs reports a virtual ID for the mounted subvolume.
    require(mount["fstype"] == "btrfs" or major_minor == mount["maj:min"],
            f"{path} 处挂载的块设备标识不符")
    require(str(sysdir.parent) == disk["sysfs"] and (sysdir / "partition").read_text().strip() == str(spec["number"]),
            f"{path} 处挂载了错误的磁盘或分区")
    options = mount["options"].split(",")
    require("rw" in options, f"{path} 必须以读写模式挂载")
    fs = "vfat" if is_esp else spec["fs"]
    fsroot = "/" if is_esp else "/" + spec["subvol"]
    require(mount["fstype"] == fs and mount["fsroot"] == fsroot and probe(device, "TYPE") == fs,
            f"{path} 处的文件系统或子卷不符")
    uuid = match(UUID, probe(device, "UUID"), "文件系统 UUID")
    if is_esp:
        require(probe(device, "PART_ENTRY_TYPE").lower() == ESP_GUID, f"{path} 处必须是 GPT ESP 分区")
        require(probe(device, "VERSION") == "FAT32", f"{path} 处的 ESP 必须使用 FAT32")
        check_esp_masks(options, mounted=True)
        require(path.stat().st_uid == 0, "ESP /boot 必须归 root 所有")
    return {"device": str(device), "number": major_minor, "uuid": uuid,
            "partuuid": match(UUID, probe(device, "PART_ENTRY_UUID"), "分区 UUID")}


def plan_files(directory):
    directory = Path(directory).resolve(strict=True)
    plan = load(directory / "boot.json")
    # Recompute file paths and package choices from the validated plan inputs.
    cpu = next((cpu for cpu, package in MICROCODE.items() if package == plan["microcode"]), None)
    match(r"[a-zA-Z0-9][a-zA-Z0-9_.-]{0,62}", plan["host"], "主机名")
    require(isinstance(plan["kernels"], list) and plan["kernels"] and
            all(kernel in KERNELS for kernel in plan["kernels"]) and
            len(set(plan["kernels"])) == len(plan["kernels"]), "计划的内核列表无效")
    base = {key: plan[key] for key in ("schema", "host", "kernels", "kernel_params", "disk", "root")}
    base["esp"] = {key: plan["esp"][key] for key in ("mountpoint", "number", "size_mib")}
    require(select(base, plan["firmware"], cpu) == plan, "引导方案字段不一致")
    return directory, plan


def secure_root(root):
    path = Path(root)
    require(path.is_absolute() and path != Path("/") and path.resolve(strict=True) == path,
            "引导安装需要非根目录的规范绝对挂载路径")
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
    require(free >= needed, f"{path} 当前可用 {free // MIB} MiB；引导安装需要 "
            f"{(needed + MIB - 1) // MIB} MiB")


def preflight(args):
    directory, plan = plan_files(args.plan)
    require(args.policy == "format", "原生 systemd-boot 要求新建或授权重建 ESP，不能保留现有 ESP")
    disk = disk_identity(args.disk)
    command("bootctl", "--variables=yes", "--install-source=image", "--version", capture=True)
    required = plan["esp"]["minimum_raw_bytes"]
    require(args.esp_bytes is not None, "ESP 需要提供计划容量")
    require(args.esp_bytes >= required,
            f"计划的 ESP 在 FAT32 格式化前至少需要 {required // MIB} MiB")
    record = {"schema": 1, "plan_sha256": digest(directory / "boot.json"), "disk": disk, "policy": args.policy}
    atomic(directory / "preflight.json", encode(record), 0o600)
    return record


def read_binding(root, plan, disk):
    require(probe(disk["device"], "PTTYPE") == "gpt", "系统盘分区表类型与引导方案不一致")
    root_id = partition_mount(root, disk, plan["root"])
    esp_id = partition_mount(root / "boot", disk, plan["esp"], is_esp=True)
    return {"disk": disk, "root": root_id, "esp": esp_id}


def bind(args):
    directory, plan = plan_files(args.plan)
    root = secure_root(args.root)
    prepared = load(directory / "preflight.json")
    disk = disk_identity(args.disk)
    require(disk == prepared["disk"] and prepared["plan_sha256"] == digest(directory / "boot.json"),
            "预检后系统盘或引导方案发生变化")
    require(prepared["policy"] == "format", "原生 systemd-boot 要求已授权重建 ESP")
    binding = read_binding(root, plan, disk)
    capacity(root / "boot", plan["esp"]["minimum_bytes"])
    cmdline = kernel_cmdline(plan, binding["root"]["uuid"])
    record = {"schema": 1, "plan_sha256": prepared["plan_sha256"], "root_path": str(root),
              "preflight_sha256": digest(directory / "preflight.json"),
              "devices": binding, "cmdline": cmdline}
    atomic(directory / "bound.json", encode(record), 0o600)
    return record


def verified_binding(args):
    directory, plan = plan_files(args.plan)
    root = secure_root(args.root)
    binding = load(directory / "bound.json")
    require(binding["root_path"] == str(root) and binding["plan_sha256"] == digest(directory / "boot.json"),
            "设备绑定后安装根目录或引导方案发生变化")
    require(disk_identity(binding["devices"]["disk"]["device"]) == binding["devices"]["disk"],
            "引导绑定后系统盘发生变化")
    require(read_binding(root, plan, binding["devices"]["disk"]) == binding["devices"],
            "引导绑定后目标挂载标识发生变化")
    require(binding["cmdline"] == kernel_cmdline(plan, binding["devices"]["root"]["uuid"]),
            "记录的内核命令行与实际引导绑定不一致")
    prepared = load(directory / "preflight.json")
    require(prepared["disk"] == binding["devices"]["disk"] and prepared["plan_sha256"] == binding["plan_sha256"] and
            digest(directory / "preflight.json") == binding["preflight_sha256"],
            "设备绑定后引导预检记录发生变化")
    require(prepared["policy"] == "format", "原生 systemd-boot 要求已授权重建 ESP")
    return directory, plan, root, binding


def native_binding(plan, binding):
    devices = binding["devices"]
    return {"schema": 1, "root_uuid": devices["root"]["uuid"], "root_subvol": plan["root"]["subvol"],
            "esp_uuid": devices["esp"]["uuid"], "esp_partuuid": devices["esp"]["partuuid"]}


def check_binding_directory(path):
    info = path.stat()
    require((info.st_uid, info.st_gid) == (0, 0) and stat.S_IMODE(info.st_mode) == 0o755,
            "引导绑定父目录必须由 root:root 所有，权限为 0755")


def check_native_binding(root, plan, binding):
    path = expected_file(protected_path(root, NATIVE_BINDING))
    info = path.stat()
    check_binding_directory(path.parent)
    require((info.st_uid, info.st_gid, info.st_nlink) == (0, 0, 1)
            and stat.S_IMODE(info.st_mode) == 0o600
            and load(path) == native_binding(plan, binding),
            "目标端引导绑定与已验证的根文件系统或 ESP 不一致")


def prepare(args):
    _, plan, root, binding = verified_binding(args)
    path = protected_path(root, NATIVE_BINDING, mkdir=True)
    check_binding_directory(path.parent)
    if not path.exists():
        atomic(path, encode(native_binding(plan, binding)), 0o600)
    check_native_binding(root, plan, binding)
    return {"strategy": NATIVE}


def vmlinuz_for(kernels, root=Path("/")):
    result = {}
    for pkgbase in (root / "usr/lib/modules").glob("*/pkgbase"):
        kernel = pkgbase.read_text().strip()
        if kernel in kernels:
            require(kernel not in result, f"内核 {kernel} 存在多个已安装镜像")
            release = match(r"[A-Za-z0-9_.+-]+", pkgbase.parent.name, "已安装内核版本")
            result[kernel] = (release, expected_file(pkgbase.parent / "vmlinuz"))
    require(set(result) == set(kernels), f"缺少已安装的内核: {', '.join(sorted(set(kernels) - result.keys()))}")
    return result


def pe_image(path):
    with expected_file(path).open("rb") as handle:
        header = handle.read(64)
        if len(header) < 64 or header[:2] != b"MZ":
            return False
        handle.seek(int.from_bytes(header[60:64], "little"))
        return handle.read(6) == b"PE\x00\x00\x64\x86"


def chroot(root, *argv):
    return command("arch-chroot", str(root), *argv, capture=True)


def expected_packages(plan, root):
    chroot(root, "pacman", "-Q", "--", *plan["packages"])


def efi_entry(plan, esp_id):
    output = firmware_entries()
    if output is None:
        return None
    loader = "\\" + NATIVE_LOADER.replace("/", "\\").lower()
    label = "linux boot manager"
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
    esp = root / "boot"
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


def verify_native_firmware(root, plan, binding, *, check_variables=True):
    esp = root / "boot"
    loader = protected_path(esp, NATIVE_LOADER)
    require(pe_image(loader), f"原生 EFI 引导器无效：{loader}")
    fallback = protected_path(esp, FALLBACK)
    has_fallback = fallback.is_file() and digest(fallback) == digest(loader)
    entry = efi_entry(plan, binding["devices"]["esp"]) if check_variables else None
    require(has_fallback or entry, "未找到可用的 EFI 回退文件或有效的固件启动项")
    return {"efi_entry": entry, "fallback": has_fallback}


def install_native(directory, root, plan, binding, *, write_variables=None):
    verify_native_images(root, plan, binding)
    source = protected_path(root, "/usr/lib/systemd/boot/efi/systemd-bootx64.efi")
    signed_source = source.with_suffix(".efi.signed")
    if signed_source.exists() or signed_source.is_symlink():
        source = expected_file(signed_source)
    require(pe_image(source), f"目标 systemd 软件包缺少可用的 EFI 引导器：{source}")
    expected_digest = digest(source)
    esp = root / "boot"
    with open("/run/dotm-efi-boot.lock", "a", encoding="utf-8") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX)
        loader = protected_path(esp, NATIVE_LOADER)
        fallback = protected_path(esp, FALLBACK)
        for path in (loader, fallback):
            require(not path.exists() or digest(expected_file(path)) == expected_digest,
                    f"原生引导路径已有其他文件：{path}")
        if write_variables is None:
            write_variables = readable_vars()
        existing_entry = efi_entry(plan, binding["devices"]["esp"]) if write_variables else None
        if not (loader.is_file() and fallback.is_file() and (existing_entry or not write_variables)):
            variables = "yes" if write_variables else "no"
            # Firmware write failures are recoverable when bootctl copied a usable fallback.
            command("bootctl", f"--root={root}", "--esp-path=/boot", "--install-source=image",
                    f"--variables={variables}", "install", check=not write_variables)
        firmware = verify_native_firmware(root, plan, binding, check_variables=write_variables)
    command("systemctl", f"--root={root}", "enable", NATIVE_UPDATE_UNIT)
    atomic(directory / "installed.json", encode({"schema": 1, **firmware}), 0o600)
    return firmware


def install(args):
    directory, plan, root, binding = verified_binding(args)
    expected_packages(plan, root)
    write_variables = False if args.no_variables else None
    firmware = install_native(directory, root, plan, binding, write_variables=write_variables)
    return {"strategy": NATIVE, "cmdline": binding["cmdline"], "kernels": plan["kernels"], **firmware}


def verify(args):
    _, plan, root, binding = verified_binding(args)
    verify_native_images(root, plan, binding)
    command("systemctl", f"--root={root}", "is-enabled", NATIVE_UPDATE_UNIT, capture=True)
    firmware = verify_native_firmware(root, plan, binding, check_variables=not args.no_variables)
    return {"strategy": NATIVE, "cmdline": binding["cmdline"], "kernels": plan["kernels"], **firmware}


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
    entry.add_argument("policy", choices=("preserve", "format"))
    entry.add_argument("--esp-bytes", type=int)
    for action in ("bind", "prepare", "install", "verify"):
        entry = sub.add_parser(action)
        entry.add_argument("root")
        entry.add_argument("plan")
        if action == "bind":
            entry.add_argument("disk")
        if action in ("install", "verify"):
            entry.add_argument("--no-variables", action="store_true")
    args = parser.parse_args()
    os.umask(0o022)
    if args.action == "plan":
        result = plan_from(args)
    elif args.action == "packages":
        result = sorted({package for plan in all_plans(args) for package in plan["packages"]})
    elif args.action == "paths":
        all_plans(args)
        result = sorted(target_paths())
    else:
        require(os.geteuid() == 0, "引导磁盘与安装操作需要 root 权限")
        result = {"preflight": preflight, "bind": bind, "prepare": prepare,
                  "install": install, "verify": verify}[args.action](args)
    sys.stdout.buffer.write(encode(result))


if __name__ == "__main__":
    try:
        main()
    except (BootError, OSError, ValueError, KeyError, TypeError) as error:
        line = f"dotm 引导: {error}"
        if sys.stderr.isatty() and not os.environ.get("NO_COLOR") and os.environ.get("TERM") != "dumb":
            line = f"\033[1;31m{line}\033[0m"
        print(line, file=sys.stderr)
        sys.exit(1)
