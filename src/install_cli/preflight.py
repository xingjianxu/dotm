"""Validate embedded installation inputs and preview local device bindings."""

import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import runpy
import shutil
import stat
import subprocess
import sys
import tarfile
import tempfile
import textwrap


SHA = re.compile(r"[0-9a-f]{64}")
IDENTITY_LIMIT = 16 * 1024 * 1024


def require(condition, diagnostic):
    if not condition:
        raise ValueError(diagnostic)


def secret_members(install):
    secrets = install["secret_blobs"]
    require(isinstance(secrets, dict), "install.json 中的敏感项引用无效")
    members = {}
    for name, digest in secrets.items():
        require(isinstance(digest, str) and SHA.fullmatch(digest),
                "install.json 中的敏感项摘要无效")
        members.setdefault("blobs/" + digest, name)
    return members


def read_json(directory, basename):
    result = json.loads((directory / basename).read_bytes())
    require(isinstance(result, dict) and type(result.get("schema")) is int
            and result["schema"] == 1, f"{basename} 的 schema 版本不受支持")
    return result


def validate(directory):
    install = read_json(directory, "install.json")
    read_json(directory, "layout.json")
    network = read_json(directory, "network.json")
    requirements = read_json(directory, "requirements.json")
    require(install["host"] == requirements["host"]
            and install["dotm_channel"] == requirements["dotm_channel"],
            "安装描述与软件需求不匹配")
    arch = runpy.run_path(str(directory / "resources.py"))
    arch_mirror = install.get("arch_mirror")
    require(isinstance(arch_mirror, str)
            and arch["normalize_arch_mirror"](arch_mirror) == arch_mirror
            and network.get("arch_mirror") == arch_mirror,
            "install.json 中的 arch_mirror 无效")
    with (directory / "bundle.tar.zst").open("rb") as bundle:
        require(hashlib.file_digest(bundle, "sha256").hexdigest() == install["bundle_sha256"],
                "配置包 SHA-256 校验失败")
    members = secret_members(install)
    recipient = install["age_recipient"]
    if recipient is None:
        require(not members and not (directory / "identity.age").exists(),
                "存在敏感项引用时必须提供工作区公钥")
    else:
        require(isinstance(recipient, str) and recipient.startswith("age1")
                and (directory / "age").is_file() and (directory / "age-keygen").is_file(),
                "缺少工作区公钥或 LiveCD age 工具")
    archive = install["resource_archive_sha256"]
    manifest = install["resource_manifest_sha256"]
    sources = install.get("resource_sources")
    require((archive is None and manifest is None and sources is None)
            or (isinstance(archive, str) and SHA.fullmatch(archive)
                and isinstance(manifest, str) and SHA.fullmatch(manifest)
                and isinstance(sources, dict)),
            "离线资源配对信息无效")


def stage_identity(source, output):
    # Open the selected regular file once. Do not follow a swapped symlink or
    # wait on an unsafe special file supplied as an identity.
    fd = os.open(source, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK | os.O_CLOEXEC)
    with os.fdopen(fd, "rb") as stream:
        info = os.fstat(stream.fileno())
        require(stat.S_ISREG(info.st_mode) and 0 < info.st_size <= IDENTITY_LIMIT,
                "私钥必须是大小受限的普通文件")
        prefix = stream.read(64)
        stream.seek(0)
        remaining = info.st_size
        with output.open("xb") as copy:
            while remaining:
                data = stream.read(min(remaining, 64 * 1024))
                require(data, "读取期间私钥文件发生变化")
                copy.write(data)
                remaining -= len(data)
            require(not stream.read(1), "读取期间私钥文件发生变化")
    sealed = prefix.startswith((b"age-encryption.org/", b"-----BEGIN AGE ENCRYPTED FILE-----"))
    print("sealed" if sealed else "plain")


def single_key(path):
    count = 0
    with path.open("rb") as stream:
        while line := stream.readline(16 * 1024):
            line = line.removesuffix(b"\n").removesuffix(b"\r")
            if not line or line.startswith(b"#"):
                continue
            require(line.startswith(b"AGE-SECRET-KEY-"), "需要一把原生 age 私钥")
            count += 1
    require(count == 1, "需要且仅需要一把原生 age 私钥")


def decrypt_secrets(directory):
    pending = secret_members(read_json(directory, "install.json"))
    if not pending:
        return
    output = directory / "secrets"
    output.mkdir(mode=0o700)
    command = ["zstd", "-q", "-d", "-c", "--", str(directory / "bundle.tar.zst")]
    with subprocess.Popen(command, stdout=subprocess.PIPE) as decompressor:
        try:
            with tarfile.open(fileobj=decompressor.stdout, mode="r|") as archive:
                for entry in archive:
                    name = pending.pop(entry.name, None)
                    if name is None:
                        continue
                    require(entry.isfile(), "密文对象必须是普通文件")
                    with archive.extractfile(entry) as source, tempfile.TemporaryFile(dir=directory) as ciphertext:
                        shutil.copyfileobj(source, ciphertext)
                        ciphertext.seek(0)
                        digest = hashlib.file_digest(ciphertext, "sha256").hexdigest()
                        require("blobs/" + digest == entry.name, "密文对象 SHA-256 校验失败")
                        ciphertext.seek(0)
                        command = [str(directory / "age"), "--decrypt", "--identity",
                                   str(directory / "identity.txt")]
                        with (output / digest).open("xb") as plaintext:
                            result = subprocess.run(command, stdin=ciphertext, stdout=plaintext,
                                                    stderr=subprocess.DEVNULL, check=False)
                        require(result.returncode == 0, f"无法解密引用的敏感项 {name!r}")
            while decompressor.stdout.read(64 * 1024):
                pass
            require(decompressor.wait() == 0 and not pending,
                    "配置包中缺少引用的密文对象")
        finally:
            if decompressor.poll() is None:
                decompressor.kill()


def device_view(path):
    columns = "PATH,TYPE,SIZE,MODEL,SERIAL,WWN,FSTYPE,UUID,PARTLABEL,MOUNTPOINTS"
    result = subprocess.run(["lsblk", "--json", "--tree", "--output", columns, "--", path],
                            capture_output=True, check=False)
    require(result.returncode == 0, "无法读取所选磁盘信息")
    info = json.loads(result.stdout)["blockdevices"]
    require(len(info) == 1 and info[0]["type"] == "disk", "所选设备必须是整盘")
    return info[0]


def preview_software_sources(directory, install, archive):
    channel = install["dotm_channel"]
    if archive:
        print(f"  离线资源已校验: {archive!r}")
        print(f"  资源清单 SHA-256: {install['resource_manifest_sha256']}")
        sources = install["resource_sources"]
        release = sources["dotm"]
        print(f"  dotm 渠道: {channel}，版本: {release['version']}-{release['pkgrel']}")
        print(f"  dotm Git 提交: {release['git_sha']}")
        print(f"  dotm 软件包 SHA-256: {release['sha256']}")
        print(f"  dotm 软件包来源: {release['url']}")
        print(f"  Arch 镜像源: {sources['arch_mirror']}")
        for package in sources["aur"]:
            print(f"  AUR 来源: {package['name']} {package['version']} "
                  f"源自 {package['source']!r} ({package['commit']})")
        for toolchain in sources["rust"]:
            print(f"  Rust 来源: {toolchain['channel']} {toolchain['version']!r} "
                  f"源自 {toolchain['source']!r}")
    else:
        print(f"  dotm 渠道: {channel}（安装时选择发布版）")
        arch = runpy.run_path(str(directory / "resources.py"))
        mirror = arch["arch_mirror_source"](install.get("arch_mirror"))
        print(f"  Arch 镜像源: {mirror}")
        network = read_json(directory, "network.json")
        net = runpy.run_path(str(directory / "network.py"))
        try:
            effective = net["effective_sources"](
                net["parse_sources"](network), network.get("arch_mirror")
            )
        except Exception as error:
            raise ValueError(str(error)) from None
        print(_wrap_field("预计软件源", ", ".join(effective)))
        print("  " + _paint("已跳过网络访问与软件准备", "2"))


def preview_install_policies(directory):
    result = subprocess.run(["tar", "--zstd", "-xOf", directory / "bundle.tar.zst", "manifest.json"],
                            stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, check=False)
    require(result.returncode == 0, "无法从配置包读取安装动作策略")
    declarations = json.loads(result.stdout)["declarations"]
    actions = {}
    for entry in declarations:
        if entry["kind"] != "action":
            continue
        user = entry.get("target_user") or "system"
        name = entry["arguments"][0]
        runs = entry["attributes"].get("on_install") == "run"
        actions[(user, name)] = actions.get((user, name), False) or runs
    for (user, name), runs in sorted(actions.items()):
        if not runs:
            print(f"  安装阶段将跳过动作 {name!r}（{user!r}）")
    connections = read_json(directory, "network.json")["connections"]
    for name, connection in sorted(connections.items()):
        if connection.get("autoconnect") is False:
            print(f"  目标连接 {name!r} 已关闭自动连接")
    print("  安装阶段不执行实时服务状态变更")


def preview_choices(directory, layout):
    disk_count = len(layout["devices"])
    partition_count = len(layout["partitions"])
    mount_count = len(layout["mounts"])

    def read(filename, count, allowed):
        values = (directory / filename).read_text().splitlines()
        require(len(values) == count and all(value in allowed for value in values),
                "磁盘选择预览结果无效")
        return values

    sizes = disk_count + partition_count + mount_count
    default = read("preview-default", sizes, {"keep", "rebuild"})
    alternate = read("preview-alternate", sizes, {"keep", "rebuild"})
    pending = read("preview-pending", disk_count, {"none", "data", "system"})
    labels = {"keep": "保留", "rebuild": "重建"}

    def describe(index, disk):
        first, second = labels[default[index]], labels[alternate[index]]
        if first == second:
            if default[index] == "rebuild" and pending[disk] == "data":
                return "授权数据盘后重建"
            return first
        if pending[disk] == "system":
            return f"已有布局时{first}，系统盘空白时{second}"
        return f"默认{first}，授权数据盘后{second}"

    return (describe,
            lambda part: disk_count + part,
            lambda mount: disk_count + partition_count + mount,
            pending)


def _color_enabled(stream):
    return stream.isatty() and not os.environ.get("NO_COLOR") and os.environ.get("TERM") != "dumb"


def _paint(text, code, stream=None):
    target = sys.stdout if stream is None else stream
    return f"\033[{code}m{text}\033[0m" if _color_enabled(target) and code else text


def _section(title):
    print()
    print(_paint(f"[{title}]", "1;36"))


def _format_size(size):
    if size == "remaining":
        return "剩余空间"
    try:
        mib = int(size)
    except (TypeError, ValueError):
        return str(size)
    if mib >= 1024 and mib % 1024 == 0:
        return f"{mib // 1024} GiB"
    if mib >= 1024:
        return f"{mib / 1024:.1f} GiB"
    return f"{mib} MiB"


def _wrap_field(label, value, width=96):
    prefix = f"  {label}: "
    return textwrap.fill(
        value,
        width=width,
        initial_indent=prefix,
        subsequent_indent="    ",
        break_long_words=False,
        break_on_hyphens=False,
    )


def _format_device_lines(node, indent="    "):
    lines = []
    size = node.get("size") or "?"
    kind = node.get("type") or ""
    details = [part for part in (
        (node.get("model") or "").strip(),
        (node.get("serial") or "").strip(),
        (node.get("fstype") or "").strip(),
        f"label={node['partlabel']}" if node.get("partlabel") else "",
    ) if part]
    mounts = [m for m in (node.get("mountpoints") or []) if m]
    if mounts:
        details.append(f"mounted={','.join(mounts)}")
    suffix = f"  {' '.join(details)}" if details else ""
    lines.append(f"{indent}{node.get('path', '?')}  {size}  {kind}{suffix}")
    for child in node.get("children") or []:
        lines.extend(_format_device_lines(child, indent + "  "))
    return lines


def plan(directory, mode, archive, arguments):
    install = read_json(directory, "install.json")
    layout = read_json(directory, "layout.json")
    requirements = read_json(directory, "requirements.json")
    bindings = dict(value.split("=", 1) for value in arguments.device)
    describe, part_choice, mount_choice, pending = preview_choices(directory, layout)

    title = f"=== dotm 安装预览：{install['host']} ==="
    print(_paint(title, "1"))
    print(_paint("-" * 40, "2"))

    _section("概览")
    mode_label = "离线" if mode == "offline" else "在线"
    print(f"  主机: {install['host']}")
    print(f"  模式: {mode_label}")
    print(f"  配置包 SHA-256: {install['bundle_sha256']}")
    if install["age_recipient"]:
        if (directory / "identity.txt").exists():
            print("  " + _paint("工作区私钥与引用密文: 已验证", "32"))
        else:
            print("  " + _paint("工作区私钥与引用密文: 待解锁", "33"))

    _section("软件")
    preview_software_sources(directory, install, archive)
    print(f"  目标引导器: {install['bootloader']}")
    print(f"  内核: {', '.join(install['kernels'])}")
    if install.get("native_boot"):
        params = " ".join(install["kernel_params"])
        print(_wrap_field("内核参数", params or "（无）"))
    print(_wrap_field("官方软件包", ", ".join(requirements["packages"])))
    if requirements["aur"]:
        print(_wrap_field("AUR 软件包", ", ".join(requirements["aur"])))
    if not archive:
        print("  " + _paint("发布能力、软件包可用性与暂存容量将在现场预检时核对", "2"))

    _section("策略")
    preview_install_policies(directory)
    if install.get("native_boot"):
        print("  " + _paint("原生 systemd-boot 要求新建或授权重建 ESP。保留现有 ESP 时会在写盘前停止。", "33"))

    _section("磁盘")
    used = set()
    for index, disk in enumerate(layout["devices"]):
        if index > 0:
            print()
        name = disk["name"]
        path = bindings.get(name, disk["device"])
        disk_desc = describe(index, index)
        disk_tone = "1;33" if "重建" in disk_desc else "1"
        print("  " + _paint(f"磁盘 {name}（{disk['table']}）: {disk_desc}", disk_tone))
        if pending[index] == "data":
            print("    " + _paint("数据盘擦除授权默认为否", "2"))
        if path == "runtime":
            print("    " + _paint("设备绑定待指定", "33"))
        elif not Path(path).is_block_device():
            require(name not in bindings, f"{name} 的块设备路径无效")
            print("    " + _paint(f"声明设备 {path!r} 当前不可用，待现场核验", "33"))
        else:
            whole = os.stat(path).st_rdev
            require(whole not in used, f"同一块设备被重复绑定（{name}）")
            used.add(whole)
            view = device_view(path)
            print("    现有布局:")
            for line in _format_device_lines(view, indent="      "):
                print(_paint(line, "2"))
            if not view.get("children"):
                print("      " + _paint("（无分区）", "2"))
        for part_index, partition in enumerate(layout["partitions"]):
            if partition["disk"] != index:
                continue
            p_desc = describe(part_choice(part_index), index)
            p_tone = "33" if "重建" in p_desc else ""
            print("    " + _paint(
                f"{partition['name']}: {partition['fs']} {_format_size(partition['size'])}（{p_desc}）",
                p_tone,
            ))
            for mount_index, mount in enumerate(layout["mounts"]):
                if mount["part"] == part_index:
                    m_desc = describe(mount_choice(mount_index), index)
                    m_tone = "33" if "重建" in m_desc else "2"
                    print("      " + _paint(
                        f"{mount['path']!r} {mount['subvol']!r}（{m_desc}）",
                        m_tone,
                    ))
    root, = (index for index, mount in enumerate(layout["mounts"]) if mount["path"] == "/")
    mounts = layout["mounts"]
    if not any(mount["path"] == "/home" for mount in mounts):
        disk = layout["partitions"][mounts[root]["part"]]["disk"]
        print("    " + _paint(
            f"/home 未单独挂载，将随 / 一并处理（{describe(mount_choice(root), disk)}）",
            "33",
        ))

    _section("说明")
    print("  " + _paint("保留的系统根必须为空；保留的文件系统布局与 HOME 属主仍需现场核验。", "2"))
    print("  " + _paint("预览模式已跳过写盘授权与配置应用。", "2"))


def main(argv):
    command, *args = argv
    if command == "validate":
        validate(Path(args[0]))
    elif command == "identity":
        stage_identity(Path(args[0]), Path(args[1]))
    elif command == "single-key":
        single_key(Path(args[0]))
    elif command == "secrets":
        decrypt_secrets(Path(args[0]))
    elif command == "plan":
        directory, mode, archive, *options = args
        parser = argparse.ArgumentParser(prog="bash SCRIPT plan", allow_abbrev=False)
        parser.add_argument("--device", action="append", default=[])
        parser.add_argument("--format-data", action="append", default=[])
        parser.add_argument("--preserve-data", action="store_true")
        parser.add_argument("--keep", action="append", default=[])
        parser.add_argument("--rebuild", action="append", default=[])
        plan(Path(directory), mode, archive, parser.parse_args(options))
    else:
        raise ValueError("未知的预检操作")


if __name__ == "__main__":
    try:
        main(sys.argv[1:])
    except (KeyError, TypeError, ValueError, OSError, tarfile.TarError) as error:
        detail = str(error) if type(error) is ValueError else "无法读取安装数据"
        print(_paint(f"dotm 安装: {detail}", "1;31", stream=sys.stderr), file=sys.stderr)
        sys.exit(1)
