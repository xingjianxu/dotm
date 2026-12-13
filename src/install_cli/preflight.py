"""Validate embedded installation inputs and preview local device bindings."""

import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import stat
import subprocess
import sys
import tarfile
import tempfile


SHA = re.compile(r"[0-9a-f]{64}")
IDENTITY_LIMIT = 16 * 1024 * 1024


def require(condition, diagnostic):
    if not condition:
        raise ValueError(diagnostic)


def valid_secret_name(name):
    return isinstance(name, str) and bool(name) and name not in {".", ".."} and "/" not in name and "\0" not in name


def read_json(directory, basename):
    result = json.loads((directory / basename).read_bytes())
    require(isinstance(result, dict) and type(result.get("schema")) is int
            and result["schema"] == 1, f"unsupported {basename} schema")
    return result


def validate(directory):
    install = read_json(directory, "install.json")
    read_json(directory, "layout.json")
    read_json(directory, "network.json")
    requirements = read_json(directory, "requirements.json")
    require(install["host"] == requirements["host"]
            and install["dotm_channel"] == requirements["dotm_channel"],
            "installation description and requirements do not match")
    with (directory / "bundle.tar.zst").open("rb") as bundle:
        require(hashlib.file_digest(bundle, "sha256").hexdigest() == install["bundle_sha256"],
                "configuration bundle SHA-256 differs")
    require(all(valid_secret_name(name) and SHA.fullmatch(digest)
                for name, digest in install["secret_blobs"].items()),
            "invalid secret reference in install.json")
    recipient = install["age_recipient"]
    if recipient is None:
        require(not install["secret_blobs"] and not (directory / "identity.age").exists(),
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
    install = read_json(directory, "install.json")
    secrets = install["secret_blobs"]
    if not secrets:
        return
    output = directory / "secrets"
    output.mkdir(mode=0o700)
    pending = {}
    for name, digest in secrets.items():
        pending.setdefault("blobs/" + digest, []).append(name)
    command = ["zstd", "-q", "-d", "-c", "--", str(directory / "bundle.tar.zst")]
    with subprocess.Popen(command, stdout=subprocess.PIPE) as decompressor:
        try:
            with tarfile.open(fileobj=decompressor.stdout, mode="r|") as archive:
                for entry in archive:
                    names = pending.pop(entry.name, None)
                    if names is None:
                        continue
                    require(entry.isfile(), "expected a regular encrypted blob")
                    with archive.extractfile(entry) as source, tempfile.TemporaryFile(dir=directory) as ciphertext:
                        shutil.copyfileobj(source, ciphertext)
                        ciphertext.seek(0)
                        digest = hashlib.file_digest(ciphertext, "sha256").hexdigest()
                        require("blobs/" + digest == entry.name, "encrypted blob SHA-256 differs")
                        for name in names:
                            ciphertext.seek(0)
                            command = [str(directory / "age"), "--decrypt", "--identity",
                                       str(directory / "identity.txt")]
                            with (output / name).open("xb") as plaintext:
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
        print(f"Offline resources verified: {archive!r}")
        print(f"Resource manifest SHA-256: {install['resource_manifest_sha256']}")
        sources = install["resource_sources"]
        release = sources["dotm"]
        print(f"dotm channel: {channel}, version: {release['version']}-{release['pkgrel']}")
        print(f"dotm Git commit: {release['git_sha']}")
        print(f"dotm package SHA-256: {release['sha256']}")
        print(f"dotm package source: {release['url']}")
        print(f"Arch snapshot: {sources['arch_snapshot']} from " +
              ", ".join(repr(source) for source in sources["arch_sources"]))
        for package in sources["aur"]:
            print(f"AUR source: {package['name']} {package['version']} "
                  f"from {package['source']!r} at {package['commit']}")
        for toolchain in sources["rust"]:
            print(f"Rust source: {toolchain['channel']} {toolchain['version']!r} "
                  f"from {toolchain['source']!r}")
    else:
        print(f"dotm channel: {channel} (release selection pending)")
        print("Arch snapshot selection and software versions pending")
        network = read_json(directory, "network.json")
        print("Expected software sources: " + ", ".join(network["sources"]))
        print("Network access and package preparation skipped")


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


def plan(directory, mode, archive, arguments):
    install = read_json(directory, "install.json")
    layout = read_json(directory, "layout.json")
    requirements = read_json(directory, "requirements.json")
    devices = {device["name"]: device for device in layout["devices"]}
    system_mount, = [mount for mount in layout["mounts"] if mount["path"] == "/"]
    system_partition = layout["partitions"][system_mount["part"]]
    system_disk = layout["devices"][system_partition["disk"]]["name"]
    bindings = {}
    for value in arguments.device:
        disk, separator, path = value.partition("=")
        require(separator and disk in devices and disk not in bindings and path.startswith("/"),
                "--device requires one DISK=/absolute/path per named runtime disk")
        require(devices[disk]["device"] == "runtime", f"device for {disk} is fixed by the layout")
        bindings[disk] = path
    format_disks = set(arguments.format_data)
    require(len(format_disks) == len(arguments.format_data) and format_disks <= devices.keys()
            and system_disk not in format_disks, "--format-data requires distinct named data disks")
    require(not (format_disks and arguments.preserve_data),
            "--preserve-data and --format-data are mutually exclusive")

    choices = {}
    for action, requested in (("keep", arguments.keep), ("rebuild", arguments.rebuild)):
        for item in requested:
            require(item not in choices, f"conflicting or duplicate selection for {item}")
            fields = item.split("/")
            require(1 <= len(fields) <= 3 and fields[0] in devices,
                    f"unknown disk selection {item}")
            chosen = devices[fields[0]]
            idx = layout["devices"].index(chosen)
            if len(fields) >= 2:
                part = next((i for i, spec in enumerate(layout["partitions"])
                             if spec["disk"] == idx and spec["name"] == fields[1]), None)
                require(part is not None, f"unknown partition selection {item}")
                if len(fields) == 3:
                    require(any(mount["part"] == part and mount["subvol"] == fields[2]
                                for mount in layout["mounts"]), f"unknown subvolume selection {item}")
            choices[item] = action

    print(f"Host: {install['host']}")
    print(f"Mode: {mode}")
    print(f"Configuration bundle SHA-256: {install['bundle_sha256']}")
    preview_software_sources(directory, install, archive)
    print(f"Requested bootloader: {install['bootloader']}")
    print(f"Kernels: {', '.join(install['kernels'])}")
    print(f"Official packages: {', '.join(requirements['packages'])}")
    if requirements["aur"]:
        print(f"AUR packages: {', '.join(requirements['aur'])}")
    if not archive:
        print("Release capabilities, package availability, and staging capacity pending live preflight")
    preview_install_policies(directory)
    if install["age_recipient"]:
        print("Workspace identity and referenced secrets: " +
              ("verified" if (directory / "identity.txt").exists() else "unlock pending"))

    used = set()
    for index, disk in enumerate(layout["devices"]):
        name = disk["name"]
        path = bindings.get(name, disk["device"])
        if name in choices:
            action = f"explicit {choices[name]} request; compatibility and authorization pending"
        elif name == system_disk:
            action = "system root rebuild by default; layout and authorization pending"
        elif name in format_disks:
            action = "data rebuild requested; confirmation pending"
        elif arguments.preserve_data:
            action = "preserve data"
        else:
            action = "preserve data by default; confirmation pending"
        print(f"Disk {name} ({disk['table']}): {action}")
        if path == "runtime":
            print("  Device binding pending")
        elif not Path(path).is_block_device():
            require(name not in bindings, f"invalid block device for {name}")
            print(f"  Declared device {path!r} is unavailable; verification pending")
        else:
            whole = os.stat(path).st_rdev
            require(whole not in used, f"same block device selected more than once ({name})")
            used.add(whole)
            print("  Existing layout: " + json.dumps(device_view(path), ensure_ascii=True))
        for part_index, partition in enumerate(layout["partitions"]):
            if partition["disk"] != index:
                continue
            part_name = f"{name}/{partition['name']}"
            disposition = choices.get(part_name, choices.get(name))
            if disposition is None:
                if name in format_disks:
                    disposition = "rebuild requested"
                elif partition is system_partition and not system_mount["subvol"]:
                    disposition = "rebuild system root by default"
                else:
                    disposition = "keep with a compatible existing layout"
            print(f"  {partition['name']}: {partition['fs']} {partition['size']} ({disposition})")
            for mount in layout["mounts"]:
                if mount["part"] != part_index:
                    continue
                mount_choice = choices.get(f"{part_name}/{mount['subvol']}") if mount["subvol"] else None
                if mount is system_mount and mount["subvol"] and mount_choice is None:
                    mount_choice = "rebuild system root by default"
                print(f"    {mount['path']!r} {mount['subvol']!r} ({mount_choice or disposition})")
    if not any(mount["path"] == "/home" for mount in layout["mounts"]):
        print("  /home is part of the system root and follows its rebuild")
    for item, action in choices.items():
        print(f"Requested {action} {item}; layout compatibility and authorization pending")
    print("Write authorization and configuration application skipped")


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
        parser = argparse.ArgumentParser(prog="dotm install plan", allow_abbrev=False)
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
        print(f"dotm install: {detail}", file=sys.stderr)
        sys.exit(1)
