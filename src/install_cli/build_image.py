#!/usr/bin/env python3
"""Plan and build a dd-ready GPT raw disk image with systemd-repart support."""

import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import signal
import stat
import subprocess
import sys
import tempfile
import uuid


MIB = 1024 * 1024
SECTOR = 512
ALIGN_MIB = 1
ROOT_ALIGN_MIB = 4
MIN_ROOT_MIB = 2048
ROOT_MARGIN_MIB = 512
ROOT_FACTOR_NUM = 135
ROOT_FACTOR_DEN = 100
ESP_GUID = "c12a7328-f81f-11d2-ba4b-00a0c93ec93b"
ROOT_X86_64_GUID = "4f68bce3-e8cd-4db1-96e7-fbcaf984b709"
REPART_DIR = "/etc/repart.d"
REPART_DROPIN_DIR = "/etc/systemd/system/systemd-repart.service.d"
REPART_DROPIN = f"{REPART_DROPIN_DIR}/10-dotm-order.conf"
DISK_DIRECTORIES_SERVICE = "dotm-disk-directories.service"
FS_LABEL_BYTES = {"xfs": 12, "ext4": 16, "btrfs": 255, "vfat": 11, "swap": 15}
SYSTEM_MOUNT_PREFIXES = (
    "/etc",
    "/usr",
    "/var",
    "/boot",
    "/dev",
    "/proc",
    "/run",
    "/sys",
    "/tmp",
    "/bin",
    "/sbin",
    "/lib",
    "/lib64",
)


class ImageError(Exception):
    pass


def require(condition, message):
    if not condition:
        raise ImageError(message)


def load_json(path):
    return json.loads(Path(path).read_text(encoding="utf-8"))


def write_text(path, text, mode=0o644):
    path = Path(path)
    path.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.NamedTemporaryFile(dir=path.parent, prefix=".dotm-", delete=False) as handle:
        pending = Path(handle.name)
        try:
            os.fchmod(handle.fileno(), mode)
            handle.write(text.encode("utf-8"))
            handle.flush()
            os.fsync(handle.fileno())
            os.replace(pending, path)
        finally:
            pending.unlink(missing_ok=True)


def run(argv, *, capture=False, check=True, env=None, input=None, discard_stdout=False):
    merged_env = {**os.environ, "LC_ALL": "C"}
    if env:
        merged_env.update(env)
    stdout = subprocess.DEVNULL if discard_stdout else sys.stderr
    if capture:
        stdout = subprocess.PIPE
    result = subprocess.run(
        [str(item) for item in argv],
        input=input,
        stdout=stdout,
        stderr=subprocess.PIPE if capture else sys.stderr,
        text=True,
        encoding="utf-8" if capture else None,
        errors="replace" if capture else None,
        env=merged_env,
        check=False,
    )
    if check and result.returncode != 0:
        detail = f": {result.stderr.strip()}" if capture and result.stderr else ""
        raise ImageError(f"{Path(str(argv[0])).name} 执行失败（退出码 {result.returncode}）{detail}")
    return result.stdout if capture else None


def ceil_div(value, divisor):
    return (value + divisor - 1) // divisor


def minimum_raw_esp_mib(kernel_count):
    usable = 64 + 256 * kernel_count
    return ((usable + 1) * 64 + 62) // 63


def fstab_escape(value):
    return (
        value.replace("\\", "\\134")
        .replace(" ", "\\040")
        .replace("\t", "\\011")
        .replace("\n", "\\012")
        .replace("#", "\\043")
    )


def repart_type(part, mounts):
    if part["fs"] == "swap":
        return "swap"
    mount_paths = {m["path"] for m in mounts}
    if "/home" in mount_paths:
        return "home"
    if "/var" in mount_paths:
        return "var"
    if "/srv" in mount_paths:
        return "srv"
    return "linux-generic"


def repart_label(part, *, formatted=False):
    if formatted:
        fs = part.get("fs", "")
        raw = part.get("fslabel") or part.get("label") or part["name"]
        if fs == "vfat":
            require(
                bool(re.fullmatch(r"[A-Z0-9._-]+", raw)) and raw != "NO NAME",
                f"附加分区 {part['name']} 的 vfat 标签不合法（须为全大写 ASCII [A-Z0-9._-]+ 且不能为 NO NAME）: {raw!r}",
            )
        else:
            require(
                bool(re.fullmatch(r"[A-Za-z0-9._-]+", raw)),
                f"分区标签不适用于 systemd-repart: {raw!r}",
            )
        max_bytes = FS_LABEL_BYTES.get(fs, 36)
        byte_len = len(raw.encode("utf-8"))
        require(
            byte_len <= max_bytes,
            f"附加分区 {part['name']} 的 {fs} 标签 {raw!r} 长度为 {byte_len} 字节，超过 {fs} 文件系统上限 {max_bytes} 字节",
        )
        return raw

    raw = part.get("label") or part.get("fslabel") or part["name"]
    require(bool(re.fullmatch(r"[A-Za-z0-9._-]+", raw)), f"分区标签不适用于 systemd-repart: {raw!r}")
    require(
        len(raw) <= 36,
        f"根分区标签 {raw!r} 长度为 {len(raw)} 字符，超过 GPT 分区标签上限 36 字符",
    )
    return raw


def safe_conf_name(name):
    return re.sub(r"[^A-Za-z0-9._-]", "-", name)


def is_system_mount_path(path):
    normalized = "/" + "/".join(part for part in path.split("/") if part)
    if normalized == "/":
        return True
    for prefix in SYSTEM_MOUNT_PREFIXES:
        if (
            normalized == prefix
            or normalized.startswith(prefix + "/")
            or prefix.startswith(normalized + "/")
        ):
            return True
    return False


def validate_plan(layout, install):
    devices = layout["devices"]
    require(len(devices) == 1, f"裸盘镜像仅支持单块磁盘，当前主机声明了 {len(devices)} 块磁盘")
    disk = devices[0]
    require(disk["table"] == "gpt", f"裸盘镜像仅支持 GPT 分区表，当前声明为 {disk['table']}")

    partitions = layout["partitions"]
    mounts = layout["mounts"]
    root_mounts = [m for m in mounts if m["path"] == "/"]
    require(len(root_mounts) == 1, "裸盘镜像布局必须包含恰好一个根挂载 /")
    esp_mounts = [m for m in mounts if m["path"] == "/boot"]
    require(len(esp_mounts) == 1, "裸盘镜像布局必须包含恰好一个 ESP 挂载 /boot")

    root_idx = root_mounts[0]["part"]
    esp_idx = esp_mounts[0]["part"]
    require(root_idx != esp_idx, "根分区与 ESP 不能是同一分区")

    root_part = partitions[root_idx]
    esp_part = partitions[esp_idx]
    require(esp_part["type"] == "esp" and esp_part["fs"] == "vfat", "ESP 必须为 GPT vfat/FAT32 分区")
    require(root_part["type"] == "linux" and root_part["fs"] in ("btrfs", "xfs", "ext4"),
            "根分区必须为 Linux btrfs、xfs 或 ext4")
    require(
        esp_part["num"] == 1 and root_part["num"] == 2,
        f"裸盘镜像要求 ESP 为 1 号分区且根分区为 2 号分区，当前声明为 ESP={esp_part['num']}、根分区={root_part['num']}",
    )

    kernels = install["kernels"]
    min_esp_mib = minimum_raw_esp_mib(len(kernels))
    require(esp_part["size"] != "remaining", "裸盘镜像中 ESP 分区必须指定固定容量，不能使用 :remaining")
    esp_mib = int(esp_part["size"])
    require(esp_mib >= min_esp_mib,
            f"{len(kernels)} 个内核要求 ESP 至少为 {min_esp_mib} MiB，当前声明为 {esp_mib} MiB")

    extras = []
    remaining_extras = 0
    for idx, part in enumerate(partitions):
        if idx in (esp_idx, root_idx):
            continue
        require(part["type"] != "esp", "裸盘镜像仅支持一个 ESP 分区")
        require(
            part["num"] > 2,
            f"裸盘镜像要求附加分区 {part['name']} 位于根分区之后（分区号 > 2），当前声明为 {part['num']}",
        )
        part_mounts = [m for m in mounts if m["part"] == idx]
        if part["fs"] == "btrfs":
            require(all(not m["subvol"] for m in part_mounts),
                    f"暂不支持在裸盘镜像的附加 Btrfs 分区 {part['name']} 中由 systemd-repart 创建自定义子卷")
        if part["fs"] != "swap":
            require(
                len(part_mounts) <= 1,
                f"裸盘镜像的延迟附加分区 {part['name']} 至多只能声明一个挂载点，当前声明了 {len(part_mounts)} 个",
            )
            for mount in part_mounts:
                require(
                    not is_system_mount_path(mount["path"]),
                    f"裸盘镜像不支持将系统关键路径 {mount['path']} 声明为延迟附加分区 {part['name']}",
                )
        is_remaining = part["size"] == "remaining"
        if is_remaining:
            remaining_extras += 1
        extras.append({
            "index": idx,
            "name": part["name"],
            "label": repart_label(part, formatted=True),
            "fs": part["fs"],
            "fslabel": part.get("fslabel", ""),
            "size": part["size"],
            "repart_type": repart_type(part, part_mounts),
            "mounts": part_mounts,
        })

    require(remaining_extras <= 1, "裸盘镜像中至多只能有一个附加分区使用 :remaining")
    require(not (root_part["size"] == "remaining" and remaining_extras > 0),
            "根分区与附加分区不能同时声明为 :remaining")

    root_fixed_mib = None if root_part["size"] == "remaining" else int(root_part["size"])
    repart_files = render_repart_configs(root_part, root_fixed_mib, extras)
    return {
        "schema": 1,
        "disk": disk["name"],
        "esp_index": esp_idx,
        "esp_mib": esp_mib,
        "root_index": root_idx,
        "root_fs": root_part["fs"],
        "root_label": repart_label(root_part),
        "root_fixed_mib": root_fixed_mib,
        "root_grow_remaining": root_part["size"] == "remaining",
        "extras": extras,
        "has_deferred_extras": bool(extras),
        "repart_files": repart_files,
        "has_snapshots": bool(layout.get("snapshots")),
    }


def repart_copy_source(extra):
    if extra["fs"] != "swap" and extra.get("mounts"):
        return extra["mounts"][0]["path"]
    return None


def prepare_repart_copy_sources(root, plan):
    flags = os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW
    for extra in plan["extras"]:
        source = repart_copy_source(extra)
        if source is None:
            continue
        components = source.removeprefix("/").split("/")
        require(source.startswith("/") and all(part not in ("", ".", "..") for part in components),
                f"无效的延迟分区 CopyFiles 来源目录: {source!r}")
        try:
            directory = os.open(root, flags)
            try:
                for part in components:
                    created = False
                    try:
                        child = os.open(part, flags, dir_fd=directory)
                    except FileNotFoundError:
                        try:
                            os.mkdir(part, mode=0o755, dir_fd=directory)
                            created = True
                        except FileExistsError:
                            pass
                        child = os.open(part, flags, dir_fd=directory)
                    os.close(directory)
                    directory = child
                    if created:
                        os.fchmod(directory, 0o755)
            finally:
                os.close(directory)
        except OSError as error:
            raise ImageError(f"无法准备延迟分区 CopyFiles 来源目录 {source!r}: {error}") from error


def render_repart_configs(root_part, root_fixed_mib, extras):
    files = {}
    root_lines = [
        "[Partition]",
        "Type=root",
        f"Label={repart_label(root_part)}",
        "GrowFileSystem=yes",
    ]
    if root_fixed_mib is not None:
        root_lines.append(f"SizeMinBytes={root_fixed_mib}M")
        root_lines.append(f"SizeMaxBytes={root_fixed_mib}M")
    elif extras:
        root_lines.append("Weight=1000")
    files["20-root.conf"] = "\n".join(root_lines) + "\n"

    for offset, extra in enumerate(extras):
        prefix = 30 + offset
        filename = f"{prefix:02d}-{safe_conf_name(extra['name'])}.conf"
        partuuid = extra.get("partuuid", "")
        lines = [
            "[Partition]",
            f"Type={extra['repart_type']}",
            f"Label={extra['label']}",
        ]
        if partuuid:
            lines.append(f"UUID={partuuid}")
        lines.append(f"Format={extra['fs']}")
        if (source := repart_copy_source(extra)) is not None:
            lines.append(f"CopyFiles={source}:/")
        if extra["size"] == "remaining":
            lines.append("Weight=1000")
        else:
            size_mib = int(extra["size"])
            lines.append(f"SizeMinBytes={size_mib}M")
            lines.append(f"SizeMaxBytes={size_mib}M")
        files[filename] = "\n".join(lines) + "\n"
    return files


def assign_extra_uuids(plan):
    for extra in plan["extras"]:
        extra["partuuid"] = str(uuid.uuid4())
    return plan


def compute_root_mib(plan, space_tsv):
    needed_bytes = 0
    for line in Path(space_tsv).read_text(encoding="utf-8").splitlines():
        if not line.strip():
            continue
        _, raw_bytes = line.split("\t", 1)
        needed_bytes += int(raw_bytes)
    budgeted = ceil_div(needed_bytes * ROOT_FACTOR_NUM, ROOT_FACTOR_DEN) + ROOT_MARGIN_MIB * MIB
    raw_mib = max(MIN_ROOT_MIB, ceil_div(budgeted, MIB))
    aligned_mib = ceil_div(raw_mib, ROOT_ALIGN_MIB) * ROOT_ALIGN_MIB
    fixed = plan["root_fixed_mib"]
    if fixed is not None:
        require(
            fixed >= aligned_mib,
            f"声明的根分区容量 {fixed} MiB 小于镜像构建所需最小容量 {aligned_mib} MiB",
        )
    return aligned_mib


def check_required_tools(plan):
    required = [
        "sfdisk",
        "losetup",
        "partx",
        "mkfs.fat",
        "blkid",
        "findmnt",
        "mount",
        "umount",
        "mountpoint",
        "arch-chroot",
        "pacman",
        "pacman-key",
        "bootctl",
        "jq",
        "bsdtar",
        "openssl",
        "chpasswd",
        "unshare",
        "flock",
        "sync",
        "zstd",
        "btrfs" if plan["root_fs"] == "btrfs" else "",
        "mkfs.btrfs" if plan["root_fs"] == "btrfs" else "",
        "mkfs.xfs" if plan["root_fs"] == "xfs" else "",
        "mkfs.ext4" if plan["root_fs"] == "ext4" else "",
    ]
    missing = sorted({tool for tool in required if tool and shutil.which(tool) is None})
    require(not missing, f"构建裸盘镜像缺少以下工具: {', '.join(missing)}")


def blkid_value(device, key):
    return run(["blkid", "-p", "-s", key, "-o", "value", "--", device], capture=True).strip()


def part_device(loop_dev, number):
    sep = "p" if loop_dev[-1].isdigit() else ""
    return f"{loop_dev}{sep}{number}"


def make_gpt_image(image_path, esp_mib, root_mib, root_label, esp_label):
    total_mib = ALIGN_MIB + esp_mib + root_mib + ALIGN_MIB
    with open(image_path, "wb") as handle:
        os.fchmod(handle.fileno(), 0o600)
        handle.truncate(total_mib * MIB)
    esp_start = ALIGN_MIB * MIB // SECTOR
    esp_sectors = esp_mib * MIB // SECTOR
    root_start = esp_start + esp_sectors
    root_sectors = root_mib * MIB // SECTOR
    script = (
        "label: gpt\n"
        "unit: sectors\n"
        f"start={esp_start}, size={esp_sectors}, type={ESP_GUID}, name=\"{esp_label}\"\n"
        f"start={root_start}, size={root_sectors}, type={ROOT_X86_64_GUID}, name=\"{root_label}\"\n"
    )
    proc = subprocess.run(
        ["sfdisk", "--wipe", "always", str(image_path)],
        input=script,
        text=True,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        env={**os.environ, "LC_ALL": "C"},
        check=False,
    )
    require(proc.returncode == 0, f"sfdisk 创建 GPT 分区表失败: {proc.stderr.strip()}")
    return total_mib


def format_partition(dev, fs, label):
    if fs == "vfat":
        cmd = ["mkfs.fat", "-F", "32"]
        if label:
            cmd += ["-n", label]
        cmd.append(dev)
    elif fs == "btrfs":
        cmd = ["mkfs.btrfs", "-q"]
        if label:
            cmd += ["-L", label]
        cmd.append(dev)
    elif fs == "xfs":
        cmd = ["mkfs.xfs", "-q", "-f"]
        if label:
            cmd += ["-L", label]
        cmd.append(dev)
    elif fs == "ext4":
        cmd = ["mkfs.ext4", "-q", "-F"]
        if label:
            cmd += ["-L", label]
        cmd.append(dev)
    else:
        raise ImageError(f"不支持的根文件系统: {fs}")
    run(cmd)


def mount_options_for(mount, is_btrfs=False):
    parts = [opt for opt in mount.get("options", "").split(",") if opt]
    if is_btrfs and mount["subvol"]:
        parts.append(f"subvol={mount['subvol']}")
    return ",".join(parts) if parts else "defaults"


def emit_image_fstab(layout, plan, esp_uuid, root_uuid):
    deferred = {extra["index"]: extra["partuuid"] for extra in plan["extras"]}
    lines = []
    for mount in layout["mounts"]:
        idx = mount["part"]
        part = layout["partitions"][idx]
        fs = part["fs"]
        if fs == "swap":
            target = "none"
            passno = 0
        else:
            target = mount["path"]
            if fs in ("ext4", "vfat"):
                passno = 1 if target == "/" else 2
            else:
                passno = 0
        options = mount_options_for(mount, is_btrfs=(fs == "btrfs"))
        if target == "/":
            option_list = [opt for opt in options.split(",") if opt]
            if "x-systemd.growfs" not in option_list:
                option_list.append("x-systemd.growfs")
            options = ",".join(option_list)
        if fs == "swap" and options == "defaults":
            options = "sw"
        if idx == plan["esp_index"]:
            source = f"UUID={esp_uuid}"
        elif idx == plan["root_index"]:
            source = f"UUID={root_uuid}"
        else:
            source = f"PARTUUID={deferred[idx]}"
        lines.append(f"{source}\t{fstab_escape(target)}\t{fs}\t{fstab_escape(options)}\t0\t{passno}")
    return "\n".join(lines) + "\n"


def publish_image_disks(installer, root, host, layout, plan, esp, system_root):
    fstab_text = emit_image_fstab(layout, plan, esp[0], system_root[0])
    identities = {plan["esp_index"]: esp, plan["root_index"]: system_root}
    identities.update({item["index"]: ("", item["partuuid"]) for item in plan["extras"]})
    records = []
    for index, part in enumerate(layout["partitions"]):
        uuid, partuuid = identities[index]
        records.append("\t".join((plan["disk"], part["name"], part["fs"], uuid, partuuid)))
    binding = "\n".join(records) + "\n"
    with tempfile.NamedTemporaryFile(mode="w", encoding="utf-8") as expected:
        expected.write(fstab_text)
        expected.flush()
        metadata = ["python3", "-I", installer]
        run([*metadata, "fstab", root, expected.name, "write"])
        run([*metadata, "disk-binding", root, host, "write"], input=binding)
        run([*metadata, "fstab", root, expected.name, "verify"])
        run([*metadata, "disk-binding", root, host, "verify"], input=binding)


def write_snapper_configs(root, layout):
    snapshots = layout.get("snapshots", [])
    if not snapshots:
        return
    mounts = layout["mounts"]
    names = []
    needs_timeline = False
    for snap in snapshots:
        name = snap["name"]
        names.append(name)
        source_mount = mounts[snap["source"]]["path"]
        store_mount = mounts[snap["store"]]["path"]
        store_path = root / store_mount.lstrip("/")
        if store_path.is_dir() and not store_path.is_symlink():
            os.chown(store_path, 0, 0)
            os.chmod(store_path, 0o700)
        timeline = snap["timeline"]
        if timeline == "yes":
            needs_timeline = True
        min_age = str(snap["age"])
        content = "\n".join([
            f'SUBVOLUME="{source_mount}"',
            'FSTYPE="btrfs"',
            'ALLOW_USERS=""',
            'ALLOW_GROUPS=""',
            'SYNC_ACL="no"',
            f'TIMELINE_CREATE="{timeline}"',
            f'TIMELINE_CLEANUP="{timeline}"',
            f'TIMELINE_MIN_AGE="{min_age}"',
            f'TIMELINE_LIMIT_HOURLY="{snap["hourly"]}"',
            f'TIMELINE_LIMIT_DAILY="{snap["daily"]}"',
            f'TIMELINE_LIMIT_WEEKLY="{snap["weekly"]}"',
            f'TIMELINE_LIMIT_MONTHLY="{snap["monthly"]}"',
            f'TIMELINE_LIMIT_QUARTERLY="{snap["quarterly"]}"',
            f'TIMELINE_LIMIT_YEARLY="{snap["yearly"]}"',
            'NUMBER_CLEANUP="no"',
            'EMPTY_PRE_POST_CLEANUP="no"',
            "",
        ])
        write_text(root / "etc/snapper/configs" / name, content, 0o640)
    conf_path = root / "etc/conf.d/snapper"
    conf_text = conf_path.read_text(encoding="utf-8") if conf_path.is_file() else ""
    joined = " ".join(names)
    if re.search(r"^SNAPPER_CONFIGS=", conf_text, re.M):
        conf_text = re.sub(r'^SNAPPER_CONFIGS=.*$', f'SNAPPER_CONFIGS="{joined}"', conf_text, flags=re.M)
    else:
        conf_text = (conf_text.rstrip("\n") + "\n" if conf_text else "") + f'SNAPPER_CONFIGS="{joined}"\n'
    write_text(conf_path, conf_text, 0o644)
    run(["arch-chroot", root, "/usr/bin/snapper", "--no-dbus", "list-configs"])
    for name in names:
        run(["arch-chroot", root, "/usr/bin/snapper", "--no-dbus", "-c", name, "list"])
    if needs_timeline:
        run(["systemctl", f"--root={root}", "enable", "snapper-timeline.timer", "snapper-cleanup.timer"])


def write_repart_configs(root, plan):
    repart_files = render_repart_configs(
        {"name": "root", "label": plan["root_label"]},
        plan["root_fixed_mib"],
        plan["extras"],
    )
    repart_root = root / REPART_DIR.lstrip("/")
    repart_root.mkdir(parents=True, exist_ok=True)
    os.chmod(repart_root, 0o755)
    for filename, content in sorted(repart_files.items()):
        write_text(repart_root / filename, content, 0o644)
    if plan["has_deferred_extras"]:
        dropin = root / REPART_DROPIN.lstrip("/")
        write_text(dropin, "[Unit]\nBefore=local-fs-pre.target swap.target\n", 0o644)


def write_target_identity(root, identity_path):
    target = root / "etc/dotm/.current/age.txt"
    data = Path(identity_path).read_bytes()
    with tempfile.NamedTemporaryFile(dir=target.parent, prefix=".dotm-", delete=False) as handle:
        pending = Path(handle.name)
        try:
            os.fchmod(handle.fileno(), 0o600)
            os.fchown(handle.fileno(), 0, 0)
            handle.write(data)
            handle.flush()
            os.fsync(handle.fileno())
            os.replace(pending, target)
        finally:
            pending.unlink(missing_ok=True)


def _extract_apply_errors(raw_path):
    if not raw_path.is_file() or raw_path.stat().st_size == 0:
        return []
    try:
        data = json.loads(raw_path.read_text(encoding="utf-8", errors="replace"))
    except json.JSONDecodeError:
        return []
    if not isinstance(data, dict):
        return []
    messages = []

    def collect(entries):
        if not isinstance(entries, list):
            return
        for item in entries:
            if isinstance(item, str) and item.strip():
                messages.append(item.strip())
            elif isinstance(item, dict):
                msg = item.get("message") or item.get("error") or item.get("detail")
                if isinstance(msg, str) and msg.strip():
                    messages.append(msg.strip())
                else:
                    messages.append(json.dumps(item, ensure_ascii=False))

    collect(data.get("errors"))
    hosts = data.get("hosts")
    if isinstance(hosts, list) and hosts and isinstance(hosts[0], dict):
        collect(hosts[0].get("errors"))
    return messages


def run_install_apply(description, root, install_id, bundle_path, bundle_sha, state_dir):
    raw_out = Path(state_dir) / "configuration.raw"
    err_out = Path(state_dir) / "configuration.err"
    summary_out = Path(state_dir) / "configuration.json"
    host = load_json(description / "install.json")["host"]
    run(["python3", "-I", description / "install_state.py", "begin",
         root, state_dir, host, install_id, bundle_sha])
    script = (
        f'source "$1/apply.sh"; '
        f'install_apply "$2" "$3" "$4" "$5"'
    )
    with open(raw_out, "wb") as stdout_handle, open(err_out, "wb") as stderr_handle:
        proc = subprocess.run(
            ["bash", "-c", script, "dotm-image-apply",
             str(description), str(root), install_id, str(bundle_path), bundle_sha],
            stdout=stdout_handle,
            stderr=stderr_handle,
            env={**os.environ, "LC_ALL": "C"},
            check=False,
        )
    has_raw = raw_out.is_file() and raw_out.stat().st_size > 0
    if proc.returncode == 0 or has_raw:
        run(
            ["python3", "-I", description / "install_state.py", "capture",
             root, state_dir, host, install_id, bundle_sha, raw_out],
            check=(proc.returncode == 0),
        )
    summary_ok = False
    if has_raw:
        res = subprocess.run(
            ["python3", "-I", description / "installer.py", "summarize",
             str(raw_out), str(summary_out), install_id],
            stdout=sys.stderr,
            check=False,
        )
        summary_ok = res.returncode == 0
    if proc.returncode != 0 or not summary_ok:
        details = []
        err_text = err_out.read_text(encoding="utf-8", errors="replace").strip() if err_out.is_file() else ""
        if err_text:
            details.append(err_text)
        details.extend(_extract_apply_errors(raw_out))
        raw_out.unlink(missing_ok=True)
        err_out.unlink(missing_ok=True)
        detail = f": {'; '.join(details)}" if details else ""
        raise ImageError(f"镜像内配置应用失败{detail}")
    raw_out.unlink(missing_ok=True)
    err_out.unlink(missing_ok=True)


def enable_disk_directories(description, root):
    pending = run(["python3", "-I", description / "install_state.py", "disk-directories", root],
                  capture=True).strip()
    require(pending in {"0", "1"}, "无法确认镜像延迟分区目录任务")
    if pending == "1":
        run(["systemctl", f"--root={root}", "enable", DISK_DIRECTORIES_SERVICE])


def build_image(args):
    def _handle_signal(signum, _frame):
        raise SystemExit(128 + signum)

    signal.signal(signal.SIGTERM, _handle_signal)
    signal.signal(signal.SIGHUP, _handle_signal)

    require(os.geteuid() == 0, "构建裸盘镜像需要 root 权限")
    description = Path(args.description).resolve(strict=True)
    resources = Path(args.resources).resolve(strict=True)
    image_path = Path(args.output).resolve()
    layout = load_json(description / "layout.json")
    install = load_json(description / "install.json")
    plan = validate_plan(layout, install)
    assign_extra_uuids(plan)
    check_required_tools(plan)

    work = Path(tempfile.mkdtemp(prefix="dotm-image-"))
    state_dir = work / "state"
    state_dir.mkdir(mode=0o700)
    boot_plan_dir = work / "boot"
    boot_plan_dir.mkdir(mode=0o700)
    root_dir = work / "root"
    root_dir.mkdir(mode=0o755)
    space_tsv = work / "target-space.tsv"
    loop_dev = None
    mounted = []

    try:
        boot_json = run(["python3", "-I", description / "boot.py", "plan",
                         description, description, "uefi", "none"], capture=True)
        boot_plan_path = boot_plan_dir / "boot.json"
        write_text(boot_plan_path, boot_json, 0o600)

        run(["python3", "-I", description / "installer.py", "accounts", description])
        login_out = run(["python3", "-I", description / "installer.py", "login", description], capture=True)
        login_account, login_mode = login_out.strip().split()
        if login_mode == "initial":
            if (description / "initial-password").exists() or (description / "initial-password").is_symlink():
                run(["python3", "-I", description / "installer.py", "validate-password", description, login_account])
            else:
                run(["python3", "-I", description / "installer.py", "password", description, login_account])

        space_out = run(["python3", "-I", description / "mounts.py", "space",
                         resources, description, boot_plan_dir], capture=True)
        write_text(space_tsv, space_out, 0o600)

        esp_part = layout["partitions"][plan["esp_index"]]
        root_part = layout["partitions"][plan["root_index"]]
        root_mib = compute_root_mib(plan, space_tsv)

        print(f"创建裸盘镜像（ESP {plan['esp_mib']} MiB + 根分区 {root_mib} MiB，总计 {ALIGN_MIB + plan['esp_mib'] + root_mib + ALIGN_MIB} MiB）...", file=sys.stderr)
        total_mib = make_gpt_image(image_path, plan["esp_mib"], root_mib, plan["root_label"], esp_part.get("label") or "ESP")

        loop_dev = run(["losetup", "--find", "--show", "--partscan", image_path], capture=True).strip()
        run(["partx", "-u", loop_dev], check=False)
        esp_dev = part_device(loop_dev, esp_part["num"])
        root_dev = part_device(loop_dev, root_part["num"])
        require(Path(esp_dev).is_block_device() and Path(root_dev).is_block_device(),
                f"无法识别镜像分区设备: {esp_dev}, {root_dev}")

        format_partition(esp_dev, "vfat", esp_part.get("fslabel") or "ESP")
        format_partition(root_dev, plan["root_fs"], root_part.get("fslabel") or "ROOT")

        root_mounts = [m for m in layout["mounts"] if m["part"] == plan["root_index"]]
        root_mounts.sort(key=lambda item: (item["path"].count("/"), item["path"]))

        if plan["root_fs"] == "btrfs" and any(m["subvol"] for m in root_mounts):
            top_dir = work / "btrfs-top"
            top_dir.mkdir(mode=0o700)
            run(["mount", "-t", "btrfs", root_dev, top_dir])
            try:
                created = set()
                for m in root_mounts:
                    subvol = m["subvol"]
                    if not subvol or subvol in created:
                        continue
                    sub_path = top_dir / subvol
                    sub_path.parent.mkdir(parents=True, exist_ok=True)
                    run(["btrfs", "subvolume", "create", sub_path])
                    created.add(subvol)
            finally:
                run(["umount", top_dir])

        for m in root_mounts:
            target = root_dir if m["path"] == "/" else root_dir / m["path"].lstrip("/")
            target.mkdir(parents=True, exist_ok=True)
            opts = mount_options_for(m, is_btrfs=(plan["root_fs"] == "btrfs"))
            run(["mount", "-t", plan["root_fs"], "-o", opts, root_dev, target])
            mounted.append(target)

        esp_mount = [m for m in layout["mounts"] if m["part"] == plan["esp_index"]][0]
        boot_dir = root_dir / "boot"
        boot_dir.mkdir(parents=True, exist_ok=True)
        esp_opts = mount_options_for(esp_mount)
        run(["mount", "-t", "vfat", "-o", esp_opts, esp_dev, boot_dir])
        mounted.append(boot_dir)

        esp_uuid = blkid_value(esp_dev, "UUID")
        root_uuid = blkid_value(root_dev, "UUID")
        esp_bytes = plan["esp_mib"] * MIB

        run(["python3", "-I", description / "boot.py", "preflight",
             boot_plan_dir, loop_dev, "format", "--esp-bytes", str(esp_bytes)])
        run(["python3", "-I", description / "boot.py", "bind",
             root_dir, boot_plan_dir, loop_dev])
        run(["python3", "-I", description / "boot.py", "prepare",
             root_dir, boot_plan_dir])

        print("安装 Arch 软件包与配置...", file=sys.stderr)
        resource_out = run(["bash", "-c", 'source "$1/resources.sh"; resources_install "$2" "$1" "$3"',
                            "dotm-image-install", description, resources, root_dir], capture=True)
        resource_sha = resource_out.strip().splitlines()[-1].strip()
        require(bool(re.fullmatch(r"[0-9a-f]{64}", resource_sha)),
                f"无法从 resources_install 读取有效的清单 SHA-256")
        run(["python3", "-I", description / "installer.py", "packages", resources, root_dir])
        run(["python3", "-I", description / "repository.py", "install", description, root_dir])

        write_snapper_configs(root_dir, layout)
        write_repart_configs(root_dir, plan)
        publish_image_disks(description / "installer.py", root_dir, install["host"], layout, plan,
                            (esp_uuid, blkid_value(esp_dev, "PART_ENTRY_UUID")),
                            (root_uuid, blkid_value(root_dev, "PART_ENTRY_UUID")))

        identity_path = description / "identity.txt"
        if identity_path.is_file():
            write_target_identity(root_dir, identity_path)

        install_id = run(["python3", "-I", description / "installer.py", "id"], capture=True).strip()
        bundle_sha = install["bundle_sha256"]
        run_install_apply(description, root_dir, install_id, description / "bundle.tar.zst", bundle_sha, state_dir)
        if plan["has_deferred_extras"]:
            enable_disk_directories(description, root_dir)

        if login_mode == "initial":
            init_pw = description / "initial-password"
            proc = subprocess.run(
                ["chpasswd", "-R", str(root_dir), "-e"],
                input=init_pw.read_bytes(),
                stdout=subprocess.DEVNULL,
                stderr=subprocess.DEVNULL,
                check=False,
            )
            init_pw.unlink(missing_ok=True)
            require(proc.returncode == 0, "无法写入初始密码")
        run(["python3", "-I", description / "installer.py", "login-verify", root_dir, login_account])

        run(["python3", "-I", description / "installer.py", "cleanup-rust",
             resources, root_dir, resource_sha])

        run(["python3", "-I", description / "boot.py", "install",
             root_dir, boot_plan_dir, "--no-variables"], discard_stdout=True)
        run(["python3", "-I", description / "boot.py", "verify",
             root_dir, boot_plan_dir, "--no-variables"], discard_stdout=True)
        print("systemd-boot 安装完成，EFI 回退引导校验通过", file=sys.stderr)

        prepare_repart_copy_sources(root_dir, plan)
        run(["python3", "-I", description / "repository.py", "verify", description, root_dir])
        if identity_path.is_file():
            target_identity = root_dir / "etc/dotm/.current/age.txt"
            info = target_identity.lstat()
            require(stat.S_ISREG(info.st_mode) and (info.st_uid, info.st_gid,
                    stat.S_IMODE(info.st_mode), info.st_nlink) == (0, 0, 0o600, 1)
                    and target_identity.read_bytes() == identity_path.read_bytes(),
                    "目标系统工作区私钥不一致或权限不安全")
        run(["sync", "-f", boot_dir])
        run(["sync", "-f", root_dir])
        for target in reversed(mounted):
            run(["umount", target])
        mounted.clear()
        run(["losetup", "-d", loop_dev])
        loop_dev = None
        os.chmod(image_path, 0o600)
        summary = {
            "schema": 1,
            "total_mib": total_mib,
            "esp_mib": plan["esp_mib"],
            "root_mib": root_mib,
            "root_uuid": root_uuid,
            "esp_uuid": esp_uuid,
            "repart_files": sorted(render_repart_configs(
                {"name": "root", "label": plan["root_label"]},
                plan["root_fixed_mib"],
                plan["extras"],
            )),
            "deferred_extras": [extra["name"] for extra in plan["extras"]],
        }
        sys.stdout.write(json.dumps(summary, ensure_ascii=False) + "\n")
    finally:
        signal.signal(signal.SIGTERM, signal.SIG_IGN)
        signal.signal(signal.SIGHUP, signal.SIG_IGN)
        for target in reversed(mounted):
            subprocess.run(
                ["umount", str(target)],
                stdout=subprocess.DEVNULL,
                stderr=subprocess.DEVNULL,
                check=False,
            )
        if loop_dev:
            subprocess.run(
                ["losetup", "-d", loop_dev],
                stdout=subprocess.DEVNULL,
                stderr=subprocess.DEVNULL,
                check=False,
            )
        (description / "initial-password").unlink(missing_ok=True)
        shutil.rmtree(work, ignore_errors=True)


def main():
    parser = argparse.ArgumentParser(prog="dotm installer image build")
    sub = parser.add_subparsers(dest="action", required=True)
    plan_cmd = sub.add_parser("plan")
    plan_cmd.add_argument("description")
    build_cmd = sub.add_parser("build")
    build_cmd.add_argument("description")
    build_cmd.add_argument("resources")
    build_cmd.add_argument("output")
    args = parser.parse_args()
    os.umask(0o022)
    if args.action == "plan":
        description = Path(args.description)
        plan = validate_plan(load_json(description / "layout.json"), load_json(description / "install.json"))
        sys.stdout.write(json.dumps(plan, ensure_ascii=False) + "\n")
    else:
        build_image(args)


if __name__ == "__main__":
    try:
        main()
    except (ImageError, OSError, ValueError, KeyError, TypeError, subprocess.CalledProcessError) as error:
        print(f"dotm 镜像: {error}", file=sys.stderr)
        sys.exit(1)
