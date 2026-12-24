"""Inspect the installer repository archive and publish it as one target directory."""

import argparse
from collections import deque
from contextlib import contextmanager
import ctypes
from dataclasses import dataclass
import errno
import fcntl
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


LOCATION = "/etc/dotm"
CURRENT = ".current"
IDENTITY = "age.txt"
ROOT_MODE = 0o771
MIB = 1024**2
MAX_ARCHIVE = 128 * MIB
MAX_TAR = 4096 * MIB
MAX_ENTRIES = 100_000
MAX_PATH_BYTES = 16 * MIB
MAX_PATH = 4095
MAX_DEPTH = 128
CHUNK = MIB
DIR_FLAGS = os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW
FILE_FLAGS = os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK
ACL_ACCESS = "system.posix_acl_access"
ACL_DEFAULT = "system.posix_acl_default"
CAPABILITY = "security.capability"
REGULAR = (tarfile.REGTYPE, tarfile.AREGTYPE)
LONG_FIELDS = (tarfile.GNUTYPE_LONGNAME, tarfile.GNUTYPE_LONGLINK)
ZERO_BLOCK = bytes(tarfile.BLOCKSIZE)

GIT_VALUE = rb'(?:[^"\\\x00-\x1f\x7f]|\\["\\ntb])*'
GIT_SECTION = re.compile(rb'\[([a-z]+)(?: "(' + GIT_VALUE + rb')")?\]')
GIT_VARIABLE = re.compile(rb'\t([a-z]+) = "(' + GIT_VALUE + rb')"')
GIT_SIMPLE_KEYS = {
    b"core": {
        b"repositoryformatversion", b"bare", b"filemode", b"logallrefupdates", b"autocrlf",
        b"eol", b"safecrlf", b"ignorecase", b"symlinks", b"sparsecheckout", b"sparsecheckoutcone",
    },
    b"extensions": {b"objectformat"},
    b"remote": {b"pushdefault"},
    b"fetch": {b"prune", b"prunetags", b"recursesubmodules"},
    b"push": {b"default", b"autosetupremote", b"followtags", b"recursesubmodules"},
}
GIT_SUBSECTION_KEYS = {
    b"remote": {
        b"url", b"pushurl", b"fetch", b"push", b"mirror", b"tagopt", b"prune", b"prunetags",
        b"skipdefaultupdate", b"skipfetchall",
    },
    b"branch": {b"remote", b"pushremote", b"merge", b"rebase"},
}


@dataclass(frozen=True)
class Entry:
    kind: bytes
    mode: int
    size: int
    value: bytes


def require(condition, reason):
    if not condition:
        raise ValueError(reason)


def conflict(reason):
    raise ValueError(f"目标仓库 {LOCATION} 冲突：{reason}")


def path_components(name):
    raw = os.fsencode(name)
    parts = name.split("/")
    require(0 < len(raw) <= MAX_PATH and len(parts) <= MAX_DEPTH
            and all(part not in ("", ".", "..") and "\0" not in part
                    and len(os.fsencode(part)) <= 255 for part in parts),
            f"仓库归档路径无效：{name!r}")
    return tuple(parts)


def git_value(raw):
    escapes = {b"n": b"\n", b"t": b"\t", b"b": b"\b", b'"': b'"', b"\\": b"\\"}
    return re.sub(rb'\\(["\\ntb])', lambda match: escapes[match[1]], raw)


def verify_remote_url(value):
    reason = "仓库归档的 Git 远端地址包含外部传输助手或凭据信息"
    require(not value.startswith(b"-") and not re.search(rb"[\x00-\x1f\x7f]", value), reason)
    scheme, separator, location = value.partition(b"://")
    if not separator:
        helper, separator, _ = value.partition(b"::")
        require(not separator or b":" in helper or b"/" in helper, reason)
        return
    scheme = scheme.lower()
    require(scheme in (b"file", b"git", b"http", b"https", b"ssh"), reason)
    if scheme in (b"http", b"https"):
        require(b"?" not in location and b"#" not in location, reason)
    authority = re.split(rb"[/#?]", location, maxsplit=1)[0]
    user, separator, _ = authority.rpartition(b"@")
    if separator:
        require(scheme == b"ssh" and not re.search(rb"[:%/@]", user), reason)


def verify_git_config(data):
    try:
        data.decode("utf-8")
    except UnicodeDecodeError:
        raise ValueError("仓库归档的 .git/config 必须为 UTF-8") from None
    lines = data.split(b"\n")
    require(lines.pop() == b"" and len(lines) % 2 == 0,
            "仓库归档的 .git/config 格式无效")
    format_values = {}
    for section_line, variable_line in zip(lines[::2], lines[1::2]):
        section = GIT_SECTION.fullmatch(section_line)
        variable = GIT_VARIABLE.fullmatch(variable_line)
        require(section and variable, "仓库归档的 .git/config 格式无效")
        category, subsection = section.groups()
        key, value = variable.groups()
        allowed = GIT_SIMPLE_KEYS if subsection is None else GIT_SUBSECTION_KEYS
        require(key in allowed.get(category, ()), "仓库归档的 .git/config 含有未保留的设置")
        if subsection is not None:
            require(not re.search(rb"[\x00-\x1f\x7f]", git_value(subsection)),
                    "仓库归档的 .git/config 子节名称无效")
        value = git_value(value)
        if category == b"remote" and key in (b"url", b"pushurl"):
            verify_remote_url(value)
        if category == b"extensions" or key in (b"repositoryformatversion", b"bare"):
            require(key not in format_values, "仓库归档的 .git/config 含有重复的格式设置")
            format_values[key] = value
    version = format_values.pop(b"repositoryformatversion", None)
    require(format_values.pop(b"bare", None) == b"false" and (
        version == b"0" and not format_values
        or version == b"1" and format_values == {b"objectformat": b"sha256"}
    ), "仓库归档的 Git 工作树格式无效")
    return 64 if version == b"1" else 40


def verify_git_head(data, hex_size):
    head = data.removesuffix(b"\n").removesuffix(b"\r")
    if not head.startswith(b"ref: "):
        require(len(head) == hex_size and re.fullmatch(rb"[0-9a-fA-F]+", head)
                and head != b"0" * hex_size, "仓库归档的 Git HEAD 对象标识无效")
        return
    branch = head.removeprefix(b"ref: ")
    parts = path_components(os.fsdecode(branch))
    require(branch.startswith(b"refs/heads/") and not branch.endswith(b".")
            and not re.search(rb"[\x00-\x20\x7f~^:?*\[\\]|\.\.|@\{", branch)
            and all(not part.startswith(".") and not part.endswith(".lock") for part in parts),
            "仓库归档的 Git HEAD 分支名称无效")


def verify_git_entry(parts, kind, git):
    git_paths = [index for index, part in enumerate(parts) if part.lower() == ".git"]
    if not git_paths:
        return
    name = "/".join(parts)
    require(git and git_paths == [0] and parts[0] == ".git" and kind != tarfile.SYMTYPE,
            f"仓库归档的 Git 路径无效：{name!r}")
    if kind == tarfile.DIRTYPE:
        valid = (
            name in (".git", ".git/objects", ".git/objects/pack", ".git/info")
            or re.fullmatch(r"\.git/objects/[0-9a-f]{2}", name)
            or len(parts) >= 2 and parts[1] in ("refs", "logs")
        )
    else:
        valid = (
            name in (".git/HEAD", ".git/config", ".git/index", ".git/packed-refs",
                     ".git/info/exclude", ".git/info/attributes", ".git/info/sparse-checkout")
            or re.fullmatch(r"\.git/sharedindex\.(?:[0-9a-f]{40}|[0-9a-f]{64})", name)
            or re.fullmatch(r"\.git/objects/[0-9a-f]{2}/(?:[0-9a-f]{38}|[0-9a-f]{62})", name)
            or re.fullmatch(r"\.git/objects/pack/pack-(?:[0-9a-f]{40}|[0-9a-f]{64})\.(?:pack|idx)", name)
            or len(parts) >= 3 and parts[1] in ("refs", "logs")
        )
    require(valid, f"仓库归档包含未保留的 Git 路径：{name!r}")


def archive_metadata(description, *, optional=False):
    data = json.loads((description / "install.json").read_bytes())
    digest = data.get("repository_sha256")
    git = data.get("repository_git")
    archive = description / "repo.tar.zst"
    if optional and "repository_sha256" not in data and "repository_git" not in data:
        require(not archive.exists() and not archive.is_symlink(), "仓库载荷缺少安装描述")
        return None
    require(isinstance(digest, str) and re.fullmatch(r"[0-9a-f]{64}", digest)
            and type(git) is bool, "安装描述中的仓库 SHA-256 或 Git 标志无效")
    return archive, digest, git


class TarReader:
    def __init__(self, stream):
        self.stream = stream
        self.remaining = MAX_TAR

    def read(self, size):
        require(0 <= size <= self.remaining, "仓库归档解包大小超限")
        data = self.stream.read(size)
        require(len(data) == size, "仓库归档意外结束")
        self.remaining -= size
        return data

    def padding(self, size):
        data = self.read(-size % tarfile.BLOCKSIZE)
        require(not any(data), "仓库归档的填充无效")

    def members(self):
        fields = {}
        while (header := self.read(tarfile.BLOCKSIZE)) != ZERO_BLOCK:
            member = tarfile.TarInfo.frombuf(header, "utf-8", "surrogateescape")
            require(0 <= member.size <= self.remaining, "仓库归档的成员大小超限")
            kind = member.type
            if kind in LONG_FIELDS:
                require(kind not in fields and 1 <= member.size <= MAX_PATH + 1,
                        "仓库归档的 GNU 扩展路径无效")
                name = self.read(member.size)
                require(name.endswith(b"\0") and b"\0" not in name[:-1],
                        "仓库归档的 GNU 扩展路径无效")
                fields[kind] = os.fsdecode(name[:-1])
            else:
                require(kind in (*REGULAR, tarfile.DIRTYPE, tarfile.SYMTYPE),
                        "仓库归档包含不支持的成员类型")
                require(tarfile.GNUTYPE_LONGLINK not in fields or kind == tarfile.SYMTYPE,
                        "仓库归档的 GNU 链接路径无效")
                name = fields.get(tarfile.GNUTYPE_LONGNAME, member.name)
                if kind == tarfile.DIRTYPE:
                    name = name.removesuffix("/")
                link = fields.get(tarfile.GNUTYPE_LONGLINK, member.linkname)
                fields.clear()
                yield member, path_components(name), link
            self.padding(member.size)
        require(not fields and self.read(tarfile.BLOCKSIZE) == ZERO_BLOCK,
                "仓库归档缺少结束标记")
        # GNU tar can pad to its default 10 KiB record after the end markers.
        trailing = self.stream.read(10 * 1024)
        require(len(trailing) < 10 * 1024 and not any(trailing),
                "仓库归档结束标记后存在多余内容")


def check_links(entries):
    for path, entry in entries.items():
        if entry.kind != tarfile.SYMTYPE:
            continue
        # Resolve in archive order independently of the host filesystem. A
        # relative path can escape after crossing a symlink to a shallower directory.
        name = "/".join(path)
        escape = f"仓库归档的符号链接指向工作区之外：{name!r}"
        reserved = f"仓库归档的符号链接指向保留路径：{name!r}"
        deep = f"仓库归档的符号链接目标层数超限：{name!r}"
        missing = f"仓库归档的符号链接目标缺失或上级项不是目录：{name!r}"
        base = list(path[:-1])
        pending = deque(os.fsdecode(entry.value).split("/"))
        followed = 1
        while pending:
            part = pending.popleft()
            if part in ("", "."):
                continue
            if part == "..":
                require(base, escape)
                base.pop()
                continue
            require(part.lower() != ".git" and (base or part != CURRENT), reserved)
            base.append(part)
            require(len(base) <= MAX_DEPTH, deep)
            item = entries.get(tuple(base))
            require(item is not None, missing)
            if item.kind == tarfile.SYMTYPE:
                followed += 1
                require(followed <= 40, deep)
                base.pop()
                pending.extendleft(reversed(os.fsdecode(item.value).split("/")))
            elif pending:
                require(item.kind == tarfile.DIRTYPE, missing)


def read_content(read, size, out=None, capture=False):
    digest = hashlib.sha256()
    data = bytearray() if capture else None
    while size:
        length = min(size, CHUNK)
        chunk = read(length)
        require(len(chunk) == length, "仓库文件大小与记录不一致")
        digest.update(chunk)
        if out is not None:
            out.write(chunk)
        if data is not None:
            data.extend(chunk)
        size -= length
    return digest.digest(), bytes(data) if data is not None else None


def finish_file(output, gid, mode):
    output.flush()
    os.fchown(output.fileno(), 0, gid)
    os.fchmod(output.fileno(), mode)
    os.fsync(output.fileno())


def read_members(reader, git, staging, gid):
    entries = {}
    path_bytes = 0
    head = hex_size = None
    for member, parts, link in reader.members():
        name = "/".join(parts)
        require(parts[0] != CURRENT, f"仓库归档占用了保留路径：{name!r}")
        require(len(entries) < MAX_ENTRIES and parts not in entries,
                f"仓库归档的成员数量超限或路径重复：{name!r}")
        kind = tarfile.REGTYPE if member.type in REGULAR else member.type
        path_bytes += len(os.fsencode(name))
        if kind == tarfile.SYMTYPE:
            path_bytes += len(os.fsencode(link))
        require(path_bytes <= MAX_PATH_BYTES, "仓库归档的路径总大小超限")
        verify_git_entry(parts, kind, git)
        if kind == tarfile.REGTYPE:
            mode = 0o770 if member.mode & 0o111 else 0o660
            limit = {".git/config": MIB, ".git/HEAD": MAX_PATH + 8}.get(name)
            capture = limit is not None
            require(not capture or member.size <= limit, f"仓库归档的 {name!r} 大小超限")
            if staging is None:
                value, data = read_content(reader.read, member.size, capture=capture)
            else:
                dest = staging.joinpath(*parts)
                dest.parent.mkdir(mode=0o700, parents=True, exist_ok=True)
                with dest.open("xb") as output:
                    value, data = read_content(reader.read, member.size, output, capture=capture)
                    finish_file(output, gid, mode)
            if name == ".git/config":
                hex_size = verify_git_config(data)
            elif name == ".git/HEAD":
                head = data
        else:
            require(member.size == 0, f"仓库归档包含大小无效的目录或符号链接：{name!r}")
            mode, value = 0o770, b""
            if kind == tarfile.SYMTYPE:
                mode, value = 0o777, os.fsencode(link)
                require(0 < len(value) <= MAX_PATH and not value.startswith(b"/") and b"\0" not in value,
                        f"仓库归档包含无效的相对符号链接：{name!r}")
        entries[parts] = Entry(kind, mode, member.size, value)
    for parts in entries:
        if len(parts) > 1:
            parent = entries.get(parts[:-1])
            require(parent is not None and parent.kind == tarfile.DIRTYPE,
                    f"仓库归档路径的父项不是目录：{'/'.join(parts)!r}")
    if git:
        require(all(parts in entries and entries[parts].kind == kind for parts, kind in (
            ((".git",), tarfile.DIRTYPE), ((".git", "config"), tarfile.REGTYPE),
            ((".git", "HEAD"), tarfile.REGTYPE), ((".git", "objects"), tarfile.DIRTYPE),
            ((".git", "refs"), tarfile.DIRTYPE),
        )), "仓库归档缺少 Git 工作树所需文件")
        verify_git_head(head, hex_size)
    check_links(entries)
    return entries


def read_repository(description, staging=None, gid=None, *, optional=False):
    metadata = archive_metadata(description, optional=optional)
    if metadata is None:
        return None
    archive, digest, git = metadata
    with os.fdopen(os.open(archive, FILE_FLAGS), "rb") as source:
        info = os.fstat(source.fileno())
        require(stat.S_ISREG(info.st_mode) and 0 < info.st_size <= MAX_ARCHIVE,
                "仓库归档必须是大小受限的普通文件")
        require(hashlib.file_digest(source, "sha256").hexdigest() == digest,
                "仓库归档 SHA-256 校验失败")
        source.seek(0)
        with subprocess.Popen(["zstd", "-q", "-d", "-c", "-M64MiB"], stdin=source,
                              stdout=subprocess.PIPE, stderr=subprocess.DEVNULL) as decompressor:
            try:
                entries = read_members(TarReader(decompressor.stdout), git, staging, gid)
                require(decompressor.wait() == 0, "仓库归档无法解压")
            finally:
                if decompressor.poll() is None:
                    decompressor.kill()
    return entries


def clear_acl(fd):
    for attr in (ACL_ACCESS, ACL_DEFAULT):
        try:
            os.removexattr(fd, attr)
        except OSError as error:
            if error.errno not in (errno.ENODATA, errno.ENOTSUP):
                raise


@contextmanager
def target_parent(root, relative, create=False, gid=None):
    parts = path_components(relative)
    fd = os.open(root, DIR_FLAGS)
    try:
        for part in parts[:-1]:
            try:
                child = os.open(part, DIR_FLAGS, dir_fd=fd)
            except FileNotFoundError:
                if not create:
                    yield None, parts[-1]
                    return
                created = True
                try:
                    os.mkdir(part, mode=0o755, dir_fd=fd)
                except FileExistsError:
                    created = False
                child = os.open(part, DIR_FLAGS, dir_fd=fd)
                if created:
                    try:
                        clear_acl(child)
                        os.fchmod(child, 0o755)
                        os.fsync(child)
                        os.fsync(fd)
                    except OSError:
                        os.close(child)
                        raise
            except (NotADirectoryError, IsADirectoryError):
                conflict(f"上级路径 {part!r} 不是安全目录")
            os.close(fd)
            fd = child
            info = os.fstat(fd)
            if info.st_uid != 0 or info.st_mode & 0o022:
                conflict(f"上级路径 {part!r} 可由其他账号写入")
            if gid is not None and not (info.st_mode & 0o001 or
                                        info.st_gid == gid and info.st_mode & 0o010):
                conflict(f"dotm 组无法访问上级路径 {part!r}")
        yield fd, parts[-1]
    finally:
        os.close(fd)


def group_id(root, relative):
    with target_parent(root, relative) as (parent, name):
        if parent is None:
            return None
        try:
            source = os.fdopen(os.open(name, FILE_FLAGS, dir_fd=parent), "rb")
        except FileNotFoundError:
            return None
        with source:
            info = os.fstat(source.fileno())
            require(stat.S_ISREG(info.st_mode) and info.st_uid == 0 and not info.st_mode & 0o022
                    and info.st_size <= 4 * MIB, "目标系统的 /etc/group 权限或类型无效")
            data = source.read(4 * MIB + 1)
            require(len(data) <= 4 * MIB, "目标系统的 /etc/group 大小超限")
    matches = [line.split(b":") for line in data.splitlines() if line.startswith(b"dotm:")]
    if not matches:
        return None
    require(len(matches) == 1 and len(matches[0]) == 4 and re.fullmatch(rb"[0-9]{1,10}", matches[0][2]),
            "目标系统的 dotm 组无效")
    gid = int(matches[0][2])
    require(0 < gid < 2**32 - 1, "目标系统的 dotm 组无效")
    return gid


def check_mode(info, gid, mode, device, path):
    if (info.st_uid, info.st_gid, stat.S_IMODE(info.st_mode), info.st_dev) != (0, gid, mode, device):
        conflict(f"{path!r} 的所有者、权限或挂载与仓库载荷不一致")


def check_attributes(fd, path):
    if {ACL_ACCESS, ACL_DEFAULT, CAPABILITY}.intersection(os.listxattr(fd)):
        conflict(f"{path!r} 含有额外权限")


def check_mounts(repo):
    path = os.fsencode(os.readlink(f"/proc/self/fd/{repo}"))
    with open("/proc/self/mountinfo", "rb") as source:
        for line in source:
            mount = line.split()[4]
            mount = re.sub(rb"\\([0-7]{3})", lambda item: bytes((int(item[1], 8),)), mount)
            if mount == path or mount.startswith(path + b"/"):
                conflict("仓库内存在独立挂载")


@contextmanager
def open_current(repo, device, *, required=True):
    try:
        fd = os.open(CURRENT, DIR_FLAGS, dir_fd=repo)
    except FileNotFoundError:
        if required:
            conflict(f"缺少保留目录 {CURRENT!r}")
        yield None
        return
    try:
        check_mode(os.fstat(fd), 0, 0o755, device, CURRENT)
        check_attributes(fd, CURRENT)
        yield fd
    finally:
        os.close(fd)


def verify_current(repo, device):
    with open_current(repo, device):
        pass


def verify_identity(current, device, identity):
    try:
        key = os.open(IDENTITY, os.O_PATH | os.O_NOFOLLOW, dir_fd=current)
    except FileNotFoundError:
        return False
    try:
        info = os.fstat(key)
        reason = "目标系统工作区私钥不一致或权限不安全"
        require(identity is not None and stat.S_ISREG(info.st_mode) and
                (info.st_uid, info.st_gid, stat.S_IMODE(info.st_mode), info.st_nlink,
                 info.st_dev, info.st_size) == (0, 0, 0o600, 1, device, len(identity)), reason)
        with open(f"/proc/self/fd/{key}", "rb") as source:
            check_attributes(source.fileno(), IDENTITY)
            require(source.read(len(identity) + 1) == identity, reason)
    finally:
        os.close(key)
    return True


def install_identity(current, identity):
    with tempfile.NamedTemporaryFile(dir=f"/proc/self/fd/{current}", prefix=".dotm-",
                                     delete=False) as pending:
        name = os.path.basename(pending.name)
        try:
            clear_acl(pending.fileno())
            os.fchown(pending.fileno(), 0, 0)
            os.fchmod(pending.fileno(), 0o600)
            pending.write(identity)
            pending.flush()
            os.fsync(pending.fileno())
            publish(current, current, name, IDENTITY)
            os.fsync(current)
        finally:
            try:
                os.unlink(name, dir_fd=current)
            except FileNotFoundError:
                pass


def target_identity(root, relative, gid, identity, required, write):
    with target_parent(root, relative) as (parent, name):
        try:
            if parent is None:
                raise FileNotFoundError
            repo = os.open(name, DIR_FLAGS, dir_fd=parent)
        except FileNotFoundError:
            if required:
                conflict("目标缺少已记录的仓库")
            return
        try:
            if gid is None:
                conflict("无法核对现有仓库的 dotm 组")
            device = os.fstat(parent).st_dev
            check_mode(os.fstat(repo), gid, ROOT_MODE, device, LOCATION)
            check_attributes(repo, LOCATION)
            check_mounts(repo)
            with open_current(repo, device, required=required) as current:
                if current is None:
                    return
                found = verify_identity(current, device, identity)
                if write and identity is not None and not found:
                    install_identity(current, identity)
                    found = verify_identity(current, device, identity)
                require(not required or identity is None or found, "目标系统缺少工作区私钥")
        finally:
            os.close(repo)


def verify_tree(repo, entries, gid, device, current_required):
    seen = 0
    current = False
    check_mounts(repo)

    def walk(parent, parts):
        nonlocal seen, current
        path = "/".join(parts) or LOCATION
        check_mode(os.fstat(parent), gid, 0o770 if parts else ROOT_MODE, device, path)
        check_attributes(parent, path)
        with os.scandir(parent) as iterator:
            for item in iterator:
                if not parts and item.name == CURRENT:
                    verify_current(parent, device)
                    current = True
                    continue
                relative = (*parts, item.name)
                name = "/".join(relative)
                entry = entries.get(relative)
                if entry is None:
                    conflict(f"存在载荷以外的路径 {name!r}")
                seen += 1
                info = item.stat(follow_symlinks=False)
                check_mode(info, gid, entry.mode, device, name)
                kind = entry.kind
                if kind == tarfile.DIRTYPE and stat.S_ISDIR(info.st_mode):
                    child = os.open(item.name, DIR_FLAGS, dir_fd=parent)
                    try:
                        walk(child, relative)
                    finally:
                        os.close(child)
                elif kind == tarfile.SYMTYPE and stat.S_ISLNK(info.st_mode):
                    if os.fsencode(os.readlink(item.name, dir_fd=parent)) != entry.value:
                        conflict(f"{name!r} 的链接目标与仓库载荷不一致")
                elif kind == tarfile.REGTYPE and stat.S_ISREG(info.st_mode):
                    with os.fdopen(os.open(item.name, FILE_FLAGS, dir_fd=parent), "rb") as source:
                        opened = os.fstat(source.fileno())
                        check_mode(opened, gid, entry.mode, device, name)
                        check_attributes(source.fileno(), name)
                        if not (stat.S_ISREG(opened.st_mode) and opened.st_nlink == 1
                                and opened.st_size == entry.size):
                            conflict(f"{name!r} 的类型、链接数或大小与仓库载荷不一致")
                        try:
                            digest, _ = read_content(source.read, entry.size)
                        except ValueError:
                            conflict(f"{name!r} 的大小与仓库载荷不一致")
                        if digest != entry.value or source.read(1):
                            conflict(f"{name!r} 的内容与仓库载荷不一致")
                else:
                    conflict(f"{name!r} 的文件类型与仓库载荷不一致")
    walk(repo, ())
    if seen != len(entries):
        conflict("缺少载荷中的路径")
    if current_required and not current:
        conflict(f"缺少保留目录 {CURRENT!r}")


def verify_existing(description, parent, name, gid, required=False, entries=None, current_required=False):
    try:
        if parent is None:
            raise FileNotFoundError
        repo = os.open(name, DIR_FLAGS, dir_fd=parent)
    except FileNotFoundError:
        if required:
            conflict("目标缺少已记录的仓库")
        return False
    except NotADirectoryError:
        conflict("现有路径是符号链接或其他非目录项")
    try:
        if gid is None:
            conflict("无法核对现有仓库的 dotm 组")
        if entries is None:
            entries = read_repository(description)
        verify_tree(repo, entries, gid, os.fstat(parent).st_dev, current_required)
    finally:
        os.close(repo)
    return True


def stage_tree(staging, entries, gid):
    directories = [staging]
    for parts, item in entries.items():
        path = staging.joinpath(*parts)
        if item.kind == tarfile.DIRTYPE:
            path.mkdir(mode=0o700, parents=True, exist_ok=True)
            directories.append(path)
    for parts, item in entries.items():
        if item.kind == tarfile.SYMTYPE:
            path = staging.joinpath(*parts)
            path.symlink_to(os.fsdecode(item.value))
            os.chown(path, 0, gid, follow_symlinks=False)
    for path in sorted(directories, key=lambda item: len(item.parts), reverse=True):
        fd = os.open(path, DIR_FLAGS)
        try:
            os.fchown(fd, 0, gid)
            os.fchmod(fd, ROOT_MODE if path == staging else 0o770)
            os.fsync(fd)
        finally:
            os.close(fd)


def ensure_current(parent, name):
    repo = os.open(name, DIR_FLAGS, dir_fd=parent)
    try:
        try:
            os.mkdir(CURRENT, mode=0o755, dir_fd=repo)
        except FileExistsError:
            verify_current(repo, os.fstat(repo).st_dev)
            return
        fd = os.open(CURRENT, DIR_FLAGS, dir_fd=repo)
        try:
            clear_acl(fd)
            os.fchown(fd, 0, 0)
            os.fchmod(fd, 0o755)
            os.fsync(fd)
            os.fsync(repo)
        finally:
            os.close(fd)
    finally:
        os.close(repo)


def publish(staging, parent, source, name):
    # Linux renameat2 with RENAME_NOREPLACE makes the existence check and
    # publish indivisible, including when the conflicting directory is empty.
    rename = ctypes.CDLL(None, use_errno=True).renameat2
    rename.argtypes = (ctypes.c_int, ctypes.c_char_p, ctypes.c_int, ctypes.c_char_p, ctypes.c_uint)
    rename.restype = ctypes.c_int
    if rename(staging, os.fsencode(source), parent, os.fsencode(name), 1) != 0:
        error = ctypes.get_errno()
        raise OSError(error, os.strerror(error), name)


@contextmanager
def protected_stage(parent, digest):
    name = ".dotm-install-repo-stage-" + digest
    try:
        os.mkdir(name, mode=0o700, dir_fd=parent)
    except FileExistsError:
        # The parent directory is locked. Only recover an installer staging
        # directory for this exact input with its private owner and shape.
        try:
            old = os.open(name, DIR_FLAGS, dir_fd=parent)
        except NotADirectoryError:
            conflict("仓库暂存路径已被占用")
        try:
            info = os.fstat(old)
            with os.scandir(old) as items:
                unexpected = any(item.name != "repo" or not item.is_dir(follow_symlinks=False)
                                 for item in items)
            if (info.st_uid != 0 or stat.S_IMODE(info.st_mode) != 0o700
                    or info.st_dev != os.fstat(parent).st_dev or unexpected):
                conflict("仓库暂存路径已被占用")
            check_mounts(old)
        finally:
            os.close(old)
        shutil.rmtree(name, dir_fd=parent)
        os.mkdir(name, mode=0o700, dir_fd=parent)
    stage = os.open(name, DIR_FLAGS, dir_fd=parent)
    try:
        clear_acl(stage)
        yield stage
    finally:
        os.close(stage)
        shutil.rmtree(name, dir_fd=parent)


def install(description, root):
    gid = group_id(root, "etc/group")
    require(gid is not None, "目标系统缺少 dotm 组，无法发布工作区仓库")
    with target_parent(root, LOCATION.lstrip("/"), create=True, gid=gid) as (parent, name):
        fcntl.flock(parent, fcntl.LOCK_EX)
        if verify_existing(description, parent, name, gid):
            ensure_current(parent, name)
            return
        _, digest, _ = archive_metadata(description)
        with protected_stage(parent, digest) as stage:
            staging = Path(f"/proc/self/fd/{stage}/repo")
            staging.mkdir(mode=0o700)
            entries = read_repository(description, staging=staging, gid=gid)
            stage_tree(staging, entries, gid)
            ensure_current(stage, staging.name)
            verify_existing(description, stage, staging.name, gid, required=True, entries=entries,
                            current_required=True)
            try:
                publish(stage, parent, staging.name, name)
            except FileExistsError:
                verify_existing(description, parent, name, gid, required=True, entries=entries)
                ensure_current(parent, name)
            os.fsync(stage)
            os.fsync(parent)


def main():
    parser = argparse.ArgumentParser()
    operations = parser.add_subparsers(dest="operation", required=True)
    operations.add_parser("validate").add_argument("description", type=Path)
    for operation in ("install", "verify", "preflight", "group"):
        command = operations.add_parser(operation)
        if operation != "group":
            command.add_argument("description", type=Path)
        command.add_argument("root", type=Path)
        if operation in ("preflight", "group"):
            command.add_argument("relative")
        if operation == "preflight":
            command.add_argument("gid", type=int, nargs="?")
            command.add_argument("--required", action="store_true")
    for operation in ("preflight-key", "verify-key", "install-key"):
        command = operations.add_parser(operation)
        command.add_argument("root", type=Path)
        command.add_argument("identity", type=Path, nargs="?")
        if operation == "preflight-key":
            command.add_argument("--relative", required=True)
            command.add_argument("--gid", type=int)
            command.add_argument("--required", action="store_true")
    args = parser.parse_args()
    os.umask(0o022)
    if args.operation == "validate":
        read_repository(args.description)
    elif args.operation == "group":
        gid = group_id(args.root, args.relative)
        if gid is not None:
            print(gid)
    elif args.operation == "install":
        install(args.description, args.root)
    elif args.operation.endswith("-key"):
        preflight = args.operation == "preflight-key"
        identity = args.identity.read_bytes() if args.identity is not None else None
        target_identity(args.root, args.relative if preflight else LOCATION.lstrip("/"),
                        args.gid if preflight else group_id(args.root, "etc/group"),
                        identity, not preflight or args.required, args.operation == "install-key")
    else:
        archive_metadata(args.description)
        readonly = args.operation == "preflight"
        required = not readonly or args.required
        relative = args.relative if readonly else LOCATION.lstrip("/")
        gid = args.gid if readonly else group_id(args.root, "etc/group")
        with target_parent(args.root, relative, gid=gid) as (parent, name):
            verify_existing(args.description, parent, name, gid, required=required,
                            current_required=required)


if __name__ == "__main__":
    try:
        main()
    except (OSError, ValueError, KeyError, TypeError, AttributeError, tarfile.TarError) as error:
        if isinstance(error, FileNotFoundError) and error.filename == "zstd":
            detail = "读取工作区仓库需要 zstd 命令"
        else:
            detail = str(error) if type(error) is ValueError else "无法读取或安装工作区仓库"
        print(f"dotm 安装: {detail}", file=sys.stderr)
        sys.exit(1)
