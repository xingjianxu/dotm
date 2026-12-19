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
    require(isinstance(secrets, dict), "invalid secret references in install.json")
    members = {}
    for name, digest in secrets.items():
        require(isinstance(digest, str) and SHA.fullmatch(digest),
                "invalid secret digest in install.json")
        members.setdefault("blobs/" + digest, name)
    return members


def read_json(directory, basename):
    result = json.loads((directory / basename).read_bytes())
    require(isinstance(result, dict) and type(result.get("schema")) is int
            and result["schema"] == 1, f"unsupported {basename} schema")
    return result


def validate(directory):
    install = read_json(directory, "install.json")
    read_json(directory, "layout.json")
    network = read_json(directory, "network.json")
    requirements = read_json(directory, "requirements.json")
    require(install["host"] == requirements["host"]
            and install["dotm_channel"] == requirements["dotm_channel"],
            "installation description and requirements do not match")
    arch = runpy.run_path(str(directory / "resources.py"))
    arch_mirror = install.get("arch_mirror")
    require(isinstance(arch_mirror, str)
            and arch["normalize_arch_mirror"](arch_mirror) == arch_mirror
            and network.get("arch_mirror") == arch_mirror,
            "invalid arch_mirror in install.json")
    with (directory / "bundle.tar.zst").open("rb") as bundle:
        require(hashlib.file_digest(bundle, "sha256").hexdigest() == install["bundle_sha256"],
                "configuration bundle SHA-256 differs")
    members = secret_members(install)
    recipient = install["age_recipient"]
    if recipient is None:
        require(not members and not (directory / "identity.age").exists(),
                "secret references require a workspace public key")
    else:
        require(isinstance(recipient, str) and recipient.startswith("age1")
                and (directory / "age").is_file() and (directory / "age-keygen").is_file(),
                "missing workspace public key or LiveCD age tools")
    archive = install["resource_archive_sha256"]
    manifest = install["resource_manifest_sha256"]
    sources = install.get("resource_sources")
    require((archive is None and manifest is None and sources is None)
            or (isinstance(archive, str) and SHA.fullmatch(archive)
                and isinstance(manifest, str) and SHA.fullmatch(manifest)
                and isinstance(sources, dict)),
            "invalid offline resource pairing")


def stage_identity(source, output):
    # Open the selected regular file once. Do not follow a swapped symlink or
    # wait on an unsafe special file supplied as an identity.
    fd = os.open(source, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK | os.O_CLOEXEC)
    with os.fdopen(fd, "rb") as stream:
        info = os.fstat(stream.fileno())
        require(stat.S_ISREG(info.st_mode) and 0 < info.st_size <= IDENTITY_LIMIT,
                "expected a bounded regular identity file")
        prefix = stream.read(64)
        stream.seek(0)
        remaining = info.st_size
        with output.open("xb") as copy:
            while remaining:
                data = stream.read(min(remaining, 64 * 1024))
                require(data, "identity changed while reading")
                copy.write(data)
                remaining -= len(data)
            require(not stream.read(1), "identity changed while reading")
    sealed = prefix.startswith((b"age-encryption.org/", b"-----BEGIN AGE ENCRYPTED FILE-----"))
    print("sealed" if sealed else "plain")


def single_key(path):
    count = 0
    with path.open("rb") as stream:
        while line := stream.readline(16 * 1024):
            line = line.removesuffix(b"\n").removesuffix(b"\r")
            if not line or line.startswith(b"#"):
                continue
            require(line.startswith(b"AGE-SECRET-KEY-"), "expected one native age private key")
            count += 1
    require(count == 1, "expected exactly one native age private key")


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
                    require(entry.isfile(), "expected a regular encrypted blob")
                    with archive.extractfile(entry) as source, tempfile.TemporaryFile(dir=directory) as ciphertext:
                        shutil.copyfileobj(source, ciphertext)
                        ciphertext.seek(0)
                        digest = hashlib.file_digest(ciphertext, "sha256").hexdigest()
                        require("blobs/" + digest == entry.name, "encrypted blob SHA-256 differs")
                        ciphertext.seek(0)
                        command = [str(directory / "age"), "--decrypt", "--identity",
                                   str(directory / "identity.txt")]
                        with (output / digest).open("xb") as plaintext:
                            result = subprocess.run(command, stdin=ciphertext, stdout=plaintext,
                                                    stderr=subprocess.DEVNULL, check=False)
                        require(result.returncode == 0, f"cannot decrypt referenced secret {name!r}")
            while decompressor.stdout.read(64 * 1024):
                pass
            require(decompressor.wait() == 0 and not pending,
                    "missing encrypted blobs in configuration bundle")
        finally:
            if decompressor.poll() is None:
                decompressor.kill()


def device_view(path):
    columns = "PATH,TYPE,SIZE,MODEL,SERIAL,WWN,FSTYPE,UUID,PARTLABEL,MOUNTPOINTS"
    result = subprocess.run(["lsblk", "--json", "--tree", "--output", columns, "--", path],
                            capture_output=True, check=False)
    require(result.returncode == 0, "cannot read selected disk identity")
    info = json.loads(result.stdout)["blockdevices"]
    require(len(info) == 1 and info[0]["type"] == "disk", "a selected device must be a whole disk")
    return info[0]


def preview_software_sources(directory, install, archive):
    channel = install["dotm_channel"]
    if archive:
        print(f"  Offline resources verified: {archive!r}")
        print(f"  Resource manifest SHA-256: {install['resource_manifest_sha256']}")
        sources = install["resource_sources"]
        release = sources["dotm"]
        print(f"  dotm channel: {channel}, version: {release['version']}-{release['pkgrel']}")
        print(f"  dotm Git commit: {release['git_sha']}")
        print(f"  dotm package SHA-256: {release['sha256']}")
        print(f"  dotm package source: {release['url']}")
        print(f"  Arch mirror: {sources['arch_mirror']}")
        for package in sources["aur"]:
            print(f"  AUR source: {package['name']} {package['version']} "
                  f"from {package['source']!r} at {package['commit']}")
        for toolchain in sources["rust"]:
            print(f"  Rust source: {toolchain['channel']} {toolchain['version']!r} "
                  f"from {toolchain['source']!r}")
    else:
        print(f"  dotm channel: {channel} (release selection pending)")
        arch = runpy.run_path(str(directory / "resources.py"))
        mirror = arch["arch_mirror_source"](install.get("arch_mirror"))
        print(f"  Arch mirror: {mirror}")
        network = read_json(directory, "network.json")
        net = runpy.run_path(str(directory / "network.py"))
        try:
            effective = net["effective_sources"](
                net["parse_sources"](network), network.get("arch_mirror")
            )
        except Exception as error:
            raise ValueError(str(error)) from None
        print(_wrap_field("Expected software sources", ", ".join(effective)))
        print("  " + _paint("Network access and package preparation skipped", "2"))


def preview_install_policies(directory):
    result = subprocess.run(["tar", "--zstd", "-xOf", directory / "bundle.tar.zst", "manifest.json"],
                            stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, check=False)
    require(result.returncode == 0, "cannot read installation action policies from the configuration package")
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
            print(f"  Installation skips action {name!r} ({user!r})")
    connections = read_json(directory, "network.json")["connections"]
    for name, connection in sorted(connections.items()):
        if connection.get("autoconnect") is False:
            print(f"  Target connection {name!r} has autoconnect disabled")
    print("  Live service state changes are skipped during installation")


def preview_choices(directory, layout):
    disk_count = len(layout["devices"])
    partition_count = len(layout["partitions"])
    mount_count = len(layout["mounts"])

    def read(filename, count, allowed):
        values = (directory / filename).read_text().splitlines()
        require(len(values) == count and all(value in allowed for value in values),
                "invalid disk selection preview")
        return values

    sizes = disk_count + partition_count + mount_count
    default = read("preview-default", sizes, {"keep", "rebuild"})
    alternate = read("preview-alternate", sizes, {"keep", "rebuild"})
    pending = read("preview-pending", disk_count, {"none", "data", "system"})

    def describe(index, disk):
        first, second = default[index], alternate[index]
        if first == second:
            if first == "rebuild" and pending[disk] == "data":
                return "rebuild if data disk is authorized"
            return first
        if pending[disk] == "system":
            return f"{first} with an existing layout, {second} if the system disk is blank"
        return f"{first} by default, {second} if data disk is authorized"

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
        return "remaining"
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
        subsequent_indent=" " * len(prefix),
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

    title = f"=== dotm install plan: {install['host']} ==="
    print(_paint(title, "1"))
    print(_paint("-" * len(title), "2"))

    _section("Overview")
    print(f"  Host: {install['host']}")
    print(f"  Mode: {mode}")
    print(f"  Configuration bundle SHA-256: {install['bundle_sha256']}")
    if install["age_recipient"]:
        if (directory / "identity.txt").exists():
            print("  " + _paint("Workspace identity and referenced secrets: verified", "32"))
        else:
            print("  " + _paint("Workspace identity and referenced secrets: unlock pending", "33"))

    _section("Software")
    preview_software_sources(directory, install, archive)
    print(f"  Requested bootloader: {install['bootloader']}")
    print(f"  Kernels: {', '.join(install['kernels'])}")
    if install.get("native_boot"):
        params = " ".join(install["kernel_params"])
        print(_wrap_field("Kernel parameters", params or "(none)"))
    print(_wrap_field("Official packages", ", ".join(requirements["packages"])))
    if requirements["aur"]:
        print(_wrap_field("AUR packages", ", ".join(requirements["aur"])))
    if not archive:
        print("  " + _paint("Release capabilities, package availability, and staging capacity pending live preflight", "2"))

    _section("Policies")
    preview_install_policies(directory)
    if install.get("native_boot"):
        print("  " + _paint("原生 systemd-boot 要求新建或授权重建 ESP。保留现有 ESP 时会在写盘前停止。", "33"))

    _section("Disks")
    used = set()
    for index, disk in enumerate(layout["devices"]):
        if index > 0:
            print()
        name = disk["name"]
        path = bindings.get(name, disk["device"])
        disk_desc = describe(index, index)
        disk_tone = "1;33" if "rebuild" in disk_desc else "1"
        print("  " + _paint(f"Disk {name} ({disk['table']}): {disk_desc}", disk_tone))
        if pending[index] == "data":
            print("    " + _paint("Data disk erase authorization defaults to no", "2"))
        if path == "runtime":
            print("    " + _paint("Device binding pending", "33"))
        elif not Path(path).is_block_device():
            require(name not in bindings, f"invalid block device for {name}")
            print("    " + _paint(f"Declared device {path!r} is unavailable; verification pending", "33"))
        else:
            whole = os.stat(path).st_rdev
            require(whole not in used, f"same block device selected more than once ({name})")
            used.add(whole)
            view = device_view(path)
            print("    Existing layout:")
            for line in _format_device_lines(view, indent="      "):
                print(_paint(line, "2"))
            if not view.get("children"):
                print("      " + _paint("(no partitions)", "2"))
        for part_index, partition in enumerate(layout["partitions"]):
            if partition["disk"] != index:
                continue
            p_desc = describe(part_choice(part_index), index)
            p_tone = "33" if "rebuild" in p_desc else ""
            print("    " + _paint(
                f"{partition['name']}: {partition['fs']} {_format_size(partition['size'])} ({p_desc})",
                p_tone,
            ))
            for mount_index, mount in enumerate(layout["mounts"]):
                if mount["part"] == part_index:
                    m_desc = describe(mount_choice(mount_index), index)
                    m_tone = "33" if "rebuild" in m_desc else "2"
                    print("      " + _paint(
                        f"{mount['path']!r} {mount['subvol']!r} ({m_desc})",
                        m_tone,
                    ))
    root, = (index for index, mount in enumerate(layout["mounts"]) if mount["path"] == "/")
    mounts = layout["mounts"]
    if not any(mount["path"] == "/home" for mount in mounts):
        disk = layout["partitions"][mounts[root]["part"]]["disk"]
        print("    " + _paint(
            f"/home has no separate mount and follows / ({describe(mount_choice(root), disk)})",
            "33",
        ))

    _section("Notes")
    print("  " + _paint("A kept system root must be empty. Retained filesystem layout and HOME ownership still need verification.", "2"))
    print("  " + _paint("Write authorization and configuration application skipped", "2"))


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
        raise ValueError("unknown preflight operation")


if __name__ == "__main__":
    try:
        main(sys.argv[1:])
    except (KeyError, TypeError, ValueError, OSError, tarfile.TarError) as error:
        detail = str(error) if type(error) is ValueError else "cannot read installation data"
        print(_paint(f"dotm install: {detail}", "1;31", stream=sys.stderr), file=sys.stderr)
        sys.exit(1)
