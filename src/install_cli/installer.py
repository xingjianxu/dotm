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


def atomic(path, data, mode=0o600):
    with tempfile.NamedTemporaryFile(dir=path.parent, prefix=".dotm-", delete=False) as output:
        pending = Path(output.name)
        try:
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
            "use an absolute canonical installer directory without spaces or special characters")
    parents = list(reversed(path.parents))
    for parent in parents + ([] if kind == "new" else [path]):
        info = parent.lstat()
        require(stat.S_ISDIR(info.st_mode) and info.st_uid == 0
                and (info.st_mode & 0o022 == 0 or info.st_mode & stat.S_ISVTX),
                f"unsafe installer directory: {parent}")
    if kind == "new":
        require(not os.path.lexists(path), f"installer state already exists: {path}")
    elif kind == "private":
        require(stat.S_IMODE(path.stat().st_mode) == 0o700,
                f"installer directory must have mode 0700: {path}")
    elif kind == "empty":
        require(not any(path.iterdir()), f"installation root directory is occupied: {path}")


def control(path):
    info = path.lstat()
    require(stat.S_ISREG(info.st_mode) and info.st_uid == 0 and info.st_nlink == 1
            and stat.S_IMODE(info.st_mode) == 0o600 and info.st_size <= 128 * MIB,
            f"invalid installation state file: {path.name}")


def contents_at(archive, name):
    return subprocess.run(["bsdtar", "-xOf", archive, name], check=True,
                          stdout=subprocess.PIPE, stderr=subprocess.DEVNULL).stdout


def select(candidates, field, account):
    if not candidates:
        return None
    rank = max(rank for rank, _ in candidates)
    selected = [value for candidate, value in candidates if candidate == rank]
    require(all(value == selected[0] for value in selected),
            f"conflicting {field} declarations for {account}")
    return selected[0]


def attribute(value):
    if isinstance(value, dict) and "$dotm" in value:
        return RANK[value["$dotm"]], value["value"]
    return RANK["normal"], value


def accounts(directory):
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
        require(USER.fullmatch(name), "invalid local account name")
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
                    "invalid password secret blob digest")
            account["password"].append((RANK[content["priority"]], (secret["item"]["name"], digest)))
    result = {}
    uids = {}
    for name in sorted(declared):
        account = {key: select(values, key, name) for key, values in fields[name].items()}
        shell = account.pop("shell", None)
        if shell:
            account["shell"] = shell["path"]
        require(not (account.get("nologin") and shell),
                f"conflicting login shell declarations for {name}")
        if (uid := account.get("uid")) is not None:
            require(uid not in uids, f"UID {uid} is declared for both {uids.get(uid)} and {name}")
            uids[uid] = name
        password = account.pop("password", None)
        if account.get("locked") is False:
            require(password is not None, f"explicitly unlocked account {name} requires a password_hash for installation")
        if password:
            _, digest = password
            data = (directory / "secrets" / digest).read_bytes().rstrip(b"\r\n")
            require(LOGIN_HASH.fullmatch(data), f"invalid local login password hash for {name}")
            account["credential"] = True
        result[name] = account
    write_json(directory / "accounts.json", result)


def login_choice(directory):
    candidates = json.loads((directory / "accounts.json").read_bytes())
    eligible = {name: account for name, account in candidates.items()
                if not (account.get("locked") or account.get("nologin") or account.get("system"))
                and Path(account.get("shell") or "/bin/bash").name not in ("false", "nologin")}
    require(eligible, "no local console login account is eligible; review account declarations")
    order = sorted(eligible, key=lambda name: (name != "root", name))
    for name in order:
        if eligible[name].get("credential"):
            print(name, "configured")
            return
    for name in order:
        if eligible[name].get("locked") is not False:
            print(name, "initial")
            return
    raise ValueError("no local account can accept an initial password; declare a password_hash")


def initial_password(directory, name):
    require(USER.fullmatch(name), "invalid console login account")
    with open("/dev/tty", "w") as terminal, warnings.catch_warnings():
        warnings.simplefilter("error", getpass.GetPassWarning)
        require(terminal.isatty(), "a controlling terminal is required to set an initial password")
        first = getpass.getpass(f"Initial password for {name}: ", stream=terminal)
        again = getpass.getpass("Repeat initial password: ", stream=terminal)
    require(first and first == again and "\0" not in first, "initial passwords differ or are empty")
    digest = subprocess.run(["openssl", "passwd", "-6", "-stdin"],
                            input=first.encode() + b"\n", stdout=subprocess.PIPE,
                            stderr=subprocess.DEVNULL, check=True).stdout.strip()
    require(LOGIN_HASH.fullmatch(digest), "could not set an initial password")
    atomic(directory / "initial-password", name.encode() + b":" + digest + b"\n")


def login_verify(root, name):
    require(USER.fullmatch(name), "invalid console login account")
    for suffix, length in (("passwd", 7), ("shadow", 9)):
        path = root / "etc" / suffix
        require(path.is_file() and not path.is_symlink(), "target local account database is unavailable")
        rows = [row.split(b":") for row in path.read_bytes().splitlines()
                if row.split(b":", 1)[0] == name.encode()]
        require(len(rows) == 1 and len(rows[0]) == length,
                f"cannot verify local console login account {name}")
        row = rows[0]
        if suffix == "passwd":
            shell = Path(os.fsdecode(row[6]))
            require(shell.is_absolute() and shell.name not in ("nologin", "false") and
                    subprocess.run(["chroot", root, "/usr/bin/test", "-x", str(shell)],
                                   check=False, stdout=subprocess.DEVNULL,
                                   stderr=subprocess.DEVNULL).returncode == 0,
                    f"local console login shell for {name} is unavailable")
        else:
            require(LOGIN_HASH.fullmatch(row[1]), f"local console login account {name} has no usable password")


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
    require(path.resolve() == path, f"HOME identity conflict at {logical}")
    info = path.lstat()
    require(stat.S_ISDIR(info.st_mode), f"HOME identity conflict at {logical}")
    return [info.st_uid, info.st_gid, info.st_ino]


def local_accounts(source, destination):
    require(source.is_file() and source.resolve() == source and source.stat().st_uid == 0,
            "unsafe target local account database during recovery")
    result = {}
    for line in source.read_text().splitlines():
        row = line.split(":")
        if len(row) == 7 and USER.fullmatch(row[0]):
            require(row[0] not in result, "duplicate target local account")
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
        require(len(owners) < 2, f"accounts share the same HOME path {target}")
        owner = owners[0] if owners else None
        if prior is not None:
            if name in prior and prior[name] is not None:
                require(present == prior[name], f"preserved HOME identity changed at {target}")
            elif present is not None:
                entry = installed.get(owner)
                require(entry and entry["home"] == name
                        and [entry["uid"], entry["gid"]] == present[:2],
                        f"new HOME at {target} does not match an account of this installation")
            continue
        if present is not None:
            if owner:
                fields = accounts[owner]
                uid = 0 if owner == "root" else fields.get("uid")
                gid = 0 if owner == "root" else fields.get("primary_group")
                require(type(uid) is int and type(gid) is int,
                        f"preserved HOME {target} requires a declared UID and numeric primary_group")
                require(present[:2] == [uid, gid], f"HOME identity conflict at {target}")
            for account, fields in accounts.items():
                if account == owner or account == "root":
                    continue
                uid = fields.get("uid")
                require(uid != present[0], f"HOME identity conflict at {target}: UID requested by {account}")
                require(uid is not None or present[0] == 0,
                        f"cannot safely auto-assign UID for {account} with existing HOME {target}")
        print(json.dumps({"key": name, "value": present}))


def package_readback(resources, root):
    index = json.loads((resources / "manifest.json").read_bytes())
    text = subprocess.run(["pacman", "--root", root, "-Q"], check=True, capture_output=True,
                          text=True).stdout
    installed = dict(line.split(" ", 1) for line in text.splitlines())
    for package in index["packages"]:
        require(installed.get(package["name"]) == package["version"],
                f"recorded package is missing or changed: {package['name']}")
    dotm = root / "usr/bin/dotm"
    require(dotm.is_file() and dotm.resolve() == dotm and os.access(dotm, os.X_OK),
            "verified target dotm executable is unavailable")


def cleanup_target_resources(resources, root, digest):
    import shutil
    index = json.loads((resources / "manifest.json").read_bytes())
    if not index["rust"]:
        return
    target = root / "var/lib/dotm-install-resources"
    if not os.path.lexists(target):
        return
    require(target.resolve() == target and target.is_dir(), "unsafe staged Rust resources")
    points = subprocess.run(["findmnt", "-rn", "-o", "TARGET"], check=True, capture_output=True,
                            text=True).stdout.splitlines()
    require(all(not Path(point).is_relative_to(target) for point in points),
            "staged Rust resource directory has a mount")
    marker = target / "manifest.json"
    if not any(target.iterdir()):
        return
    require(marker.is_file() and not marker.is_symlink() and marker.stat().st_uid == 0
            and marker.stat().st_nlink == 1 and marker.read_text().strip() == digest,
            "staged Rust resources belong to another installation")
    names = {item["file"] for item in index["rust"]}
    files = {item["file"]: item["sha256"] for item in index["files"] if item["file"] in names}
    dirs = {str(parent) for name in files for parent in Path(name).parents}
    for item in target.rglob("*"):
        require(not item.is_symlink(), "staged Rust resources contain a link")
        relative = str(item.relative_to(target))
        if item == marker:
            continue
        if item.is_dir():
            require(relative in dirs, "staged Rust resources contain an unknown directory")
        else:
            require(relative in files and item.is_file() and item.stat().st_nlink == 1,
                    "staged Rust resources contain an unknown file")
            with item.open("rb") as handle:
                require(hashlib.file_digest(handle, "sha256").hexdigest() == files[relative],
                        "staged Rust resource digest changed")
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
            f"offline resources require {needed // MIB} MiB in the work directory; select --work-dir")


def fstab(root, expected_file, mode):
    expected = expected_file.read_text().splitlines()
    path = root / "etc/fstab"
    require(path.parent.is_dir() and path.parent.resolve() == path.parent,
            "target /etc is unavailable or passes through a symbolic link")
    existing = []
    if os.path.lexists(path):
        require(path.is_file() and not path.is_symlink() and path.stat().st_nlink == 1,
                "target /etc/fstab must be a regular file")
        existing = path.read_text().splitlines()
    pending = {tuple(line.split()) for line in expected}
    targets = {row[1] for row in pending if row[2] != "swap"}
    sources = {row[0] for row in pending if row[2] == "swap"}
    for line in existing:
        row = tuple(line.split("#", 1)[0].split())
        if not row:
            continue
        require(len(row) >= 3, "invalid target /etc/fstab entry")
        if row[1] not in targets and row[0] not in sources:
            continue
        require(row in pending, f"target /etc/fstab conflicts at {row[1]}")
        pending.remove(row)
    if mode == "write":
        data = "\n".join(existing + [line for line in expected if tuple(line.split()) in pending])
        atomic(path, (data + "\n").encode(), 0o644)
    else:
        require(not pending, "target /etc/fstab does not contain all verified mounts")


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
            "invalid target configuration result")
    host = data["hosts"][0]
    actions = []
    for item in host.get("actions", []):
        status = item["status"]
        if status is None:
            continue
        require(status in ACTION_STATUSES, "unknown target installation action status")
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
        "succeeded": ("32", "[ok]"),
        "already_succeeded": ("32", "[ok]"),
        "skipped_install": ("2", "[--]"),
        "pending": ("33", "[..]"),
        "failed": ("1;31", "[!!]"),
        "unknown": ("1;31", "[??]"),
    }
    for item in actions:
        tone, badge = action_tones.get(item["status"], ("", "[*]"))
        for site in item["source"] or [{"path": "(source unavailable)", "line": 0}]:
            text = f"action {item['name'] or '(name unavailable)'} {item['status']} at {site['path']}:{site['line']}"
            print(f"  {paint(tone, f'{badge} {text}')}")
    for item in units:
        statuses = f"{item.get('enablement_status', '')} {item.get('running_status', '')}".rstrip()
        tone = "32" if "on_boot" in statuses else "2"
        text = f"service {item['name'] or '(name unavailable)'} {statuses}".rstrip()
        print(f"  {paint(tone, f'[*] {text}')}")
    require(succeeded, "one or more installation resources or actions did not complete")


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
    elif command == "mbr":
        preflight = json.loads(Path(args[0]).read_bytes())
        with open(args[1], "rb") as disk:
            digest = hashlib.sha256(disk.read(440)).hexdigest()
        require(digest == preflight["mbr_before_sha256"], "BIOS boot code changed before recovery")
    elif command == "packages":
        package_readback(*(Path(arg) for arg in args))
    elif command == "cleanup-rust":
        cleanup_target_resources(Path(args[0]), Path(args[1]), args[2])
    elif command == "archive-space":
        archive_space(*(Path(arg) for arg in args))
    elif command == "fstab":
        fstab(Path(args[0]), Path(args[1]), args[2])
    elif command == "no-autoconnect":
        print(json.dumps(no_autoconnect(Path(args[0]))))
    elif command == "summarize":
        summarize(Path(args[0]), Path(args[1]), args[2])
    else:
        raise ValueError("unknown installer operation")


if __name__ == "__main__":
    try:
        main(*sys.argv[1:])
    except (ValueError, OSError, EOFError, KeyError, TypeError, subprocess.CalledProcessError,
            getpass.GetPassWarning) as error:
        diagnostic = str(error) if type(error) is ValueError else "cannot verify or write installer data"
        line = f"dotm install: {diagnostic}"
        if sys.stderr.isatty() and not os.environ.get("NO_COLOR") and os.environ.get("TERM") != "dumb":
            line = f"\033[1;31m{line}\033[0m"
        print(line, file=sys.stderr)
        sys.exit(1)
