"""Prepare, transport and install an Arch LiveCD package transaction."""
import argparse
import base64
from concurrent.futures import ThreadPoolExecutor
from contextlib import contextmanager
import datetime
import hashlib
import ipaddress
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
import tomllib
from urllib.parse import quote, unquote_to_bytes, urlencode, urlsplit


ARCH = "x86_64"
DEFAULT_ARCH_MIRROR = "https://mirrors.tuna.tsinghua.edu.cn/archlinux/$repo/os/$arch"
RUST_HOST = "x86_64-unknown-linux-gnu"
RUST_SOURCES = {
    "official": "https://static.rust-lang.org",
    "tuna": "https://mirrors.tuna.tsinghua.edu.cn/rustup",
}
ARCHIVE_LIMIT = 64 * 1024**3
FILE_LIMIT = 8 * 1024**3
INDEX_LIMIT = 8 * 1024**2
PACMAN_XFER_LIMIT = 67108864
MANIFEST = "manifest.json"
PUBLIC_KEY = "transaction.gpg"
RELEASE = "https://github.com/xingjianxu/dotm/releases/download/"
BASE = ("base", "archlinux-keyring")
SAFE_NAME = r"[A-Za-z0-9@_+][A-Za-z0-9@._+:-]*"
PKG_NAME = r"[A-Za-z0-9@_+][A-Za-z0-9@._+-]*"
PKG_VERSION = r"[A-Za-z0-9][A-Za-z0-9@._+:-]*"
DEP_NAME = rf"({PKG_NAME})(?:([<>=]=?)({PKG_VERSION}))?"
SHA = r"[a-f0-9]{64}"
LOCAL_CONF = """[options]
Architecture = x86_64
SigLevel = Required DatabaseOptional TrustedOnly
LocalFileSigLevel = Required TrustedOnly
CheckSpace
"""


def require(condition, message):
    if not condition:
        raise ValueError(message)


def valid(pattern, value):
    return isinstance(value, str) and re.fullmatch(pattern, value) is not None


def unique_object(entries):
    result = {}
    for name, value in entries:
        require(name not in result, "duplicate JSON key")
        result[name] = value
    return result


def parse_json(raw):
    def invalid_constant(_):
        raise ValueError("invalid JSON constant")

    return json.loads(raw.decode("utf-8"), object_pairs_hook=unique_object,
                      parse_constant=invalid_constant)


def json_bytes(data):
    return json.dumps(data, sort_keys=True, separators=(",", ":"), ensure_ascii=False,
                      allow_nan=False).encode("utf-8") + b"\n"


def sha_bytes(data):
    return hashlib.sha256(data).hexdigest()


@contextmanager
def regular(path, limit=FILE_LIMIT):
    flags = os.O_RDONLY | os.O_NONBLOCK | os.O_NOFOLLOW | os.O_CLOEXEC
    with os.fdopen(os.open(path, flags), "rb") as stream:
        info = os.fstat(stream.fileno())
        require(stat.S_ISREG(info.st_mode) and info.st_nlink == 1 and info.st_size <= limit,
                f"expected a bounded regular file: {path.name}")
        yield stream, info.st_size


def read_file(path, limit=INDEX_LIMIT):
    with regular(path, limit) as (stream, size):
        data = stream.read(limit + 1)
        require(len(data) == size, f"file changed while reading: {path.name}")
        return data


def digest_stream(stream, size, target=None):
    digest = hashlib.sha256()
    remaining = size
    while remaining:
        data = stream.read(min(remaining, 1024**2))
        require(data, "truncated resource data")
        digest.update(data)
        if target is not None:
            target.write(data)
        remaining -= len(data)
    return digest.hexdigest()


def file_digest(path, limit=FILE_LIMIT):
    with regular(path, limit) as (stream, size):
        digest = digest_stream(stream, size)
        require(not stream.read(1), f"file changed while hashing: {path.name}")
        return size, digest


def relative_path(name):
    return isinstance(name, str) and len(name) <= 240 and all(
        valid(SAFE_NAME, part) for part in name.split("/")
    )


def rust_manifest_path(channel):
    dated = re.fullmatch(r"(stable|beta|nightly)-(\d{4}-\d{2}-\d{2})", channel)
    if dated:
        day = datetime.date.fromisoformat(dated[2])
        return f"dist/{day}/channel-rust-{dated[1]}.toml"
    return f"dist/channel-rust-{channel}.toml"


def rust_manifest_source(mirror, channel):
    relative = rust_manifest_path(channel)
    return relative, f"{RUST_SOURCES[mirror]}/{relative}"


def rust_manifest_sources(requests):
    return sorted({
        rust_manifest_source(request["mirror"], channel)[1]
        for request in requests
        for channel in request["toolchains"]
    })


def requirements(path):
    data = parse_json(read_file(path / "requirements.json"))
    require(isinstance(data, dict) and type(data.get("schema")) is int and data["schema"] == 1
            and isinstance(data.get("host"), str) and data["host"],
            "invalid requirements schema or host")
    for kind in ("packages", "aur"):
        require(isinstance(data.get(kind), list) and
                all(valid(PKG_NAME, name) for name in data[kind]), f"invalid {kind} requirements")
    require(set(data["packages"]).isdisjoint(data["aur"]) and "dotm" not in data["aur"],
            "package names overlap official, AUR, or dotm inputs")
    require(isinstance(data.get("rust"), list), "invalid Rust requirements")
    for request in data["rust"]:
        require(isinstance(request, dict) and request.get("mirror") in RUST_SOURCES
                and isinstance(request.get("toolchains"), dict)
                and request.get("default_toolchain") in request["toolchains"],
                "invalid Rust toolchain defaults")
        for channel, spec in request["toolchains"].items():
            require(valid(r"(?:stable|beta|nightly)(?:-\d{4}-\d{2}-\d{2})?|\d+\.\d+(?:\.\d+)?",
                          channel)
                    and isinstance(spec, dict) and spec.get("profile") in ("default", "minimal"),
                    "invalid Rust channel or profile")
            rust_manifest_path(channel)
            for kind, pattern in (
                ("components", r"[a-z0-9]+(?:[-_][a-z0-9]+)*"),
                ("targets", r"[a-z0-9_]+(?:-[a-z0-9_.]+)+"),
            ):
                require(isinstance(spec.get(kind), list) and all(valid(pattern, x) for x in spec[kind]),
                        f"invalid Rust {kind}")
    caps = data.get("required_capabilities", [])
    require(isinstance(caps, list) and all(valid(r"[a-z0-9][a-z0-9._-]*", cap) for cap in caps),
            "invalid required dotm capabilities")
    selector = data.get("dotm_channel", "latest")
    require(selector in ("latest", "stable") or valid(r"v\d+\.\d+\.\d+", selector),
            "invalid dotm channel")
    return data


def release_filename(release, req):
    require(isinstance(release, dict) and type(release.get("schema")) is int and release["schema"] == 1
            and release.get("arch") == ARCH and valid(SHA, release.get("sha256"))
            and valid(r"[a-f0-9]{40}", release.get("git_sha"))
            and valid(PKG_VERSION, release.get("version"))
            and type(release.get("pkgrel")) is int and release["pkgrel"] > 0,
            "invalid verified dotm release")
    version, tag, commit = release["version"], release.get("tag"), release["git_sha"]
    selector = req.get("dotm_channel")
    if tag == "arch-master-" + commit:
        require(selector in (None, "latest") and
                valid(r"\d+\.\d+\.\d+\.r[1-9]\d*\.g" + commit[:12], version),
                "dotm release does not match latest channel")
    else:
        require(tag == "v" + version and valid(r"\d+\.\d+\.\d+", version)
                and selector in (None, "stable", tag), "dotm release does not match formal channel")
    filename = f"dotm-{version}-{release['pkgrel']}-{ARCH}.pkg.tar.zst"
    require(release.get("url") == f"{RELEASE}{tag}/{filename}", "invalid dotm release URL")
    caps = release.get("capabilities")
    require(isinstance(caps, list) and all(valid(r"[a-z0-9][a-z0-9._-]*", cap) for cap in caps)
            and len(set(caps)) == len(caps)
            and set(req.get("required_capabilities", [])) <= set(caps),
            "dotm release lacks required capabilities")
    return filename


def manifest(raw, req=None):
    index = parse_json(raw)
    arch_mirror = index.get("arch_mirror")
    try:
        valid_mirror = isinstance(arch_mirror, str) and normalize_arch_mirror(arch_mirror) == arch_mirror
    except ValueError:
        valid_mirror = False
    require(isinstance(index, dict) and type(index.get("schema")) is int
            and index["schema"] == 1 and index.get("arch") == ARCH
            and valid(SHA, index.get("requirements_sha256"))
            and valid_mirror,
            "invalid resource schema, architecture or mirror")
    if req is not None:
        require(index["requirements_sha256"] == sha_bytes(json_bytes(req)),
                "resources belong to a different requirements document")
    require(isinstance(index.get("files"), list) and isinstance(index.get("packages"), list)
            and isinstance(index.get("rust"), list), "invalid resource lists")
    files = {}
    for item in index["files"]:
        name = item.get("file") if isinstance(item, dict) else None
        require(relative_path(name) and name != MANIFEST and name not in files
                and type(item.get("bytes")) is int and 0 < item["bytes"] <= FILE_LIMIT
                and valid(SHA, item.get("sha256")), "invalid or repeated resource file")
        files[name] = item
    for name in files:
        require(not any(str(parent) in files for parent in Path(name).parents),
                "resource file is also a parent directory")
    require(sum(item["bytes"] for item in files.values()) <= ARCHIVE_LIMIT,
            "resources exceed supported total size")

    claimed = {PUBLIC_KEY}
    filename = release_filename(index.get("dotm"), req or {})
    require(files.get(f"packages/{filename}", {}).get("sha256") == index["dotm"]["sha256"],
            "dotm archive differs from the verified release")
    names = set()
    for package in index["packages"]:
        name = package.get("name") if isinstance(package, dict) else None
        archive = package.get("file") if isinstance(package, dict) else None
        require(valid(PKG_NAME, name) and name not in names
                and valid(PKG_VERSION, package.get("version"))
                and package.get("arch") in (ARCH, "any")
                and relative_path(archive) and archive.startswith("packages/")
                and archive.count("/") == 1 and archive not in claimed
                and package.get("signature") == archive + ".sig"
                and isinstance(package.get("source"), str),
                "invalid or repeated resource package")
        origin = package.get("origin")
        if origin == "official":
            require(package.get("repository") in ("core", "extra", "multilib") and name != "dotm",
                    "invalid official repository")
        elif origin == "aur":
            require(valid(PKG_NAME, package.get("pkgbase"))
                    and valid(r"[a-f0-9]{40}", package.get("commit"))
                    and valid(SHA, package.get("source_sha256"))
                    and valid(SHA, package.get("build_lock"))
                    and isinstance(package.get("build_dependencies"), dict)
                    and all(valid(PKG_NAME, dependency) and valid(PKG_VERSION, version)
                            for dependency, version in package["build_dependencies"].items()),
                    "missing AUR build provenance")
        else:
            require(origin == "dotm" and name == "dotm" and archive == f"packages/{filename}"
                    and package["arch"] == ARCH
                    and package["version"] == f"{index['dotm']['version']}-{index['dotm']['pkgrel']}"
                    and package["source"] == index["dotm"]["url"], "invalid dotm package entry")
        names.add(name)
        claimed.update((archive, package["signature"]))
    missing = sorted((set(BASE) | {"dotm", "glibc"}) - names)
    require(not missing, f"base transaction is incomplete (missing packages: {', '.join(missing)})")
    for item in index["rust"]:
        name = item.get("file") if isinstance(item, dict) else None
        require(relative_path(name) and name.startswith(("rust/official/dist/", "rust/tuna/dist/"))
                and name not in claimed and isinstance(item.get("source"), str),
                "invalid or repeated Rust resource")
        claimed.add(name)
    require(claimed == files.keys(), "manifest contains missing or unclaimed files")
    return index, files


def tree_files(path):
    require(path.is_dir() and not path.is_symlink(), "expected a resource directory")

    def inaccessible(error):
        raise error

    found = set()
    for parent, dirs, entries in os.walk(path, onerror=inaccessible, followlinks=False):
        parent = Path(parent)
        require(all(not (parent / name).is_symlink() for name in dirs),
                "symbolic link in resource directory")
        require(entries or dirs, "empty directory in resources")
        found.update((parent / name).relative_to(path).as_posix() for name in entries)
    return found


def check(path, req=None):
    raw = read_file(path / MANIFEST)
    index, files = manifest(raw, req)
    require(tree_files(path) == set(files) | {MANIFEST}, "missing or extra resource files")
    for name, item in files.items():
        require(file_digest(path / name) == (item["bytes"], item["sha256"]),
                f"resource digest or size differs: {name}")
    return index, sha_bytes(raw)


def new_destination(destination):
    require(not os.path.lexists(destination) and destination.parent.is_dir(),
            f"output must have an existing parent and must not already exist: {destination}")


def publish(staged, destination):
    # Linux renameat2 keeps concurrent writers from overwriting either output.
    import ctypes
    libc = ctypes.CDLL(None, use_errno=True)
    if libc.renameat2(-100, os.fsencode(staged), -100, os.fsencode(destination), 1) != 0:
        raise OSError(ctypes.get_errno(), "could not publish output", destination)


def write_resource_tar(path, stream):
    names = tree_files(path) - {MANIFEST}
    with tarfile.open(fileobj=stream, mode="w|", format=tarfile.USTAR_FORMAT) as tar:
        for name in [MANIFEST, *sorted(names)]:
            with regular(path / name) as (source, size):
                entry = tarfile.TarInfo(name)
                entry.mode = 0o600
                entry.size = size
                tar.addfile(entry, source)


def pack(path, archive):
    _, digest = check(path)
    new_destination(archive)
    with tempfile.TemporaryDirectory(prefix=".dotm-pack-", dir=archive.parent) as workspace:
        staged = Path(workspace) / "archive"
        with staged.open("xb") as stream, subprocess.Popen(
                ["zstd", "-q", "-c"], stdin=subprocess.PIPE, stdout=stream) as compressor:
            write_resource_tar(path, compressor.stdin)
            compressor.stdin.close()
            require(compressor.wait() == 0, "could not compress resource archive")
        publish(staged, archive)
    return digest


def archive_member(stream):
    header = stream.read(512)
    require(len(header) == 512, "resource tar header is truncated")
    if not any(header):
        return None
    require(header[257:265] == tarfile.POSIX_MAGIC and header[156:157] == tarfile.REGTYPE,
            "resource archive must contain only regular ustar files")
    member = tarfile.TarInfo.frombuf(header, "ascii", "strict")
    require(relative_path(member.name) and 0 < member.size <= FILE_LIMIT and not member.linkname,
            "unsafe resource archive member")
    return member


def consume_padding(stream, size):
    padding = -size % 512
    data = stream.read(padding)
    require(len(data) == padding and not any(data), "invalid resource tar padding")


def extract(stream, staged, expected, req):
    entry = archive_member(stream)
    require(entry is not None and entry.name == MANIFEST and entry.size <= INDEX_LIMIT,
            "resource archive must start with manifest.json")
    raw = stream.read(entry.size)
    require(len(raw) == entry.size and sha_bytes(raw) == expected,
            "resource manifest digest does not match the install script")
    _, files = manifest(raw, req)
    require(sum(item["bytes"] for item in files.values()) <= shutil.disk_usage(staged).free,
            "insufficient staging space for resource archive")
    consume_padding(stream, entry.size)
    (staged / MANIFEST).write_bytes(raw)
    for _ in range(len(files)):
        entry = archive_member(stream)
        require(entry is not None and entry.name in files, "unexpected or repeated archive member")
        item = files.pop(entry.name)
        require(entry.size == item["bytes"], f"archive member size differs: {entry.name}")
        target = staged / entry.name
        target.parent.mkdir(parents=True, exist_ok=True)
        with target.open("xb") as output:
            require(digest_stream(stream, entry.size, output) == item["sha256"],
                    f"archive member digest differs: {entry.name}")
        consume_padding(stream, entry.size)
    require(archive_member(stream) is None, "extra archive member")
    trailer = stream.read(tarfile.RECORDSIZE + 1)
    require(512 <= len(trailer) <= tarfile.RECORDSIZE and len(trailer) % 512 == 0
            and not any(trailer), "invalid resource archive trailer")


@contextmanager
def extract_destination(destination):
    new_destination(destination)
    with tempfile.TemporaryDirectory(prefix=".dotm-unpack-", dir=destination.parent) as workspace:
        staged = Path(workspace) / "resources"
        staged.mkdir(mode=0o700)
        yield staged
        publish(staged, destination)


def unpack(archive, expected, req, destination):
    require(valid(SHA, expected), "expected the trusted resource manifest SHA-256")
    with extract_destination(destination) as staged:
        with regular(archive, ARCHIVE_LIMIT) as (source, _), subprocess.Popen(
                ["zstd", "-q", "-d", "-c"], stdin=source, stdout=subprocess.PIPE) as decompressor:
            try:
                extract(decompressor.stdout, staged, expected, req)
                require(decompressor.wait() == 0, "could not decompress resource archive")
            finally:
                if decompressor.poll() is None:
                    decompressor.kill()
    return expected


def run(args, *, capture=False, offline=False, env=None, **kwargs):
    if offline:
        args = ["unshare", "--net", "--", *args]
    if env is None:
        env = {"PATH": "/usr/bin:/bin", "LC_ALL": "C", "HOME": "/root"}
    output = subprocess.run([os.fspath(arg) for arg in args], env=env,
                            stdin=subprocess.DEVNULL, text=True, check=True,
                            stdout=subprocess.PIPE if capture else sys.stderr, **kwargs)
    return output.stdout if capture else ""


def native_arch():
    release = Path("/usr/lib/os-release")
    require(sys.platform == "linux" and os.uname().machine == ARCH and
            release.is_file() and any(line in ("ID=arch", 'ID="arch"')
                                     for line in release.read_text().splitlines()),
            "resource preparation and installation require native Arch Linux x86_64")


def scratch_directory():
    selected = os.environ.get("DOTM_ARCH_WORK_DIR")
    if selected is None:
        return "/var/tmp"
    root = Path(selected)
    require(root.is_absolute() and root.is_dir() and root.resolve() == root and
            not any(ord(char) < 32 for char in selected),
            "DOTM_ARCH_WORK_DIR must be a canonical absolute directory")
    info = root.stat()
    require(info.st_uid == 0 and stat.S_IMODE(info.st_mode) == 0o700,
            "DOTM_ARCH_WORK_DIR must be a private root directory (mode 0700)")
    return root


def root_arch(*commands):
    native_arch()
    require(os.geteuid() == 0, "this operation requires root on Arch Linux")
    for command in commands:
        require(Path(f"/usr/bin/{command}").is_file(), f"missing Arch command: {command}")


def download(url, path, limit=FILE_LIMIT, *, archive=False):
    scheme = urlsplit(url).scheme
    require(scheme == "https" or (archive and scheme == "file"), "unsupported resource source")
    try:
        run(["curl", "--disable", "--fail", "--silent", "--show-error", "--location",
             "--proto", "=https,file" if archive else "=https", "--proto-redir", "=https",
             "--connect-timeout", "20", "--retry", "2", "--retry-delay", "1",
             "--max-time", "1200", "--max-filesize", str(limit), "--output", path, "--", url])
    except subprocess.CalledProcessError as error:
        raise ValueError(f"could not download required resource: {url}") from error
    with regular(path, limit) as (_, size):
        require(size > 0, f"empty download: {path.name}")


@contextmanager
def key_home(path, *, official=False):
    path.mkdir(mode=0o700)
    try:
        if official:
            for action in (["--init"], ["--populate", "archlinux"]):
                run(["pacman-key", "--gpgdir", path, *action], offline=True)
        yield path
    finally:
        run(["gpgconf", "--homedir", path, "--kill", "all"])


def gpg(home, *args):
    return run(["gpg", "--no-options", "--homedir", home, "--batch",
                "--no-auto-key-retrieve", "--status-fd", "1", *args],
               capture=True, offline=True)


def signing_key(home, public):
    status = gpg(home, "--pinentry-mode", "loopback", "--passphrase", "",
                 "--quick-gen-key", "dotm LiveCD transaction", "ed25519", "sign", "0")
    fingerprint, = [line.split()[-1] for line in status.splitlines()
                    if line.startswith("[GNUPG:] KEY_CREATED ")]
    gpg(home, "--output", public, "--export", fingerprint)
    return fingerprint


def sign(home, key, path):
    gpg(home, "--local-user", key, "--output", path.with_name(path.name + ".sig"),
        "--detach-sign", path)


def verify_package(home, path, *, fingerprint=None):
    status = gpg(home, "--verify", path.with_name(path.name + ".sig"), path).splitlines()
    valid_signers = [line.split()[2] for line in status if line.startswith("[GNUPG:] VALIDSIG ")]
    if fingerprint is None:
        require(len(valid_signers) == 1 and any(
            line.startswith(("[GNUPG:] TRUST_FULLY ", "[GNUPG:] TRUST_ULTIMATE ")) for line in status
        ), f"untrusted Arch signature: {path.name}")
    else:
        require(valid_signers == [fingerprint], f"unexpected transaction package signer: {path.name}")


def import_transaction_key(home, public):
    status = gpg(home, "--import", public)
    keys = [line.split()[-1] for line in status.splitlines()
            if line.startswith("[GNUPG:] IMPORT_OK ")]
    require(len(keys) == 1 and valid(r"[A-F0-9]{40}", keys[0]),
            "expected a single transaction signing key")
    run(["pacman-key", "--gpgdir", home, "--lsign-key", keys[0]], offline=True)
    return keys[0]


def local_conf(path, keys):
    # libalpm parses these paths as config values, so callers keep them under /var/tmp.
    path.write_text(LOCAL_CONF + f"GPGDir = {keys}\n", encoding="ascii")
    return path


def package_info(path):
    data = run(["bsdtar", "-xOf", path, ".PKGINFO"], capture=True)
    fields = {}
    for line in data.splitlines():
        if " = " in line:
            name, value = line.split(" = ", 1)
            fields.setdefault(name, []).append(value)
    name, = fields.get("pkgname", [])
    version, = fields.get("pkgver", [])
    arch, = fields.get("arch", [])
    require(valid(PKG_NAME, name) and valid(PKG_VERSION, version) and arch in (ARCH, "any"),
            f"invalid ALPM metadata: {path.name}")
    return {
        "name": name, "version": version, "arch": arch,
        "depends": fields.get("depend", []), "provides": fields.get("provides", []),
    }


def install_transaction(root, archives, conf, *, simulate=False, target_keyring=False):
    if simulate:
        hooks = root / "etc/pacman.d/hooks"
        hooks.mkdir(parents=True)
        (root / "var/lib/pacman").mkdir(parents=True, exist_ok=True)
        run(["pacman", "--root", root, "--config", conf, "--hookdir", hooks,
             "-U", "--dbonly", "--noscriptlet", "--noconfirm", "--", *archives], offline=True)
    else:
        keyring = "official-keyring" if target_keyring else "temporary-keyring"
        sandbox_command(root, "install-command", [keyring, conf, *archives], offline=True)


def prepare_btrfs_system_dirs(root):
    # Arch's tmpfiles hook otherwise creates nested subvolumes here. Seed
    # the stock directories on this root only, so D2 can rebuild its subvolume.
    if root.resolve() != root:
        return
    table = json.loads(run(["findmnt", "--json", "--list", "--output", "TARGET,FSTYPE"], capture=True))
    mounts = {row["target"]: row["fstype"] for row in table["filesystems"]}
    if mounts.get(str(root)) != "btrfs":
        return
    root_device = root.stat().st_dev
    parent = root
    for component in ("var", "lib"):
        parent /= component
        info = parent.lstat()
        if (str(parent) in mounts or not stat.S_ISDIR(info.st_mode)
                or info.st_dev != root_device or info.st_uid != 0 or info.st_mode & 0o022):
            return
    flags = os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW
    parent_fd = os.open(parent, flags)
    try:
        for name in ("machines", "portables"):
            try:
                os.mkdir(name, 0o700, dir_fd=parent_fd)
            except FileExistsError:
                continue
            fd = os.open(name, flags, dir_fd=parent_fd)
            try:
                os.fchown(fd, 0, 0)
                os.fchmod(fd, 0o700)
            finally:
                os.close(fd)
    finally:
        os.close(parent_fd)


def install_sandbox(root, command):
    keyring, conf, *archives = command
    # Boot preparation can create hook directories before the first Arch
    # transaction. ALPM keeps the permissions of directories it finds there.
    blank = not any((root / "var/lib/pacman/local").glob("*/desc"))
    if blank:
        root.chmod(0o755)
    system_dirs = ("etc", "etc/pacman.d", "etc/pacman.d/hooks", "var", "var/cache",
                   "var/cache/pacman", "var/cache/pacman/pkg", "var/lib", "var/lib/pacman",
                   "var/log", "dev", "run")
    modes = dict.fromkeys(system_dirs, 0o755) | {"proc": 0o555, "sys": 0o555, "tmp": 0o1777}
    for relative, mode in modes.items():
        directory = root / relative
        directory.mkdir(mode=mode, exist_ok=True)
        if blank or relative == "tmp":
            directory.chmod(mode)
    if blank and keyring == "official-keyring":
        prepare_btrfs_system_dirs(root)
    for name, fstype, options in (
        ("proc", "proc", "nosuid,nodev,noexec"),
        ("sys", "sysfs", "ro,nosuid,nodev,noexec"),
        ("run", "tmpfs", "mode=0755,nosuid,nodev"),
        ("tmp", "tmpfs", "mode=1777,nosuid,nodev"),
        ("dev", "tmpfs", "mode=0755,nosuid"),
    ):
        run(["mount", "-t", fstype, "-o", options, fstype, root / name])
    make_devices(root)
    run(["pacman", "--root", root, "--config", conf, "--hookdir", root / "etc/pacman.d/hooks",
         "-U", "--noconfirm", "--", *archives])
    if keyring == "official-keyring":
        try:
            run(["chroot", root, "/usr/bin/pacman-key", "--init"])
            run(["chroot", root, "/usr/bin/pacman-key", "--populate", "archlinux"])
        finally:
            run(["chroot", root, "/usr/bin/gpgconf", "--homedir", "/etc/pacman.d/gnupg",
                 "--kill", "all"])


def package_paths(resources, packages):
    return [resources / item["file"] for item in packages]


def verify_transaction(resources, index, workspace, keys):
    official = [p for p in index["packages"] if p["origin"] == "official"]
    custom = [p for p in index["packages"] if p["origin"] != "official"]
    for archive in package_paths(resources, official):
        verify_package(keys, archive)
    signer = import_transaction_key(keys, resources / PUBLIC_KEY)
    for archive in package_paths(resources, custom):
        verify_package(keys, archive, fingerprint=signer)
    for item in index["packages"]:
        actual = package_info(resources / item["file"])
        require(all(actual[field] == item[field] for field in ("name", "version", "arch")),
                f"manifest does not match ALPM metadata: {item['name']}")
    conf = local_conf(workspace / "transaction.conf", keys)
    fresh = workspace / "blank"
    fresh.mkdir()
    install_transaction(fresh, package_paths(resources, index["packages"]), conf, simulate=True)
    return conf


def stage_rust(root, resources, index, digest):
    if not index["rust"]:
        return
    target = root / "var/lib/dotm-install-resources"
    require(root in target.resolve().parents and target.resolve() == target,
            "unsafe Rust resource destination")
    require(not target.is_symlink(), "Rust resource destination is a link")
    if target.exists():
        require(target.is_dir() and read_file(target / MANIFEST).decode("ascii").strip() == digest,
                "existing Rust resources belong to another installation")
        require(tree_files(target) == {MANIFEST, *(item["file"] for item in index["rust"])},
                "existing Rust resource directory differs from the verified resources")
        for item in index["rust"]:
            name = item["file"]
            require(file_digest(target / name) == file_digest(resources / name),
                    f"existing Rust resource differs: {name}")
        return
    target.parent.mkdir(mode=0o755, parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix=".dotm-rust-", dir=target.parent) as temp:
        staged = Path(temp) / "resources"
        shutil.copytree(resources / "rust", staged / "rust")
        (staged / MANIFEST).write_text(digest + "\n", encoding="ascii")
        for parent, dirs, files in os.walk(staged):
            Path(parent).chmod(0o755)
            for name in files:
                (Path(parent) / name).chmod(0o644)
        publish(staged, target)


def check_target(root):
    require(root.is_absolute() and root.is_dir() and root.resolve() == root and root != Path("/")
            and Path("/proc/1/root").resolve() == Path("/"),
            "installation requires a separate, canonical Arch target root")
    require(not os.path.samestat(root.stat(), Path("/").stat()),
            "installation root aliases the live system root")
    for relative in ("etc", "etc/pacman.d", "etc/pacman.d/hooks", "etc/pacman.d/gnupg",
                     "var", "var/lib",
                     "var/lib/pacman", "var/lib/pacman/local",
                     "var/lib/dotm-install-resources", "var/cache", "var/cache/pacman",
                     "var/cache/pacman/pkg",
                     "var/log", "dev", "proc", "sys", "run", "tmp"):
        entry = root / relative
        require(not entry.is_symlink() and (not entry.exists() or entry.is_dir()),
                f"unsafe target directory: {relative}")
    hooks = root / "etc/pacman.d/hooks"
    if hooks.is_dir():
        require(all(path.stat().st_uid == 0 and path.stat().st_mode & 0o022 == 0
                    for path in (hooks, hooks.parent, hooks.parent.parent)),
                "target pacman hook directory must be controlled by root")
        for hook in hooks.glob("*.hook"):
            info = hook.lstat()
            safe_mask = stat.S_ISLNK(info.st_mode) and os.readlink(hook) == "/dev/null"
            safe_file = stat.S_ISREG(info.st_mode) and info.st_mode & 0o022 == 0
            require(info.st_uid == 0 and (safe_mask or safe_file),
                    f"unsafe target pacman hook: {hook.name}")
    require(root.stat().st_dev != Path("/").stat().st_dev or root.is_mount(),
            "target root must be a mounted installation filesystem")


def preflight(resources, req, root=None):
    root_arch("pacman", "pacman-key", "bsdtar", "unshare", "gpg", "gpgconf")
    if root is not None:
        root_arch("mount", "chroot")
        check_target(root)
    index, digest = check(resources, req)
    with tempfile.TemporaryDirectory(prefix="dr-", dir=scratch_directory()) as temp:
        workspace = Path(temp)
        with key_home(workspace / "keys", official=True) as keys:
            conf = verify_transaction(resources, index, workspace, keys)
            if root is not None:
                install_transaction(root, package_paths(resources, index["packages"]), conf,
                                    target_keyring=True)
                stage_rust(root, resources, index, digest)
    return digest


def normalize_arch_mirror(value):
    invalid = "Arch mirror must be an HTTPS or local file:/// pacman mirror URL without credentials, query or fragment"
    require(isinstance(value, str) and bool(value)
            and not re.search(r"[\s\x00-\x1f\x7f\\?#]", value), invalid)
    if value.startswith("https://"):
        try:
            parsed = urlsplit(value)
            port = parsed.port
        except ValueError as error:
            raise ValueError(invalid) from error
        require(parsed.scheme == "https" and parsed.hostname is not None
                and parsed.username is None and parsed.password is None
                and not parsed.query and not parsed.fragment
                and (port is None or 1 <= port <= 65535), invalid)
        if parsed.netloc.startswith("["):
            end = parsed.netloc.find("]")
            require(end > 1, invalid)
            host_token = parsed.netloc[:end + 1]
            port_tail = parsed.netloc[end + 1:]
            require(re.fullmatch(r"\[[0-9A-Fa-f:.]+\]", host_token) is not None, invalid)
            try:
                address = ipaddress.IPv6Address(host_token[1:-1])
            except ValueError as error:
                raise ValueError(invalid) from error
            require(address.scope_id is None, invalid)
            if port_tail:
                require(re.fullmatch(r":[1-9][0-9]{0,4}", port_tail) is not None, invalid)
        else:
            if ":" in parsed.netloc:
                host_token, raw_port = parsed.netloc.split(":", 1)
                require(re.fullmatch(r"[1-9][0-9]{0,4}", raw_port) is not None, invalid)
            else:
                host_token = parsed.netloc
            require(bool(host_token) and not host_token.startswith(".") and not host_token.endswith(".")
                    and ".." not in host_token and re.fullmatch(r"[A-Za-z0-9.-]+", host_token) is not None,
                    invalid)
        path = parsed.path
        require(re.fullmatch(r"(?:/[A-Za-z0-9._~/%$+,:=@-]*)?", path) is not None, invalid)
    elif value.startswith("file:///"):
        try:
            parsed = urlsplit(value)
        except ValueError as error:
            raise ValueError(invalid) from error
        require(parsed.scheme == "file" and not parsed.netloc
                and parsed.username is None and parsed.password is None
                and not parsed.query and not parsed.fragment, invalid)
        path = parsed.path
        require(bool(path.rstrip("/")) and ".." not in path.split("/")
                and re.fullmatch(r"/[A-Za-z0-9._~/%$+,:=@-]+", path) is not None, invalid)
    else:
        raise ValueError(invalid)

    require(re.search(r"%(?![0-9A-Fa-f]{2})", path) is None,
            "Arch mirror contains an invalid URL escape")
    stripped = value.rstrip("/")
    if "$" in stripped:
        remaining = re.sub(r"\$(?:repo|arch)(?![A-Za-z0-9_])", "", path)
        require("$" not in remaining and re.search(r"\$repo(?![A-Za-z0-9_])", path) is not None,
                "Arch mirror template may use only $repo and $arch and must include $repo")
        return stripped
    return f"{stripped}/$repo/os/$arch"


def expand_arch_mirror(mirror, repo, arch=ARCH):
    expanded = re.sub(r"\$repo(?![A-Za-z0-9_])", repo, mirror)
    return re.sub(r"\$arch(?![A-Za-z0-9_])", arch, expanded)


def arch_mirror_source(default_mirror=None):
    override = os.environ.get("DOTM_ARCH_MIRROR")
    raw = override if override is not None else (default_mirror or DEFAULT_ARCH_MIRROR)
    return normalize_arch_mirror(raw)


def pacman_xfer_arg(value):
    text = os.fspath(value)
    require(bool(text) and text.isascii()
            and not any(ord(char) < 32 or ord(char) == 127 or char in "\"'\\#%" for char in text),
            f"unsafe pacman XferCommand argument: {text}")
    return f'"{text}"' if any(char.isspace() for char in text) else text


def local_file_missing(path):
    try:
        os.lstat(path)
    except FileNotFoundError:
        return True
    except OSError:
        return False
    return False


def pacman_xfer(output, url, *, env=None):
    parsed = urlsplit(url)
    safe_scheme = (parsed.scheme == "https" and parsed.hostname is not None) or (
        parsed.scheme == "file" and url.startswith("file:///") and not parsed.netloc
    )
    require(safe_scheme and parsed.username is None and parsed.password is None
            and not parsed.query and not parsed.fragment
            and not re.search(r"[\s\x00-\x1f\x7f\\?#]", url),
            f"unsupported pacman transfer source: {url}")
    local_path = None
    if parsed.scheme == "file":
        require(re.search(r"%(?![0-9A-Fa-f]{2})", parsed.path) is None,
                f"unsupported pacman transfer source: {url}")
        local_path = unquote_to_bytes(parsed.path)
        require(local_path.startswith(b"/")
                and not any(byte < 32 or byte == 127 for byte in local_path),
                f"unsupported pacman transfer source: {url}")
    output_path = Path(output).absolute()
    if env is None:
        env = {"PATH": "/usr/bin:/bin", "LC_ALL": "C", "HOME": "/root"}
    result = subprocess.run(
        ["curl", "--disable", "--fail", "--silent", "--show-error",
         "--location", "--proto", "=https,file", "--proto-redir", "=https",
         "--connect-timeout", "20", "--max-time", "90", "--retry", "2",
         "--retry-delay", "1", "--max-filesize", str(PACMAN_XFER_LIMIT),
         "--write-out", "%{http_code}", "--output", os.fspath(output_path), "--", url],
        env=env, stdin=subprocess.DEVNULL, text=True, errors="replace",
        capture_output=True, check=False,
    )
    if result.returncode == 0:
        return 0
    output_path.unlink(missing_ok=True)
    status = result.returncode if result.returncode > 0 else 128 - result.returncode
    http_code = result.stdout.strip()
    optional_sig = parsed.path.endswith(".db.sig")
    missing_https_sig = (
        optional_sig and parsed.scheme == "https" and result.returncode == 22 and http_code == "404"
    )
    missing_file_sig = (
        optional_sig and parsed.scheme == "file" and result.returncode == 37
        and local_path is not None and local_file_missing(local_path)
    )
    if not (missing_https_sig or missing_file_sig):
        detail = result.stderr.strip() or (
            f"HTTP {http_code}" if parsed.scheme == "https" and http_code and http_code != "000"
            else f"curl exited with status {status}"
        )
        print(f"dotm resources: failed to fetch {url}: {detail}", file=sys.stderr, flush=True)
    return status


class Official:
    """One Arch pacman mirror and a clean temporary pacman database."""

    def __init__(self, workspace, keys, *, default_mirror=None):
        self.workspace = workspace
        self.keys = keys
        for name in ("resolve", "db", "archives", "empty-cache"):
            (workspace / name).mkdir()
        self.mirror = arch_mirror_source(default_mirror)
        self.conf = local_conf(workspace / "mirror.conf", keys)
        python = pacman_xfer_arg(sys.executable)
        script = pacman_xfer_arg(Path(__file__).resolve())
        with self.conf.open("a", encoding="ascii") as output:
            output.write(f'XferCommand = {python} -I {script} pacman-xfer "%o" "%u"\n')
            for repo in ("core", "extra", "multilib"):
                output.write(f"\n[{repo}]\nServer = {self.mirror}\n")
        try:
            self.pacman("-Sy", capture=False)
        except subprocess.CalledProcessError as error:
            raise ValueError(f"cannot open Arch mirror {self.mirror}; "
                             "check access or set --mirror / DOTM_ARCH_MIRROR") from error
        self.available = {}

    def pacman(self, *args, capture=True, **kwargs):
        root = self.workspace
        return run(["pacman", "--root", root / "resolve", "--dbpath", root / "db",
                    "--cachedir", root / "empty-cache", "--logfile", root / "pacman.log",
                    "--config", self.conf, "--noconfirm", *args], capture=capture, **kwargs)

    def has(self, dependency):
        if dependency not in self.available:
            try:
                self.pacman("-Sp", "--print-format", "%n", "--", dependency,
                            stderr=subprocess.PIPE)
                self.available[dependency] = True
            except subprocess.CalledProcessError as error:
                # Only a missing target can be handed to AUR. Broken official
                # dependencies or conflicting versions must fail at the source.
                if f"target not found: {dependency}" not in error.stderr:
                    raise ValueError(error.stderr.strip()) from error
                self.available[dependency] = False
        return self.available[dependency]

    def archives(self, targets):
        if not targets:
            return []
        rows = self.pacman("-Sp", "--print-format", "%r\t%n\t%v\t%a\t%f\t%l\t%h\t%g\t%s",
                           "--", *dict.fromkeys(targets))
        with ThreadPoolExecutor(max_workers=6) as downloads:
            return list(downloads.map(self.archive, rows.splitlines()))

    def archive(self, row):
        repo, name, version, arch, filename, source, digest, signature, size = row.split("\t")
        size = int(size)
        expected_source = f"{expand_arch_mirror(self.mirror, repo)}/{filename}"
        require(repo in ("core", "extra", "multilib") and valid(PKG_NAME, name)
                and valid(PKG_VERSION, version) and arch in (ARCH, "any")
                and valid(SAFE_NAME, filename) and valid(SHA, digest) and 0 <= size <= FILE_LIMIT
                and source == expected_source,
                f"invalid mirror record: {name}")
        path = self.workspace / "archives" / filename
        if not path.exists():
            cached = Path("/var/cache/pacman/pkg") / filename
            try:
                cached_hash = file_digest(cached)[1]
            except (OSError, ValueError):
                cached_hash = None
            if cached_hash == digest:
                shutil.copyfile(cached, path)
            else:
                download(source, path, size or FILE_LIMIT, archive=True)
            require(file_digest(path)[1] == digest, f"mirror package digest differs: {name}")
            detached = path.with_name(path.name + ".sig")
            if signature and signature != "None":
                detached.write_bytes(base64.b64decode(signature, validate=True))
            else:
                download(source + ".sig", detached, 1024**2, archive=True)
            verify_package(self.keys, path)
        return {"name": name, "version": version, "arch": arch, "origin": "official",
                "repository": repo, "source": source, "archive": path}


AUR_URL = "https://aur.archlinux.org"
BUILD_USER = 60000


def dependency_name(spec):
    match = re.fullmatch(DEP_NAME, spec)
    require(match is not None, f"invalid ALPM dependency: {spec}")
    return match[1]


def satisfies(package, spec):
    match = re.fullmatch(DEP_NAME, spec)
    require(match is not None, f"invalid ALPM dependency: {spec}")
    for candidate in [f"{package['name']}={package['version']}", *package["provides"]]:
        name, _, version = candidate.partition("=")
        if name != match[1]:
            continue
        if not match[2]:
            return True
        if not version:
            continue
        order = int(run(["vercmp", version, match[3]], capture=True).strip())
        tests = {"=": order == 0, ">": order > 0, "<": order < 0,
                 ">=": order >= 0, "<=": order <= 0}
        require(match[2] in tests, f"invalid ALPM comparison: {match[2]}")
        if tests[match[2]]:
            return True
    return False


def source_info(path):
    rows = read_file(path).decode("utf-8").splitlines()
    base = {}
    outputs = {}
    current = base
    pkgbase = None
    for row in rows:
        row = row.strip()
        if not row or row.startswith("#"):
            continue
        key, sep, value = row.partition(" = ")
        require(sep and valid(r"[a-z][a-z0-9_]*", key), "invalid AUR .SRCINFO")
        if key == "pkgbase":
            require(pkgbase is None and valid(PKG_NAME, value), "invalid AUR pkgbase")
            pkgbase = value
        elif key == "pkgname":
            require(valid(PKG_NAME, value) and value not in outputs, "invalid AUR split package")
            current = {}
            outputs[value] = current
        else:
            current.setdefault(key, []).append(value)
    require(pkgbase and outputs, "incomplete AUR .SRCINFO")
    return pkgbase, base, outputs


def source_dependencies(base, outputs):
    needed = []
    for kind in ("depends", "makedepends", "checkdepends"):
        for arch in ("", "_" + ARCH):
            key = kind + arch
            for spec in outputs.values():
                needed.extend(spec.get(key, base.get(key, ())))
    return list(dict.fromkeys(name for name in needed if name))


def sandbox_command(root, phase, command, *, offline=False, capture=False):
    # Native package hooks and builds use standard Arch modes. The private
    # preparation and staging directories stay under the caller's umask.
    return run(["unshare", "--mount", "--propagation", "private", "--ipc", "--pid",
                "--fork", "--kill-child", *(["--net"] if offline else []), "--",
                sys.executable, "-I", Path(__file__).resolve(), phase, root, *command],
               capture=capture, umask=0o022)


def make_devices(root):
    for name, device in (("null", (1, 3)), ("zero", (1, 5)), ("full", (1, 7)),
                         ("random", (1, 8)), ("urandom", (1, 9)), ("tty", (5, 0))):
        entry = root / "dev" / name
        if not entry.exists():
            os.mknod(entry, stat.S_IFCHR | 0o666, os.makedev(*device))
            entry.chmod(0o666)
    (root / "dev/shm").mkdir(exist_ok=True)
    (root / "dev/shm").chmod(0o1777)
    for name, link in (("fd", "/proc/self/fd"), ("stdin", "/proc/self/fd/0"),
                       ("stdout", "/proc/self/fd/1"), ("stderr", "/proc/self/fd/2")):
        entry = root / "dev" / name
        if not os.path.lexists(entry):
            entry.symlink_to(link)


def build_sandbox(root, command):
    # There are no host directory mounts in this chroot. A PID namespace hides
    # host processes and kills remaining descendants when this command exits.
    run(["mount", "-t", "proc", "-o", "nosuid,nodev,noexec", "proc", root / "proc"])
    make_devices(root)
    subprocess.run(["chroot", f"--userspec={BUILD_USER}:{BUILD_USER}", f"--groups={BUILD_USER}", root,
         "/usr/bin/setpriv", "--no-new-privs", "--", "/usr/bin/env", "-i",
         "PATH=/usr/bin:/bin", "HOME=/work/home", "LC_ALL=C",
         "GIT_CONFIG_NOSYSTEM=1", "GIT_TERMINAL_PROMPT=0",
         "SRCDEST=/work/downloads", "BUILDDIR=/work/build", "PKGDEST=/work/output",
         "/usr/bin/bash", "-c", 'cd /work/source 2>/dev/null || cd /work; exec "$@"',
         "dotm-aur", *command], stdin=subprocess.DEVNULL, check=True)


def build_dependencies_sandbox(root, command):
    conf, *archives = command
    run(["mount", "-t", "tmpfs", "-o", "ro,nosuid,nodev,noexec", "tmpfs",
         root / "usr/share/libalpm/hooks"])
    with tempfile.TemporaryDirectory(prefix="empty-hooks-", dir=root.parent) as hooks:
        run(["pacman", "--root", root, "--config", conf, "--hookdir", hooks,
             "-U", "--needed", "--noscriptlet", "--noconfirm", "--", *archives])


def source_hash(root):
    state = hashlib.sha256()
    for directory in ("source", "downloads"):
        start = root / "work" / directory
        for parent, dirs, files in os.walk(start, followlinks=False):
            dirs.sort()
            for name in sorted(dirs + files):
                path = Path(parent) / name
                relative = path.relative_to(start).as_posix()
                if relative == ".git" or relative.startswith(".git/"):
                    continue
                mode = path.lstat().st_mode
                if stat.S_ISLNK(mode):
                    value = ["link", os.readlink(path)]
                elif stat.S_ISREG(mode):
                    size, checksum = file_digest(path)
                    value = ["file", mode & 0o111, size, checksum]
                else:
                    require(stat.S_ISDIR(mode), "unsupported AUR source file")
                    continue
                state.update(json_bytes([directory, relative, value]))
    return state.hexdigest()


def cache_root():
    location = os.environ.get("DOTM_ARCH_AUR_CACHE")
    if not location:
        return None
    path = Path(location)
    require(path.is_absolute() and path.resolve() == path and path.is_dir(),
            "DOTM_ARCH_AUR_CACHE must be a preexisting private root directory")
    for parent in (path, *path.parents):
        info = parent.stat()
        require(info.st_uid == 0 and info.st_mode & 0o022 == 0,
                "AUR cache path must be controlled by root")
    require(path.stat().st_mode & 0o077 == 0, "AUR cache must have mode 0700")
    return path


class Aur:
    """Build the AUR graph in disposable Arch roots using one official mirror."""

    def __init__(self, workspace, official, conf, signing_home, signing_fingerprint):
        self.workspace = workspace
        self.official = official
        self.conf = conf
        self.signing_home = signing_home
        self.signing_fingerprint = signing_fingerprint
        self.base = []
        self.recipes = {}
        self.built = {}
        self.selected = set()
        self.active = set()
        self.cache = cache_root()

    def rpc(self, endpoint):
        query = self.workspace / "aur-rpc.json"
        download(f"{AUR_URL}/rpc/v5/{endpoint}", query, INDEX_LIMIT)
        result = parse_json(read_file(query))
        require(isinstance(result, dict) and isinstance(result.get("results"), list)
                and all(isinstance(item, dict) for item in result["results"]),
                "invalid AUR RPC response")
        return result["results"]

    def provider_info(self, name):
        # Search returns package summaries. The info endpoint supplies Provides
        # (including versions), and has a request URI length limit.
        hits = [item.get("Name") for item in self.rpc(f"search/{quote(name)}?by=provides")]
        require(all(valid(PKG_NAME, hit) for hit in hits), "invalid AUR search result")
        batch = []
        length = 0
        for hit in sorted(set(hits)):
            argument = urlencode({"arg[]": hit})
            require(len(argument) < 4000, "AUR package name exceeds the RPC query limit")
            if length + len(argument) + 1 > 4000:
                yield from self.rpc("info?" + "&".join(batch))
                batch = []
                length = 0
            batch.append(argument)
            length += len(argument) + 1
        if batch:
            yield from self.rpc("info?" + "&".join(batch))

    @staticmethod
    def matching_packages(records, spec):
        matches = set()
        for item in records:
            provides = item.get("Provides", [])
            require(valid(PKG_NAME, item.get("PackageBase")) and
                    valid(PKG_NAME, item.get("Name")) and valid(PKG_VERSION, item.get("Version"))
                    and isinstance(provides, list) and all(isinstance(value, str) for value in provides),
                    "invalid AUR RPC package")
            package = {"name": item["Name"], "version": item["Version"], "provides": provides}
            if satisfies(package, spec):
                matches.add((item["Name"], item["PackageBase"]))
        return sorted(matches)

    def lookup(self, spec):
        name = dependency_name(spec)
        candidates = self.matching_packages(self.rpc(f"info/{quote(name)}"), spec)
        if not candidates:
            candidates = self.matching_packages(self.provider_info(name), spec)
        require(len(candidates) == 1, f"AUR dependency {spec} requires one provider; found {candidates}")
        return candidates[0]

    def recipe(self, package, pkgbase):
        if pkgbase in self.recipes:
            return self.recipes[pkgbase]
        root = self.workspace / "aur-build" / pkgbase
        root.mkdir(parents=True)
        if not self.base:
            self.base = self.official.archives([*BASE, "base-devel", "git"])
        install_transaction(root, [p["archive"] for p in self.base], self.conf)
        for fname, line in (
            ("passwd", f"dotm-build:x:{BUILD_USER}:{BUILD_USER}:dotm AUR builder:/work/home:/usr/bin/bash\n"),
            ("group", f"dotm-build:x:{BUILD_USER}:\n"),
        ):
            with (root / "etc" / fname).open("a", encoding="ascii") as stream:
                stream.write(line)
        resolver = root / "etc/resolv.conf"
        shutil.copyfile("/etc/resolv.conf", resolver)
        resolver.chmod(0o644)
        for directory in ("work", "work/home", "work/downloads", "work/build", "work/output"):
            path = root / directory
            path.mkdir(mode=0o700)
            os.chown(path, BUILD_USER, BUILD_USER)
        # Chroot makepkg sets destinations in its config. Override them using
        # the builder account's private makepkg configuration.
        user_config = root / "work/home/.makepkg.conf"
        user_config.write_text("SRCDEST=/work/downloads\nBUILDDIR=/work/build\nPKGDEST=/work/output\n",
                               encoding="ascii")
        user_config.chmod(0o600)
        os.chown(user_config, BUILD_USER, BUILD_USER)
        url = f"{AUR_URL}/{pkgbase}.git"
        sandbox_command(root, "build-command", ["git", "clone", "--quiet", "--depth=1",
                                               "--", url, "/work/source"])
        commit = sandbox_command(root, "build-command", ["git", "rev-parse", "--verify", "HEAD"],
                                 capture=True).strip()
        require(valid(r"[a-f0-9]{40}", commit), "invalid AUR git commit")
        actual_base, metadata, outputs = source_info(root / "work/source/.SRCINFO")
        require(actual_base == pkgbase and package in outputs, "AUR source no longer matches RPC metadata")
        value = root, url, commit, metadata, outputs
        self.recipes[pkgbase] = value
        return value

    def resolve(self, spec):
        for package in self.built.values():
            if satisfies(package, spec):
                return package
        name, pkgbase = self.lookup(spec)
        require(pkgbase not in self.active, f"cyclic AUR build dependency at {pkgbase}")
        self.active.add(pkgbase)
        try:
            self.build(name, pkgbase)
        finally:
            self.active.remove(pkgbase)
        item = self.built.get(name)
        require(item is not None and satisfies(item, spec),
                f"built AUR package does not satisfy {spec}")
        return item

    def build(self, name, pkgbase):
        root, url, commit, metadata, outputs = self.recipe(name, pkgbase)
        official = []
        foreign = {}
        pending = source_dependencies(metadata, outputs)
        while pending:
            spec = pending.pop()
            if dependency_name(spec) in outputs:
                continue
            if self.official.has(spec):
                official.append(spec)
            else:
                item = self.resolve(spec)
                if item["name"] not in foreign:
                    foreign[item["name"]] = item
                    pending.extend(item["depends"])
        signed = self.official.archives([*BASE, "base-devel", "git", *official])
        all_inputs = [*signed, *foreign.values()]
        sandbox_command(root, "build-dependencies", [self.conf, *(p["archive"] for p in all_inputs)],
                        offline=True)
        for key in metadata.get("validpgpkeys", []):
            require(valid(r"[A-Fa-f0-9]{40}", key), "invalid AUR source key fingerprint")
            sandbox_command(root, "build-command", ["gpg", "--batch", "--keyserver",
                                                   "hkps://keyserver.ubuntu.com", "--recv-keys", key])
        sandbox_command(root, "build-command", ["makepkg", "--verifysource", "--noconfirm"])
        source_digest = source_hash(root)
        versions = {p["name"]: p["version"] for p in all_inputs}
        lock = sha_bytes(json_bytes({
            "arch": ARCH, "source_sha256": source_digest, "commit": commit, "source": url,
            "inputs": {p["name"]: [p["version"], file_digest(p["archive"])[1]] for p in all_inputs},
        }))
        output = root / "work/output"
        cached = self.cache / lock if self.cache else None
        if cached is not None and cached.is_dir():
            records = self.read_cache(cached)
        else:
            sandbox_command(root, "build-command",
                            ["makepkg", "--holdver", "--noconfirm", "--nosign"], offline=True)
            records = sorted(output.glob("*.pkg.tar.zst"))
            require(records, f"AUR build returned no packages: {pkgbase}")
            if cached is not None:
                self.write_cache(cached, records)
        for archive in records:
            size, digest = file_digest(archive)
            vetted = self.workspace / "aur-archives" / archive.name
            require(not vetted.exists() and valid(SAFE_NAME, archive.name),
                    "duplicate or unsafe AUR package archive name")
            shutil.copyfile(archive, vetted)
            require(file_digest(vetted) == (size, digest), "AUR artifact changed after build")
            actual = package_info(vetted)
            # makepkg can produce an extra debug package. It enters the closure
            # only when explicitly named by the committed SRCINFO.
            if actual["name"] not in outputs:
                require(actual["name"] == pkgbase + "-debug", "unexpected AUR output name")
                vetted.unlink()
                continue
            require(actual["name"] not in self.built, "duplicate AUR package name")
            sign(self.signing_home, self.signing_fingerprint, vetted)
            self.built[actual["name"]] = {
                **actual, "origin": "aur", "source": url, "archive": vetted,
                "pkgbase": pkgbase, "commit": commit, "source_sha256": source_digest,
                "build_lock": lock, "build_dependencies": versions,
            }

    @staticmethod
    def read_cache(path):
        lock = parse_json(read_file(path / "files.json"))
        require(isinstance(lock, dict) and lock, "invalid AUR cache metadata")
        records = []
        for name, expected in sorted(lock.items()):
            require(valid(SAFE_NAME, name) and name.endswith(".pkg.tar.zst")
                    and valid(SHA, expected) and file_digest(path / name)[1] == expected,
                    "corrupt AUR cache archive")
            records.append(path / name)
        return records

    @staticmethod
    def write_cache(path, records):
        with tempfile.TemporaryDirectory(prefix=".aur-", dir=path.parent) as temp:
            staged = Path(temp) / "cache"
            staged.mkdir(mode=0o700)
            files = {}
            for source in records:
                require(valid(SAFE_NAME, source.name), "invalid AUR cache archive name")
                size, digest = file_digest(source)
                shutil.copyfile(source, staged / source.name)
                require(file_digest(staged / source.name) == (size, digest),
                        "AUR artifact changed before caching")
                files[source.name] = digest
            (staged / "files.json").write_bytes(json_bytes(files))
            try:
                publish(staged, path)
            except OSError as error:
                if not path.is_dir():
                    raise error

    def transaction(self, requests):
        official = []
        pending = list(requests)
        while pending:
            spec = pending.pop()
            if spec not in requests and self.official.has(spec):
                official.append(spec)
                continue
            item = self.resolve(spec)
            if item["name"] not in self.selected:
                self.selected.add(item["name"])
                pending.extend(item["depends"])
        return official, [self.built[name] for name in sorted(self.selected)]


def rust_selection(document, spec, channel):
    packages = document["pkg"]
    host = packages["rust"]["target"][RUST_HOST]
    require(host.get("available"), f"Rust {channel} is unavailable for {RUST_HOST}")
    components = host.get("components", [])
    extensions = host.get("extensions", [])
    available = {entry["pkg"]: entry["target"] for entry in [*components, *extensions]
                 if entry["target"] in ("*", RUST_HOST)}
    renames = document.get("renames", {})

    if document.get("profiles"):
        # Rustup's profiles are shared across host triples. A profile can list
        # Windows-only packages such as rust-mingw alongside Linux components.
        wanted = {name for name in document["profiles"][spec["profile"]]
                  if renames.get(name, {}).get("to", name) in available}
    else:
        wanted = {entry["pkg"] for entry in components if entry["target"] in ("*", RUST_HOST)}
    wanted.update(("rustc", "cargo", "rust-std", *spec["components"]))
    if spec["profile"] == "default":
        wanted.update(("clippy", "rustfmt", "rust-docs"))
    chosen = set()
    for component in wanted:
        name = renames.get(component, {}).get("to", component)
        require(name in available, f"Rust {channel} lacks host component {component}")
        chosen.add((name, available[name]))
    targets = {(entry["pkg"], entry["target"]) for entry in [*components, *extensions]}
    for target in spec["targets"]:
        require(("rust-std", target) in targets, f"Rust {channel} lacks target {target}")
        chosen.add(("rust-std", target))
    return [(name, target, packages[name]["target"][target]) for name, target in sorted(chosen)]


def rust_resources(requests, destination):
    records = {}
    documents = {}
    for request in requests:
        mirror = request["mirror"]
        base = RUST_SOURCES[mirror]
        prefix = f"rust/{mirror}"
        for channel, spec in request["toolchains"].items():
            if (mirror, channel) not in documents:
                relative, url = rust_manifest_source(mirror, channel)
                path = destination / prefix / relative
                path.parent.mkdir(parents=True, exist_ok=True)
                checksum = path.with_name(path.name + ".sha256")
                download(url + ".sha256", checksum, 4096)
                download(url, path, INDEX_LIMIT)
                expected = read_file(checksum, 4096).decode("ascii").split()[0]
                require(valid(SHA, expected) and file_digest(path)[1] == expected,
                        f"Rust distribution manifest digest differs: {mirror} {channel}")
                document = tomllib.loads(read_file(path).decode("utf-8"))
                require(document.get("manifest-version") == "2"
                        and valid(r"\d{4}-\d{2}-\d{2}", document.get("date")),
                        f"unsupported Rust distribution manifest: {mirror} {channel}")
                documents[mirror, channel] = document
                for file, source in ((path, url), (checksum, url + ".sha256")):
                    name = file.relative_to(destination).as_posix()
                    records[name] = {"file": name, "source": source, "channel": channel,
                                     "version": document["pkg"]["rust"]["version"]}
            doc = documents[mirror, channel]
            for component, target, entry in rust_selection(doc, spec, channel):
                require(entry.get("available"),
                        f"Rust {channel} lacks component {component} for {target}")
                formats = [kind for kind in ("zst_", "xz_") if entry.get(kind + "url")] or [""]
                for kind in formats:
                    upstream = entry[kind + "url"]
                    expected = entry[kind + "hash"]
                    official = RUST_SOURCES["official"]
                    require(upstream.startswith(f"{official}/dist/") and valid(SHA, expected),
                            f"invalid Rust component URL or digest: {channel} {component}")
                    relative = upstream.removeprefix(official + "/")
                    require(relative_path(relative), "unsafe Rust component path")
                    file = f"{prefix}/{relative}"
                    if file in records:
                        require(records[file]["sha256"] == expected, f"conflicting Rust package: {file}")
                        continue
                    path = destination / file
                    path.parent.mkdir(parents=True, exist_ok=True)
                    url = f"{base}/{relative}"
                    download(url, path)
                    require(file_digest(path)[1] == expected,
                            f"Rust component digest differs: {channel} {component} {target}")
                    records[file] = {"file": file, "source": url, "channel": channel,
                                     "version": doc["pkg"][component]["version"],
                                     "sha256": expected, "component": component, "target": target}
    return sorted(records.values(), key=lambda item: item["file"])


def copy_package(package, destination):
    source = package["archive"]
    (destination / "packages").mkdir(exist_ok=True)
    relative = f"packages/{source.name}"
    shutil.copyfile(source, destination / relative)
    shutil.copyfile(source.with_name(source.name + ".sig"), destination / (relative + ".sig"))
    return {key: value for key, value in package.items() if key != "archive"} | {
        "file": relative, "signature": relative + ".sig",
    }


def export_directory(source, destination):
    new_destination(destination)
    with tempfile.TemporaryDirectory(prefix=".dotm-resources-", dir=destination.parent) as temp:
        result = Path(temp) / "resources"
        shutil.copytree(source, result)
        result.chmod(0o700)
        publish(result, destination)


def export_as_user(source, destination, digest, req, uid, gid):
    # The reader runs the code already loaded in memory. It needs neither a
    # path into root's scratch workspace nor access to the script on disk.
    reader, writer = os.pipe()
    child = os.fork()
    if child == 0:
        os.close(writer)
        status = 1
        try:
            os.chdir("/")
            os.setgroups([])
            os.setgid(gid)
            os.setuid(uid)
            os.umask(0o077)
            with os.fdopen(reader, "rb") as stream, extract_destination(destination) as staged:
                extract(stream, staged, digest, req)
            status = 0
        except Exception as error:
            print(f"dotm resources: cannot export to the invoking account: {error}",
                  file=sys.stderr, flush=True)
        finally:
            os._exit(status)
    os.close(reader)
    try:
        with os.fdopen(writer, "wb") as stream:
            write_resource_tar(source, stream)
    finally:
        _, status = os.waitpid(child, 0)
    require(os.waitstatus_to_exitcode(status) == 0, "resource export failed")


def prepare(inputs, destination):
    native_arch()
    new_destination(destination)
    if os.geteuid() != 0:
        command = ["sudo"]
        if not sys.stdin.isatty():
            command.append("-n")
        for name in ("DOTM_ARCH_MIRROR", "DOTM_ARCH_AUR_CACHE", "DOTM_ARCH_WORK_DIR"):
            if name in os.environ:
                command.append(f"{name}={os.environ[name]}")
        subprocess.run([*command, "--", "/usr/bin/python3", "-I", Path(__file__).resolve(),
                        "prepare", inputs, destination], check=True)
        return None

    req = requirements(inputs)
    root_arch("pacman", "pacman-key", "curl", "bsdtar", "gpg", "gpgconf", "unshare")
    if req["aur"]:
        root_arch("chroot", "mount", "vercmp")
    release = parse_json(read_file(inputs / "dotm.json"))
    filename = release_filename(release, req)
    with tempfile.TemporaryDirectory(prefix="dr-", dir=scratch_directory()) as temp:
        work = Path(temp)
        resource_dir = work / "resources"
        resource_dir.mkdir()
        dotm = work / filename
        with regular(inputs / filename) as (stream, size), dotm.open("xb") as output:
            require(digest_stream(stream, size, output) == release["sha256"],
                    "selected dotm archive digest differs from P1 verification")
        package = package_info(dotm)
        require(package["name"] == "dotm" and package["arch"] == ARCH
                and package["version"] == f"{release['version']}-{release['pkgrel']}",
                "dotm package metadata differs from the release")
        package |= {"archive": dotm, "source": release["url"], "origin": "dotm"}
        with key_home(work / "official", official=True) as keys, key_home(work / "sign") as signer:
            official = Official(work, keys)
            fingerprint = signing_key(signer, resource_dir / PUBLIC_KEY)
            sign(signer, fingerprint, dotm)
            aur_packages = []
            aur_official = []
            if req["aur"]:
                (work / "aur-archives").mkdir()
                import_transaction_key(keys, resource_dir / PUBLIC_KEY)
                builder = Aur(work, official, local_conf(work / "build.conf", keys),
                              signer, fingerprint)
                aur_official, aur_packages = builder.transaction(req["aur"])
            targets = [*BASE, *(name for name in req["packages"] if name != "dotm"),
                       *package["depends"], *aur_official]
            packages = [*official.archives(targets), *aur_packages, package]
            rust = rust_resources(req["rust"], resource_dir)
            if rust:
                require({"rustup", "python"} <= {item["name"] for item in packages},
                        "Rust install actions require the official rustup and python packages")
            index = {
                "schema": 1, "arch": ARCH, "arch_mirror": official.mirror,
                "requirements_sha256": sha_bytes(json_bytes(req)), "dotm": release, "rust": rust,
                "packages": [copy_package(item, resource_dir) for item in packages],
            }
            files = []
            for file in sorted(tree_files(resource_dir)):
                size, digest = file_digest(resource_dir / file)
                files.append({"file": file, "bytes": size, "sha256": digest})
            index["files"] = files
            (resource_dir / MANIFEST).write_bytes(json_bytes(index))
        digest = preflight(resource_dir, req)
        sudo_uid = int(os.environ.get("SUDO_UID", "0"))
        if sudo_uid:
            export_as_user(resource_dir, destination, digest, req,
                           sudo_uid, int(os.environ["SUDO_GID"]))
        else:
            export_directory(resource_dir, destination)
    return digest


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("operation", choices=("check", "pack", "unpack", "preflight",
                                              "install", "prepare", "rust-manifests", "arch-mirror",
                                              "pacman-xfer", "build-command", "build-dependencies",
                                              "install-command"))
    parser.add_argument("args", nargs=argparse.REMAINDER)
    parsed = parser.parse_args()
    operation, args = parsed.operation, parsed.args
    count = {"check": 2, "pack": 2, "unpack": 4, "preflight": 2, "install": 3,
             "prepare": 2, "rust-manifests": 1, "arch-mirror": 1, "pacman-xfer": 2}
    if operation in count and len(args) != count[operation]:
        parser.error(f"invalid number of arguments for {operation}")
    paths = [Path(value).absolute() for value in args]
    result = None
    if operation == "check":
        result = check(paths[0], requirements(paths[1]))[1]
    elif operation == "pack":
        result = pack(*paths)
    elif operation == "unpack":
        result = unpack(paths[0], args[1], requirements(paths[2]), paths[3])
    elif operation in ("preflight", "install"):
        result = preflight(paths[0], requirements(paths[1]), paths[2] if operation == "install" else None)
    elif operation == "prepare":
        result = prepare(*paths)
    elif operation == "rust-manifests":
        result = json.dumps(rust_manifest_sources(requirements(paths[0])["rust"]))
    elif operation == "arch-mirror":
        install = parse_json(read_file(paths[0]))
        result = arch_mirror_source(install.get("arch_mirror"))
    elif operation == "pacman-xfer":
        status = pacman_xfer(paths[0], args[1])
        if status != 0:
            sys.exit(status)
    elif operation == "build-command":
        build_sandbox(paths[0], args[1:])
    elif operation == "build-dependencies":
        build_dependencies_sandbox(paths[0], args[1:])
    else:
        install_sandbox(paths[0], args[1:])
    if result is not None:
        print(result)


if __name__ == "__main__":
    try:
        main()
    except subprocess.CalledProcessError as error:
        sys.exit(f"dotm resources: {Path(error.cmd[0]).name} exited with status {error.returncode}")
    except (OSError, TypeError, ValueError, KeyError, IndexError, tarfile.TarError) as error:
        sys.exit(f"dotm resources: {error}")
