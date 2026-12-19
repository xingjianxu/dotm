"""Check the full installer's mount requirements and budget its target writes."""

from collections import defaultdict
from contextlib import contextmanager
import gzip
import json
import os
from pathlib import Path, PurePosixPath
import re
import runpy
import subprocess
import sys
import tarfile
import tomllib


MIB = 1024**2
BLOCK = 4096
PACKAGE_METADATA = {".BUILDINFO", ".CHANGELOG", ".INSTALL", ".MTREE", ".PKGINFO"}
API_MOUNTS = ("/dev", "/proc", "/run", "/sys", "/tmp")
ARCH_ALIASES = ("/bin", "/sbin", "/lib", "/lib64", "/usr/sbin", "/usr/lib64", "/var/run", "/var/lock")
RUST_STORE = "/var/lib/dotm-install-resources"
STATE_DB = "/var/lib/dotm/state.db"
STATE_DB_FILES = tuple(STATE_DB + suffix for suffix in ("", "-journal", "-wal", "-shm"))
PACMAN_LOCAL = "/var/lib/pacman/local"
PACMAN_KEYRING = "/etc/pacman.d/gnupg"
REQUIRED_WRITE = ("/", "/etc", "/etc/dotm/age", "/etc/pacman.d", "/etc/pacman.d/hooks",
                  PACMAN_KEYRING, "/etc/systemd/system", "/usr", "/usr/bin", "/usr/lib", "/var",
                  "/var/lib", "/var/lib/pacman", PACMAN_LOCAL, "/var/lib/dotm", "/var/lib/dotm-install",
                  "/var/log", "/var/cache", "/var/cache/pacman", "/var/cache/pacman/pkg",
                  "/var/tmp", "/boot")
REQUIRED_EXEC = ("/", "/usr", "/usr/bin", "/usr/lib", "/usr/libexec")
WRITABLE_ESP = {"/efi", "/boot"}
MTREE_ESCAPE = re.compile(rb"\\([0-7]{3})")


def load(path):
    return json.loads(path.read_bytes())


def require(test, reason):
    if not test:
        raise ValueError(reason)


def underneath(path, parent):
    return path == parent or path.startswith(parent.rstrip("/") + "/")


class Layout:
    def __init__(self, path):
        data = load(path)
        self.mounts = data["mounts"]
        self.partitions = data["partitions"]
        self.by_path = {
            row["path"]: idx for idx, row in enumerate(self.mounts) if row["path"].startswith("/")
        }
        self.mount_ancestors = {str(parent) for path in self.by_path for parent in PurePosixPath(path).parents}
        self.options = [set(row["options"].split(",")) for row in self.mounts]
        self.snapshots = data["snapshots"]

    def index(self, path):
        while path not in self.by_path:
            path = path.rsplit("/", 1)[0] or "/"
        return self.by_path[path]

    def check(self, idx, option, path):
        target = self.mounts[idx]["path"]
        description = "read-only (ro)" if option == "ro" else "non-executable (noexec)"
        require(option not in self.options[idx],
                f"mount {target!r} is {description}; installation requires {path!r}")

    def writable(self, idx, path):
        self.check(idx, "ro", path)

    def verify(self):
        require("/" in self.by_path, "installation requires a root mount")
        for path, idx in self.by_path.items():
            for reserved in (*API_MOUNTS, *ARCH_ALIASES):
                require(not underneath(path, reserved),
                        f"installation cannot mount {path!r} separately; {reserved!r} is reserved for Arch or the chroot")
            for reserved in (*STATE_DB_FILES, "/etc/fstab", "/etc/passwd", "/etc/shadow",
                             "/etc/group", "/etc/gshadow", "/etc/dotm/age/keys.txt",
                             "/var/lib/dotm-install/apply.lock", "/var/lib/pacman/db.lck",
                             "/var/log/pacman.log", RUST_STORE):
                require(not underneath(path, reserved),
                        f"installation cannot mount {path!r} separately; it owns {reserved!r}")
            for transaction_store in (PACMAN_LOCAL, PACMAN_KEYRING):
                require(not path.startswith(transaction_store + "/"),
                        f"installation cannot mount {path!r} within the pacman transaction directory {transaction_store!r}")
            if self.snapshots:
                require(not underneath(path, "/var/lib/dotm-disk"),
                        f"installation cannot mount {path!r} separately; Snapper owns '/var/lib/dotm-disk'")
            if self.partitions[self.mounts[idx]["part"]]["type"] == "esp" and path in WRITABLE_ESP:
                self.writable(idx, path)

        writes = REQUIRED_WRITE + (("/var/lib/dotm-disk", "/etc/snapper") if self.snapshots else ())
        for path in writes:
            idx = self.index(path)
            self.writable(idx, path)
            part = self.partitions[self.mounts[idx]["part"]]
            require(part["fs"] != "vfat" or path == "/boot" and part["type"] == "esp",
                    f"mount {self.mounts[idx]['path']!r} needs a Unix filesystem for {path!r}")
        for path in REQUIRED_EXEC:
            self.check(self.index(path), "noexec", path)


@contextmanager
def tar_stream(path):
    if path.suffix != ".zst":
        with tarfile.open(path, mode="r|*") as archive:
            yield archive
        return
    # Keep working with older host Python versions. Reading the first metadata
    # headers need not decompress the rest of a large package.
    with subprocess.Popen(["zstd", "-qdc", "--", path], stdout=subprocess.PIPE,
                          stderr=subprocess.DEVNULL) as stream:
        try:
            with tarfile.open(fileobj=stream.stdout, mode="r|") as archive:
                yield archive
        finally:
            stream.stdout.close()


def package_path(name):
    path = PurePosixPath(os.fsdecode(name))
    require(not path.is_absolute() and ".." not in path.parts, "unsafe path in package inventory")
    if not path.parts or str(path) in PACKAGE_METADATA:
        return None
    return "/" + str(path)


def mtree_records(stream):
    with gzip.GzipFile(fileobj=stream) as records:
        defaults = {}
        for line in records:
            fields = line.split()
            if not fields or fields[0].startswith(b"#"):
                continue
            name, *attributes = fields
            if name == b"/unset":
                for key in attributes:
                    defaults.pop(key, None)
                continue
            entry = {key: value for field in attributes if b"=" in field
                     for key, _, value in (field.partition(b"="),)}
            if name == b"/set":
                defaults.update(entry)
                continue
            path = package_path(MTREE_ESCAPE.sub(lambda m: bytes([int(m[1], 8)]), name))
            if path is None:
                continue
            kind = entry.get(b"type", defaults.get(b"type", b"file"))
            size = int(entry.get(b"size", defaults.get(b"size", b"0"))) if kind == b"file" else 0
            require(size >= 0, "invalid file size in package inventory")
            yield path, kind, size


def package_records(path):
    with tar_stream(path) as archive:
        for item in archive:
            if item.name == ".MTREE":
                with archive.extractfile(item) as metadata:
                    yield from mtree_records(metadata)
                return
            target = package_path(item.name)
            if target is not None:
                kind = b"dir" if item.isdir() else b"file" if item.isfile() else b"link"
                yield target, kind, item.size


def aligned(size):
    return (max(size, 1) + BLOCK - 1) // BLOCK * BLOCK


def rust_expanded(path):
    if path.suffix == ".xz":
        summary = subprocess.run(["xz", "--robot", "--list", "--", path], check=True,
                                 capture_output=True, text=True).stdout
        for line in summary.splitlines():
            fields = line.split("\t")
            if fields[0] == "file":
                return int(fields[4])
        raise ValueError("cannot determine expanded Rust component size")
    with tar_stream(path) as archive:
        return sum(aligned(member.size) for member in archive)


def rust_home_budgets(resources, directory):
    requests = load(directory / "requirements.json")["rust"]
    accounts = load(directory / "accounts.json")
    # Use the same component, target and profile selection as R1, including
    # dated channels and versions sharing a distribution archive.
    rust = runpy.run_path(str(directory / "resources.py"))
    expanded = {}
    result = defaultdict(int)
    for request in requests:
        name = request["account"]
        home = accounts.get(name, {}).get("home") or ("/root" if name == "root" else f"/home/{name}")
        mirror = resources / "rust" / request["mirror"]
        for channel, spec in request["toolchains"].items():
            manifest = tomllib.loads((mirror / rust["rust_manifest_path"](channel)).read_text())
            for _, _, entry in rust["rust_selection"](manifest, spec, channel):
                url = entry.get("xz_url") or entry.get("zst_url") or entry["url"]
                archive = mirror / "dist" / url.split("/dist/", 1)[1]
                if archive not in expanded:
                    expanded[archive] = rust_expanded(archive)
                # rustup can hold a downloaded archive and its temporary
                # extraction while publishing the unpacked toolchain.
                result[home] += 2 * expanded[archive] + aligned(archive.stat().st_size)
    return result


def target_space(resources, directory, boot_directory):
    layout = Layout(directory / "layout.json")
    layout.verify()
    boot = load(boot_directory / "boot.json")
    index = load(resources / "manifest.json")
    totals = defaultdict(int)

    def add(path, size):
        idx = layout.index(path)
        layout.writable(idx, path)
        totals[idx] += size

    for item in index["packages"]:
        try:
            for path, kind, size in package_records(resources / item["file"]):
                # ALPM handles directory attributes as well as file contents.
                add(path, aligned(size))
                if kind != b"dir":
                    require(path not in layout.by_path and path not in layout.mount_ancestors,
                            f"package destination {path!r} conflicts with a declared mount")
                    idx = layout.index(path)
                    fs = layout.partitions[layout.mounts[idx]["part"]]["fs"]
                    require(fs != "vfat" or kind == b"file",
                            f"mount {layout.mounts[idx]['path']!r} cannot store package link {path!r}")
        except (OSError, tarfile.TarError) as error:
            raise ValueError(f"cannot read target file inventory for package {item['name']}") from error

    # ALPM stores local metadata, signatures and file lists. Also leave space
    # for system-generated files and the initial journal.
    add("/", 16 * MIB)
    add(PACMAN_LOCAL, (8 + (len(index["packages"]) + 15) // 16) * MIB)
    add(PACMAN_KEYRING, 8 * MIB)
    add("/var/log", 16 * MIB)
    add("/var/lib/dotm", 16 * MIB)
    esp = boot["esp"]
    images = 256 * MIB * len(boot["kernels"])
    if boot["strategy"] == "systemd-boot-native":
        # Native pacman hooks place generated kernels and initramfs on the ESP.
        add("/boot", esp["minimum_bytes"])
    else:
        add("/var/tmp", images)
        if boot["strategy"] != "systemd-boot-uki" and (not esp or esp["mountpoint"] != "/boot"):
            add("/boot", images)
    if index["rust"]:
        add(RUST_STORE, sum(aligned(item["bytes"]) for item in index["files"]
                             if item["file"].startswith("rust/")))
        for home, size in rust_home_budgets(resources, directory).items():
            add(home + "/.rustup", size)
            layout.check(layout.index(home + "/.rustup/toolchains"), "noexec", home + "/.rustup/toolchains")

    if esp:
        row = layout.index(esp["mountpoint"])
        # B1 already checks usable FAT space, including its expected package
        # and boot artifacts. Only a larger package allocation needs a second check.
        if totals.get(row, 0) <= esp["minimum_bytes"]:
            totals.pop(row, None)
    for mount, size in sorted(totals.items()):
        print(f"{mount}\t{size}")


def main(operation, *args):
    if operation == "layout":
        Layout(Path(args[0])).verify()
    elif operation == "space":
        target_space(*(Path(item) for item in args))
    else:
        raise ValueError("unknown installation mount check")


if __name__ == "__main__":
    try:
        main(*sys.argv[1:])
    except (OSError, ValueError, KeyError, TypeError, IndexError, subprocess.CalledProcessError,
            tarfile.TarError) as error:
        detail = str(error) if type(error) is ValueError else "cannot verify installation mounts or package capacity"
        line = f"dotm install: {detail}"
        if sys.stderr.isatty() and not os.environ.get("NO_COLOR") and os.environ.get("TERM") != "dumb":
            line = f"\033[1;31m{line}\033[0m"
        print(line, file=sys.stderr)
        sys.exit(1)
