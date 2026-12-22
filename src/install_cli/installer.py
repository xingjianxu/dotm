"""Installer metadata, credentials, and target readback."""

from collections import defaultdict
import getpass
import hashlib
import json
import os
from pathlib import Path
import re
import secrets
import stat
import subprocess
import sys
import tempfile
import warnings


MIB = 1024 * 1024
FSTAB_BEGIN = b"# BEGIN dotm managed disks"
FSTAB_END = b"# END dotm managed disks"
DISK_BINDING_LIMIT = MIB
DISK_ID = re.compile(r"[a-z][a-z0-9_-]{0,254}")
FILESYSTEMS = {"btrfs", "ext4", "swap", "vfat", "xfs"}
UUID = r"[0-9a-fA-F]{8}(?:-[0-9a-fA-F]{4}){3}-[0-9a-fA-F]{12}"
FAT_UUID = r"[0-9a-fA-F]{4}-[0-9a-fA-F]{4}"
PARTUUID = re.compile(rf"(?:{UUID}|[0-9a-fA-F]{{8}}-[0-9a-fA-F]{{2}})")
RANK = {"default": 0, "normal": 1, "force": 2}
ACTION_STATUSES = {"pending", "unknown", "failed", "succeeded", "skipped_install",
                   "already_succeeded"}
USER = re.compile(r"[a-z_][a-z0-9_-]*[$]?")
CRYPT_CHARS = rb"[./A-Za-z0-9]"
LOGIN_HASH = re.compile(rb"|".join((
    rb"\$1\$" + CRYPT_CHARS + rb"{1,8}\$" + CRYPT_CHARS + rb"{22}",
    rb"\$5\$(?:rounds=[0-9]{4,9}\$)?" + CRYPT_CHARS + rb"{1,16}\$" + CRYPT_CHARS + rb"{43}",
    rb"\$6\$(?:rounds=[0-9]{4,9}\$)?" + CRYPT_CHARS + rb"{1,16}\$" + CRYPT_CHARS + rb"{86}",
    rb"\$(?:y|gy)\$" + CRYPT_CHARS + rb"{1,11}\$" + CRYPT_CHARS + rb"{1,86}\$" + CRYPT_CHARS + rb"{43}",
    rb"\$2[aby]\$(?:0[4-9]|[12][0-9]|3[01])\$" + CRYPT_CHARS + rb"{53}",
)))


def sync_dir(path):
    fd = os.open(path, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW)
    try:
        os.fsync(fd)
    finally:
        os.close(fd)


def require(condition, diagnostic):
    if not condition:
        raise ValueError(diagnostic)


def atomic(path, data, mode=0o600, *, owner=None):
    with tempfile.NamedTemporaryFile(dir=path.parent, prefix=".dotm-", delete=False) as output:
        pending = Path(output.name)
        try:
            if owner is not None:
                os.fchown(output.fileno(), *owner)
            os.fchmod(output.fileno(), mode)
            output.write(data)
            output.flush()
            os.fsync(output.fileno())
            os.replace(pending, path)
            sync_dir(path.parent)
        finally:
            pending.unlink(missing_ok=True)


def write_json(path, value):
    atomic(path, (json.dumps(value, ensure_ascii=True, sort_keys=True) + "\n").encode())


def secure_path(value, kind):
    path = Path(value)
    require(path.is_absolute() and str(path) == value and path != Path("/")
            and ".." not in path.parts and re.fullmatch(r"/[a-zA-Z0-9_./+-]+", value),
            "安装目录须为不含空格与特殊字符的规范绝对路径")
    parents = list(reversed(path.parents))
    for parent in parents + ([] if kind == "new" else [path]):
        info = parent.lstat()
        require(stat.S_ISDIR(info.st_mode) and info.st_uid == 0
                and (info.st_mode & 0o022 == 0 or info.st_mode & stat.S_ISVTX),
                f"安装目录不安全: {parent}")
    if kind == "new":
        require(not os.path.lexists(path), f"安装状态目录已存在: {path}")
    elif kind == "private":
        require(stat.S_IMODE(path.stat().st_mode) == 0o700,
                f"安装目录权限必须为 0700: {path}")
    elif kind == "empty":
        require(not any(path.iterdir()), f"安装根目录非空: {path}")


def control(path):
    info = path.lstat()
    require(stat.S_ISREG(info.st_mode) and info.st_uid == 0 and info.st_nlink == 1
            and stat.S_IMODE(info.st_mode) == 0o600 and info.st_size <= 128 * MIB,
            f"安装状态文件无效: {path.name}")


def contents_at(archive, name):
    return subprocess.run(["bsdtar", "-xOf", archive, name], check=True,
                          stdout=subprocess.PIPE, stderr=subprocess.DEVNULL).stdout


def select(candidates, field, account):
    if not candidates:
        return None
    rank = max(rank for rank, _ in candidates)
    selected = [value for candidate, value in candidates if candidate == rank]
    require(all(value == selected[0] for value in selected),
            f"账号 {account} 的 {field} 声明冲突")
    return selected[0]


def attribute(value):
    if isinstance(value, dict) and "$dotm" in value:
        return RANK[value["$dotm"]], value["value"]
    return RANK["normal"], value


def collect_accounts(directory, verify_secrets=True):
    manifest = json.loads(contents_at(directory / "bundle.tar.zst", "manifest.json"))
    fields = defaultdict(lambda: defaultdict(list))
    declared = {"root"}
    watched = ("locked", "nologin", "system", "uid", "primary_group", "home")
    for entry in manifest["declarations"]:
        if entry["kind"] == "login_shell":
            if "shell" in entry["attributes"]:
                fields[entry["target_user"]]["shell"].append(attribute(entry["attributes"]["shell"]))
        if entry["kind"] != "ensure_user":
            continue
        name = entry["arguments"][0]
        require(USER.fullmatch(name), "本地账号名无效")
        declared.add(name)
        account = fields[name]
        for key in watched:
            if key in entry["attributes"]:
                account[key].append(attribute(entry["attributes"][key]))
        content = entry.get("content")
        if content:
            secret, = content["secret_parts"]
            digest = secret["blob"]
            require(isinstance(digest, str) and re.fullmatch(r"[0-9a-f]{64}", digest),
                    "密码密文对象摘要无效")
            account["password"].append((RANK[content["priority"]], (secret["item"]["name"], digest)))
    result = {}
    uids = {}
    for name in sorted(declared):
        account = {key: select(values, key, name) for key, values in fields[name].items()}
        shell = account.pop("shell", None)
        if shell:
            account["shell"] = shell["path"]
        require(not (account.get("nologin") and shell),
                f"账号 {name} 的登录 Shell 声明冲突")
        if (uid := account.get("uid")) is not None:
            require(uid not in uids, f"UID {uid} 同时声明给了 {uids.get(uid)} 和 {name}")
            uids[uid] = name
        password = account.pop("password", None)
        if account.get("locked") is False:
            require(password is not None, f"显式解锁的账号 {name} 在安装时必须声明 password_hash")
        if password:
            if verify_secrets:
                _, digest = password
                data = (directory / "secrets" / digest).read_bytes().rstrip(b"\r\n")
                require(LOGIN_HASH.fullmatch(data), f"账号 {name} 的本地登录密码哈希无效")
            account["credential"] = True
        result[name] = account
    return result


def accounts(directory):
    write_json(directory / "accounts.json", collect_accounts(directory, verify_secrets=True))


def select_login(candidates):
    eligible = {name: account for name, account in candidates.items()
                if not (account.get("locked") or account.get("nologin") or account.get("system"))
                and Path(account.get("shell") or "/bin/bash").name not in ("false", "nologin")}
    require(eligible, "没有可用于本地控制台登录的账号，请检查账号声明")
    order = sorted(eligible, key=lambda name: (name != "root", name))
    for name in order:
        if eligible[name].get("credential"):
            print(name, "configured")
            return
    for name in order:
        if eligible[name].get("locked") is not False:
            print(name, "initial")
            return
    raise ValueError("没有可设置初始密码的本地账号，请声明 password_hash")


def login_choice(directory):
    select_login(json.loads((directory / "accounts.json").read_bytes()))


def login_plan(directory):
    select_login(collect_accounts(directory, verify_secrets=False))


def validate_initial_password(directory, name):
    require(USER.fullmatch(name), "本地登录账号无效")
    path = directory / "initial-password"
    info = path.lstat()
    require(stat.S_ISREG(info.st_mode) and info.st_uid == 0 and info.st_nlink == 1
            and stat.S_IMODE(info.st_mode) == 0o600 and info.st_size <= 4096,
            "预置初始密码文件无效")
    raw = path.read_bytes()
    require(raw.endswith(b"\n") and raw.count(b"\n") == 1, "预置初始密码格式无效")
    line = raw[:-1]
    account, sep, digest = line.partition(b":")
    require(sep == b":" and account == name.encode() and LOGIN_HASH.fullmatch(digest),
            "预置初始密码与登录账号不匹配或哈希无效")


def initial_password(directory, name):
    require(USER.fullmatch(name), "本地登录账号无效")
    with open("/dev/tty", "w") as terminal, warnings.catch_warnings():
        warnings.simplefilter("error", getpass.GetPassWarning)
        require(terminal.isatty(), "设置初始密码需要控制终端")
        first = getpass.getpass(f"请设置 {name} 的初始密码: ", stream=terminal)
        again = getpass.getpass("请再次输入初始密码: ", stream=terminal)
    require(first and first == again and "\0" not in first, "两次输入的初始密码不一致或为空")
    digest = subprocess.run(["openssl", "passwd", "-6", "-stdin"],
                            input=first.encode() + b"\n", stdout=subprocess.PIPE,
                            stderr=subprocess.DEVNULL, check=True).stdout.strip()
    require(LOGIN_HASH.fullmatch(digest), "无法生成初始密码哈希")
    atomic(directory / "initial-password", name.encode() + b":" + digest + b"\n")


def login_verify(root, name):
    require(USER.fullmatch(name), "本地登录账号无效")
    for suffix, length in (("passwd", 7), ("shadow", 9)):
        path = root / "etc" / suffix
        require(path.is_file() and not path.is_symlink(), "目标系统本地账号数据库不可用")
        rows = [row.split(b":") for row in path.read_bytes().splitlines()
                if row.split(b":", 1)[0] == name.encode()]
        require(len(rows) == 1 and len(rows[0]) == length,
                f"无法验证本地控制台登录账号 {name}")
        row = rows[0]
        if suffix == "passwd":
            shell = Path(os.fsdecode(row[6]))
            require(shell.is_absolute() and shell.name not in ("nologin", "false") and
                    subprocess.run(["chroot", root, "/usr/bin/test", "-x", str(shell)],
                                   check=False, stdout=subprocess.DEVNULL,
                                   stderr=subprocess.DEVNULL).returncode == 0,
                    f"账号 {name} 的本地登录 Shell 不可用")
        else:
            require(LOGIN_HASH.fullmatch(row[1]), f"账号 {name} 缺少可用的本地登录密码")


def home_requirements(directory):
    accounts = json.loads((directory / "accounts.json").read_bytes())
    for name, account in accounts.items():
        home = account.get("home") or f"/home/{name}"
        if name != "root" and home == f"/home/{name}":
            uid = account.get("uid")
            gid = account.get("primary_group")
            if type(uid) is int and type(gid) is int:
                print(f"{name}={uid}:{gid}")


def account_home(name, account):
    return Path(account.get("home") or ("/root" if name == "root" else f"/home/{name}"))


def directory_owner(path, logical):
    require(path.resolve() == path, f"HOME 属主冲突: {logical}")
    info = path.lstat()
    require(stat.S_ISDIR(info.st_mode), f"HOME 属主冲突: {logical}")
    return [info.st_uid, info.st_gid, info.st_ino]


def local_accounts(source, destination):
    require(source.is_file() and source.resolve() == source and source.stat().st_uid == 0,
            "恢复期间目标本地账号数据库不安全")
    result = {}
    for line in source.read_text().splitlines():
        row = line.split(":")
        if len(row) == 7 and USER.fullmatch(row[0]):
            require(row[0] not in result, "目标本地账号重复")
            result[row[0]] = {"uid": int(row[2]), "gid": int(row[3]), "home": row[5]}
    write_json(destination, result)


def home_check(directory, mounted, logical, recorded):
    accounts = json.loads((directory / "accounts.json").read_bytes())
    layout = json.loads((directory / "layout.json").read_bytes())
    mount_paths = [Path(mount["path"]) for mount in layout["mounts"] if mount["path"].startswith("/")]
    prior = json.loads(recorded.read_bytes()) if recorded else None
    target_file = directory / "local-accounts.json"
    installed = json.loads(target_file.read_bytes()) if target_file.exists() else {}

    def provides(path):
        return logical == max((item for item in mount_paths if path.is_relative_to(item)),
                              key=lambda item: len(item.parts))

    logical_home = Path("/home")
    locations = {str(account_home(name, account)) for name, account in accounts.items()
                 if provides(account_home(name, account))}
    if logical_home.is_relative_to(logical) and provides(logical_home):
        home = mounted / logical_home.relative_to(logical)
        if home.is_dir() and home.resolve() == home:
            locations.update(str(logical_home / child.name) for child in home.iterdir()
                             if child.name not in {".snapshots", "lost+found"} and
                             child.is_dir() and provides(logical_home / child.name))
    if logical.parent == logical_home:
        locations.add(str(logical))

    # Preserve the installation-time inventory and classify any directories that
    # appeared afterwards using the verified target passwd, never live NSS.
    if prior is not None:
        locations.update(item for item in prior if provides(Path(item)))
    for name in sorted(locations):
        target = Path(name)
        path = mounted / target.relative_to(logical)
        present = directory_owner(path, target) if os.path.lexists(path) else None
        owners = [account for account, fields in accounts.items() if account_home(account, fields) == target]
        require(len(owners) < 2, f"多个账号共用了同一 HOME 路径 {target}")
        owner = owners[0] if owners else None
        if prior is not None:
            if name in prior and prior[name] is not None:
                require(present == prior[name], f"保留的 HOME 属主已变化: {target}")
            elif present is not None:
                entry = installed.get(owner)
                require(entry and entry["home"] == name
                        and [entry["uid"], entry["gid"]] == present[:2],
                        f"新增的 HOME 目录 {target} 与本次安装的账号不匹配")
            continue
        if present is not None:
            if owner:
                fields = accounts[owner]
                uid = 0 if owner == "root" else fields.get("uid")
                gid = 0 if owner == "root" else fields.get("primary_group")
                require(type(uid) is int and type(gid) is int,
                        f"保留的 HOME 目录 {target} 需要声明明确的 UID 与数字 primary_group")
                require(present[:2] == [uid, gid], f"HOME 属主冲突: {target}")
            for account, fields in accounts.items():
                if account == owner or account == "root":
                    continue
                uid = fields.get("uid")
                require(uid != present[0], f"HOME 属主冲突: {target} 的 UID 已被账号 {account} 声明")
                require(uid is not None or present[0] == 0,
                        f"存在既有 HOME 目录 {target}，无法为账号 {account} 安全自动分配 UID")
        print(json.dumps({"key": name, "value": present}))


def package_readback(resources, root):
    index = json.loads((resources / "manifest.json").read_bytes())
    text = subprocess.run(["pacman", "--root", root, "-Q"], check=True, capture_output=True,
                          text=True).stdout
    installed = dict(line.split(" ", 1) for line in text.splitlines())
    for package in index["packages"]:
        require(installed.get(package["name"]) == package["version"],
                f"目标系统缺少软件包或版本不一致: {package['name']}")
    dotm = root / "usr/bin/dotm"
    require(dotm.is_file() and dotm.resolve() == dotm and os.access(dotm, os.X_OK),
            "目标系统中的 dotm 可执行文件不可用")


def cleanup_target_resources(resources, root, digest):
    import shutil
    index = json.loads((resources / "manifest.json").read_bytes())
    if not index["rust"]:
        return
    target = root / "var/lib/dotm/install-resources"
    if not os.path.lexists(target):
        return
    require(target.resolve() == target and target.is_dir(), "暂存的 Rust 资源目录不安全")
    points = subprocess.run(["findmnt", "-rn", "-o", "TARGET"], check=True, capture_output=True,
                            text=True).stdout.splitlines()
    require(all(not Path(point).is_relative_to(target) for point in points),
            "暂存的 Rust 资源目录存在挂载")
    marker = target / "manifest.json"
    if not any(target.iterdir()):
        return
    require(marker.is_file() and not marker.is_symlink() and marker.stat().st_uid == 0
            and marker.stat().st_nlink == 1 and marker.read_text().strip() == digest,
            "暂存的 Rust 资源属于另一次安装")
    names = {item["file"] for item in index["rust"]}
    files = {item["file"]: item["sha256"] for item in index["files"] if item["file"] in names}
    dirs = {str(parent) for name in files for parent in Path(name).parents}
    for item in target.rglob("*"):
        require(not item.is_symlink(), "暂存的 Rust 资源包含符号链接")
        relative = str(item.relative_to(target))
        if item == marker:
            continue
        if item.is_dir():
            require(relative in dirs, "暂存的 Rust 资源包含未知目录")
        else:
            require(relative in files and item.is_file() and item.stat().st_nlink == 1,
                    "暂存的 Rust 资源包含未知文件")
            with item.open("rb") as handle:
                require(hashlib.file_digest(handle, "sha256").hexdigest() == files[relative],
                        "暂存的 Rust 资源摘要已变化")
    if (target / "rust").exists():
        shutil.rmtree(target / "rust")
    marker.unlink()
    target.rmdir()


def available(path):
    info = os.statvfs(path)
    return info.f_bavail * info.f_frsize


def archive_space(path, workspace):
    index = json.loads(contents_at(path, "manifest.json"))
    needed = sum(item["bytes"] for item in index["files"]) + 128 * MIB
    require(available(workspace) >= needed,
            f"工作目录空间不足，解压离线资源需要 {needed // MIB} MiB，请通过 --work-dir 指定其他目录")


def fstab_key(row):
    if row[2] != b"swap":
        return (b"mount", row[1])
    source = row[0]
    if source.startswith((b"UUID=", b"PARTUUID=")):
        source = source.upper()
    return (b"swap", source)


def fstab(root, expected_file, mode):
    require(mode in ("write", "verify"), "未知的 fstab 安装操作")
    expected = {}
    for line in expected_file.read_bytes().splitlines():
        row = tuple(line.split())
        require(len(row) == 6, "安装器生成的 fstab 条目无效")
        key = fstab_key(row)
        require(key not in expected, "安装器生成了重复的 fstab 条目")
        expected[key] = (row, line + b"\n")
    require((b"mount", b"/") in expected, "安装器生成的 fstab 缺少根挂载")

    path = root / "etc/fstab"
    require(path.parent.is_dir() and path.parent.resolve() == path.parent,
            "目标 /etc 不可用或包含符号链接")
    info = path.lstat() if os.path.lexists(path) else None
    if info is not None:
        require(stat.S_ISREG(info.st_mode) and info.st_nlink == 1,
                "目标 /etc/fstab 必须是普通文件")
    existing = path.read_bytes() if info is not None else b""
    outside = []
    found = {}
    inside = False
    fenced = False
    for line in existing.splitlines(keepends=True):
        body = line.rstrip(b"\r\n")
        if body == FSTAB_BEGIN:
            require(not fenced, "目标 /etc/fstab 存在重复的 dotm 磁盘围栏")
            inside = fenced = True
            continue
        if body == FSTAB_END:
            require(inside, "目标 /etc/fstab 存在未配对的 dotm 磁盘围栏")
            inside = False
            continue
        row = tuple(body.split(b"#", 1)[0].split())
        if row:
            require(len(row) >= 3, "目标 /etc/fstab 中存在无效条目")
            key = fstab_key(row)
            if key in expected:
                require(key not in found and row == expected[key][0],
                        f"目标 /etc/fstab 在 {os.fsdecode(row[1])} 处存在冲突")
                found[key] = (line, inside)
                continue
            require(not inside, "目标 /etc/fstab 的 dotm 磁盘围栏中存在未声明的条目")
        outside.append(line)

    require(not inside, "目标 /etc/fstab 缺少 dotm 磁盘围栏结束标记")
    if fenced:
        require(found.keys() == expected.keys() and all(owned for _, owned in found.values()),
                "目标 /etc/fstab 的 dotm 磁盘围栏缺少已验证的挂载条目")
    if mode == "verify":
        require(fenced, "目标 /etc/fstab 缺少 dotm 磁盘围栏")
        return
    if fenced:
        return

    prefix = b"".join(outside)
    if prefix and not prefix.endswith(b"\n"):
        prefix += b"\n"
    records = [found[key][0] if key in found else generated for key, (_, generated) in expected.items()]
    block = b"".join(line if line.endswith(b"\n") else line + b"\n" for line in records)
    owner = (0, 0) if os.geteuid() == 0 else None
    atomic(path, prefix + FSTAB_BEGIN + b"\n" + block + FSTAB_END + b"\n", 0o644, owner=owner)


def disk_binding_data(host, records):
    require(host and host not in (".", "..") and "/" not in host and "\0" not in host,
            "磁盘绑定的主机名无效")
    partitions = []
    names = set()
    uuids = set()
    partuuids = set()
    for line in records.splitlines():
        fields = line.split("\t")
        require(len(fields) == 5, "安装器生成的磁盘绑定条目无效")
        disk, partition, fs, uuid, partuuid = fields
        require(DISK_ID.fullmatch(disk) and DISK_ID.fullmatch(partition) and fs in FILESYSTEMS,
                f"磁盘绑定的逻辑分区无效: {disk}/{partition}")
        require(not uuid or re.fullmatch(FAT_UUID if fs == "vfat" else UUID, uuid),
                f"磁盘绑定的文件系统 UUID 无效: {disk}/{partition}")
        require(PARTUUID.fullmatch(partuuid), f"磁盘绑定的 PARTUUID 无效: {disk}/{partition}")
        require((disk, partition) not in names and partuuid.lower() not in partuuids
                and (not uuid or uuid.lower() not in uuids),
                f"重复的磁盘绑定条目: {disk}/{partition}")
        names.add((disk, partition))
        partuuids.add(partuuid.lower())
        if uuid:
            uuids.add(uuid.lower())
        partitions.append({"disk": disk, "partition": partition, "fs": fs,
                           "uuid": uuid, "partuuid": partuuid})
    require(partitions, "缺少磁盘绑定条目")
    data = (json.dumps({"schema": 1, "host": host, "partitions": partitions},
                       ensure_ascii=True, sort_keys=True) + "\n").encode()
    require(len(data) <= DISK_BINDING_LIMIT, "磁盘绑定文件过大")
    return data


def disk_binding(root, host, mode, records):
    require(mode in ("write", "verify"), "未知的磁盘绑定安装操作")
    data = disk_binding_data(host, records)
    require(root != Path("/") and root.resolve(strict=True) == root,
            "磁盘绑定需要规范的目标根目录")
    directory = root
    for component in ("", "var", "lib", "dotm"):
        if component:
            directory /= component
        if component == "dotm" and mode == "write" and not os.path.lexists(directory):
            directory.mkdir(mode=0o755)
            os.chown(directory, 0, 0)
            directory.chmod(0o755)
            sync_dir(directory.parent)
        info = directory.lstat()
        require(stat.S_ISDIR(info.st_mode) and info.st_uid == 0 and info.st_gid == 0
                and (info.st_mode & 0o022 == 0)
                and (component != "dotm" or stat.S_IMODE(info.st_mode) == 0o755),
                f"磁盘绑定目录不安全: {directory}")

    path = directory / "disk-binding.json"
    if os.path.lexists(path):
        fd = os.open(path, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK)
        with os.fdopen(fd, "rb") as handle:
            info = os.fstat(handle.fileno())
            require(stat.S_ISREG(info.st_mode) and info.st_uid == 0 and info.st_gid == 0
                    and info.st_nlink == 1 and stat.S_IMODE(info.st_mode) == 0o600
                    and info.st_size <= DISK_BINDING_LIMIT,
                    f"磁盘绑定文件不安全: {path}")
            current = handle.read(DISK_BINDING_LIMIT + 1)
        if current == data:
            return
        require(mode == "write", "实盘分区标识与安装磁盘绑定不一致")
    else:
        require(mode == "write", "缺少安装磁盘绑定文件")
    atomic(path, data, owner=(0, 0))


def safe_location(value):
    return isinstance(value, str) and re.fullmatch(r"[\w./@+-]{1,1024}", value) is not None


def safe_name(value):
    return isinstance(value, str) and re.fullmatch(r"[\w .@:+-]{1,200}", value) is not None


def no_autoconnect(directory):
    connections = json.loads((directory / "network.json").read_bytes())["connections"]
    return [name for name, item in sorted(connections.items())
            if safe_name(name) and item.get("autoconnect") is False]


def summarize(source, output, expected_id):
    data = json.loads(source.read_bytes())
    require(data["schema_version"] == 1 and data["command"] == "install-apply"
            and data["install_id"] == expected_id and len(data["hosts"]) == 1,
            "目标配置应用结果无效")
    host = data["hosts"][0]
    actions = []
    for item in host.get("actions", []):
        status = item["status"]
        if status is None:
            continue
        require(status in ACTION_STATUSES, "未知的目标安装动作状态")
        entries = []
        for location in item.get("sources", []):
            path, line = location.get("path"), location.get("line")
            if safe_location(path) and type(line) is int and line > 0:
                entries.append({"path": path, "line": line})
        name = item.get("name")
        actions.append({"name": name if safe_name(name) else None, "status": status, "source": entries})
    units = []
    for item in host.get("systemd_units", []):
        statuses = {key: item[key] for key in ("enablement_status", "running_status")
                    if item.get(key) in {"on_boot", "skipped_install"}}
        if statuses:
            name = item.get("name")
            account = item.get("account")
            statuses.update(name=name if safe_name(name) else None, account=account if safe_name(account) else None)
            if item.get("enabled") is not None:
                statuses["enabled"] = item["enabled"]["after"]
            units.append(statuses)
    succeeded = (host.get("exit_code") == 0 and not data.get("errors") and not host.get("errors") and
                 all(item["status"] in {"succeeded", "skipped_install", "already_succeeded"}
                     for item in actions))
    write_json(output, {"schema": 1, "install_id": expected_id, "succeeded": succeeded,
                        "actions": actions, "services": units})
    color = sys.stdout.isatty() and not os.environ.get("NO_COLOR") and os.environ.get("TERM") != "dumb"

    def paint(code, text):
        return f"\033[{code}m{text}\033[0m" if color and code else text

    action_tones = {
        "succeeded": ("32", "[完成]", "成功"),
        "already_succeeded": ("32", "[完成]", "此前已完成"),
        "skipped_install": ("2", "[跳过]", "安装阶段跳过"),
        "pending": ("33", "[待办]", "未执行"),
        "failed": ("1;31", "[失败]", "失败"),
        "unknown": ("1;31", "[未知]", "状态未知"),
    }
    service_labels = {
        "on_boot": "重启后生效",
        "skipped_install": "安装阶段跳过",
    }
    for item in actions:
        tone, badge, status_label = action_tones.get(item["status"], ("", "[*]", item["status"]))
        for site in item["source"] or [{"path": "（来源不可用）", "line": 0}]:
            text = f"动作 {item['name'] or '（名称不可用）'}：{status_label}（{site['path']}:{site['line']}）"
            print(f"  {paint(tone, f'{badge} {text}')}")
    for item in units:
        raw_statuses = [item.get("enablement_status", ""), item.get("running_status", "")]
        labels = [service_labels.get(s, s) for s in raw_statuses if s]
        tone = "32" if "on_boot" in raw_statuses else "2"
        text = f"服务 {item['name'] or '（名称不可用）'}：{'，'.join(labels)}".rstrip("：")
        print(f"  {paint(tone, f'[*] {text}')}")
    require(succeeded, "部分安装资源或动作未能完成")


def main(command, *args):
    if command == "path":
        secure_path(*args)
    elif command == "control":
        control(Path(args[0]))
    elif command == "write":
        atomic(Path(args[0]), sys.stdin.buffer.read())
    elif command == "id":
        print(secrets.token_hex(16))
    elif command == "accounts":
        accounts(Path(args[0]))
    elif command == "login":
        login_choice(Path(args[0]))
    elif command == "login-plan":
        login_plan(Path(args[0]))
    elif command == "validate-password":
        validate_initial_password(Path(args[0]), args[1])
    elif command == "password":
        initial_password(Path(args[0]), args[1])
    elif command == "login-verify":
        login_verify(Path(args[0]), args[1])
    elif command == "home-owners":
        home_requirements(Path(args[0]))
    elif command == "home-check":
        directory, mounted, logical, recorded = args
        home_check(Path(directory), Path(mounted), Path(logical), Path(recorded) if recorded else None)
    elif command == "local-accounts":
        local_accounts(*(Path(arg) for arg in args))
    elif command == "packages":
        package_readback(*(Path(arg) for arg in args))
    elif command == "cleanup-rust":
        cleanup_target_resources(Path(args[0]), Path(args[1]), args[2])
    elif command == "archive-space":
        archive_space(*(Path(arg) for arg in args))
    elif command == "fstab":
        fstab(Path(args[0]), Path(args[1]), args[2])
    elif command == "disk-binding":
        disk_binding(Path(args[0]), args[1], args[2], sys.stdin.read(DISK_BINDING_LIMIT + 1))
    elif command == "no-autoconnect":
        print(json.dumps(no_autoconnect(Path(args[0]))))
    elif command == "summarize":
        summarize(Path(args[0]), Path(args[1]), args[2])
    else:
        raise ValueError("未知的安装器操作")


if __name__ == "__main__":
    try:
        main(*sys.argv[1:])
    except (ValueError, OSError, EOFError, KeyError, TypeError, subprocess.CalledProcessError,
            getpass.GetPassWarning) as error:
        diagnostic = str(error) if type(error) is ValueError else "无法验证或写入安装数据"
        line = f"dotm 安装: {diagnostic}"
        if sys.stderr.isatty() and not os.environ.get("NO_COLOR") and os.environ.get("TERM") != "dumb":
            line = f"\033[1;31m{line}\033[0m"
        print(line, file=sys.stderr)
        sys.exit(1)
