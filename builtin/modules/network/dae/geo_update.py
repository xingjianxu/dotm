# Managed by dotm (builtin/network/dae)
"""Maintain the local Loyalsoldier GeoIP and GeoSite pair."""
from contextlib import ExitStack, contextmanager
import fcntl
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
from tempfile import TemporaryFile
import time
from urllib.parse import urlsplit
from urllib.request import HTTPRedirectHandler, Request, build_opener

DATA_DIR = Path("/var/lib/loyalsoldier-v2ray-rules-dat")
SEED_DIR = Path("/usr/share/dotm/geo/loyalsoldier-v2ray-rules-dat")
CONFIG_PATH = Path("/etc/dae/config.dae")
DROP_IN = Path("/etc/systemd/system/dae.service.d/50-dotm-config.conf")
APPLY_LOCK = Path("/run/dotm/apply.lock")
DAE = "/usr/bin/dae"
SYSTEMCTL = "/usr/bin/systemctl"
NAMES = ("geoip.dat", "geosite.dat")
REPO = "Loyalsoldier/v2ray-rules-dat"
API_URL = f"https://api.github.com/repos/{REPO}/releases/latest"
DOWNLOAD_URL = f"https://github.com/{REPO}/releases/download"
GITHUB_HOSTS = {"api.github.com", "github.com", "objects.githubusercontent.com",
                "release-assets.githubusercontent.com"}
CHUNK = 1024 * 1024
MAX_ASSET_SIZE = 128 * CHUNK
DOWNLOAD_TIMEOUT_SECONDS = 240
STAGE_NAME = ".dotm-update"


class UpdateError(Exception):
    """An error safe to report without printing untrusted content."""


class GithubRedirects(HTTPRedirectHandler):
    def redirect_request(self, req, fp, code, msg, headers, newurl):
        target = urlsplit(newurl)
        if (target.scheme != "https" or target.hostname not in GITHUB_HOSTS
                or target.port not in (None, 443) or target.username is not None):
            raise UpdateError("GitHub returned an unexpected redirect")
        return super().redirect_request(req, fp, code, msg, headers, newurl)


def open_url(url):
    request = Request(url, headers={"User-Agent": "dotm-dae-geo-update"})
    return build_opener(GithubRedirects()).open(request, timeout=20)


def release_assets():
    with open_url(API_URL) as response:
        document = response.read(CHUNK + 1)
    if len(document) > CHUNK:
        raise UpdateError("GitHub release metadata is too large")
    release = json.loads(document)
    tag = release["tag_name"]
    if not re.fullmatch(r"[A-Za-z0-9][A-Za-z0-9._-]{0,127}", tag):
        raise UpdateError("GitHub release has an unsupported tag")

    assets = {}
    for asset in release["assets"]:
        name = asset.get("name")
        if name not in NAMES:
            continue
        digest = asset.get("digest")
        size = asset.get("size")
        if (name in assets or type(size) is not int or not 0 < size <= MAX_ASSET_SIZE
                or not isinstance(digest, str) or not re.fullmatch(r"sha256:[0-9a-f]{64}", digest)):
            raise UpdateError("GitHub release asset metadata is invalid")
        assets[name] = (size, digest.removeprefix("sha256:"))
    if assets.keys() != set(NAMES):
        raise UpdateError("GitHub release lacks a complete Geo data pair")
    return tag, assets


def download(tag, name, expected_size, expected_digest, file):
    digest = hashlib.sha256()
    size = 0
    deadline = time.monotonic() + DOWNLOAD_TIMEOUT_SECONDS
    with open_url(f"{DOWNLOAD_URL}/{tag}/{name}") as response:
        while chunk := response.read(CHUNK):
            if time.monotonic() > deadline:
                raise UpdateError(f"{name} download exceeded the time limit")
            size += len(chunk)
            if size > expected_size:
                raise UpdateError(f"{name} exceeds the size reported by GitHub")
            digest.update(chunk)
            file.write(chunk)
        if size != expected_size or digest.hexdigest() != expected_digest:
            raise UpdateError(f"{name} failed size or SHA-256 verification")
        file.seek(0)


def sync_asset(file):
    os.fchmod(file.fileno(), 0o644)
    file.flush()
    os.fsync(file.fileno())


def sync_dir(path):
    fd = os.open(path, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW)
    try:
        os.fsync(fd)
    finally:
        os.close(fd)


@contextmanager
def data_lock():
    DATA_DIR.mkdir(mode=0o755, exist_ok=True)
    fd = os.open(DATA_DIR, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW)
    try:
        info = os.fstat(fd)
        if info.st_uid != os.geteuid() or info.st_mode & 0o022:
            raise UpdateError("the Geo data directory has unsafe ownership or permissions")
        fcntl.flock(fd, fcntl.LOCK_EX)
        os.fchmod(fd, 0o755)
        yield
    finally:
        os.close(fd)


@contextmanager
def apply_lock():
    try:
        fd = os.open(APPLY_LOCK, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK)
    except FileNotFoundError:
        yield True
        return
    try:
        info = os.fstat(fd)
        if not stat.S_ISREG(info.st_mode) or info.st_nlink != 1 or info.st_uid != os.geteuid():
            raise UpdateError("the dotm apply lock is invalid")
        try:
            fcntl.flock(fd, fcntl.LOCK_SH | fcntl.LOCK_NB)
        except BlockingIOError:
            yield False
        else:
            yield True
    finally:
        os.close(fd)


def update_enabled():
    try:
        lines = DROP_IN.read_text(encoding="utf-8").splitlines()
    except FileNotFoundError:
        return False
    return f"Environment=DAE_LOCATION_ASSET={DATA_DIR}" in lines


def asset_info(path):
    try:
        info = path.lstat()
    except FileNotFoundError:
        return None
    if not stat.S_ISREG(info.st_mode) or info.st_size == 0:
        raise UpdateError(f"{path.name} must be a nonempty regular file")
    return info


def managed_directory_exists(directory):
    try:
        info = directory.lstat()
    except FileNotFoundError:
        return False
    if not stat.S_ISDIR(info.st_mode) or info.st_uid != os.geteuid() or info.st_mode & 0o022:
        raise UpdateError(f"invalid type, owner, or permissions for Geo directory {directory}")
    return True


def current_pair(directory):
    files = {name: asset_info(directory / name) for name in NAMES}
    if not any(files.values()):
        return {}
    if not all(files.values()):
        raise UpdateError(f"the Geo data pair is incomplete in {directory}")
    for name, info in files.items():
        if info.st_uid != os.geteuid() or stat.S_IMODE(info.st_mode) != 0o644:
            raise UpdateError(f"{name} has unexpected ownership or permissions")
    return files


def asset_matches(path, size, digest, info):
    if info is None or info.st_size != size:
        return False
    with path.open("rb") as file:
        return hashlib.file_digest(file, "sha256").hexdigest() == digest


def run_command(args, timeout, **kwargs):
    return subprocess.run(args, check=True, timeout=timeout, stdin=subprocess.DEVNULL,
                          stderr=subprocess.DEVNULL, **kwargs)


def dae_state():
    result = run_command([SYSTEMCTL, "show", "--property=ActiveState", "--value", "dae.service"],
                         10, stdout=subprocess.PIPE)
    return result.stdout.strip()


def reload_dae():
    run_command([SYSTEMCTL, "reload", "--job-mode=fail", "dae.service"],
                75, stdout=subprocess.DEVNULL)


def validate_pair(candidate):
    env = {**os.environ, "DAE_LOCATION_ASSET": str(candidate)}
    try:
        run_command([DAE, "validate", "-c", str(CONFIG_PATH)], 30,
                    stdout=subprocess.DEVNULL, env=env)
    except subprocess.SubprocessError:
        raise UpdateError("dae rejected the candidate Geo data or did not finish validation") from None


def finish_transaction(stage):
    (stage / "backup").rename(stage / "spent")
    sync_dir(stage)


def restore_pair(stage):
    """Restore both original paths while keeping the backup intact until durable."""
    backup = stage / "backup"
    if not managed_directory_exists(stage) or not managed_directory_exists(backup):
        raise UpdateError("the Geo data backup directory is missing")
    files = current_pair(backup)
    if {entry.name for entry in backup.iterdir()} != files.keys():
        raise UpdateError("the Geo data backup contains unexpected entries")

    for name in NAMES:
        live = DATA_DIR / name
        if name in files:
            saved = stage / "restore"
            saved.unlink(missing_ok=True)
            os.link(backup / name, saved)
            saved.replace(live)
            # rename(old, new) can be a no-op when both link to the same inode.
            saved.unlink(missing_ok=True)
        else:
            live.unlink(missing_ok=True)
    sync_dir(DATA_DIR)
    finish_transaction(stage)


def recover(stage):
    if not managed_directory_exists(stage):
        return False
    restored = managed_directory_exists(stage / "backup")
    if restored:
        restore_pair(stage)
    shutil.rmtree(stage)
    return restored


def publish_pair(stage, changed, old, reload_live=False):
    prepared = stage / "prepared"
    prepared.mkdir(mode=0o700)
    for name in old:
        os.link(DATA_DIR / name, prepared / name)
    sync_dir(prepared)
    prepared.rename(stage / "backup")
    sync_dir(stage)

    try:
        for name in changed:
            (stage / "candidate" / name).replace(DATA_DIR / name)
        sync_dir(DATA_DIR)
        if reload_live:
            try:
                reload_dae()
            except (OSError, subprocess.SubprocessError, UpdateError):
                restore_pair(stage)
                try:
                    if dae_state() == b"active":
                        reload_dae()
                except (OSError, subprocess.SubprocessError):
                    raise UpdateError("Geo data restored but dae could not reload the restored pair") from None
                raise UpdateError("dae reload failed, so the original Geo data was restored") from None
        finish_transaction(stage)
    except Exception:
        if os.path.lexists(stage / "backup"):
            restore_pair(stage)
        raise


@contextmanager
def staging_dir(stage):
    stage.mkdir(mode=0o700)
    sync_dir(DATA_DIR)
    candidate = stage / "candidate"
    candidate.mkdir(mode=0o700)
    try:
        yield candidate
    finally:
        # Retain recovery files only when the rollback itself could not finish.
        if not os.path.lexists(stage / "backup"):
            shutil.rmtree(stage)


def seed_pair():
    stage = DATA_DIR / STAGE_NAME
    with data_lock():
        recover(stage)
        if current_pair(DATA_DIR):
            return
        with staging_dir(stage) as candidate:
            for name in NAMES:
                source = SEED_DIR / name
                if asset_info(source) is None:
                    raise UpdateError(f"the packaged seed lacks {name}")
                with source.open("rb") as original, (candidate / name).open("xb") as file:
                    shutil.copyfileobj(original, file)
                    sync_asset(file)
            validate_pair(candidate)
            publish_pair(stage, NAMES, {})


def file_identity(info):
    if info is None:
        return None
    return (info.st_dev, info.st_ino, info.st_size, info.st_mtime_ns, info.st_ctime_ns)


def update_pair():
    if not update_enabled():
        print("dae does not use the Loyalsoldier Geo data")
        return
    stage = DATA_DIR / STAGE_NAME
    with data_lock(), apply_lock() as locked:
        if not locked or not update_enabled():
            return
        restored = recover(stage)
        old = current_pair(DATA_DIR)
        if restored and old:
            try:
                if dae_state() == b"active":
                    reload_dae()
            except (OSError, subprocess.SubprocessError):
                raise UpdateError("Geo data restored after interruption, but dae could not reload") from None

    tag, assets = release_assets()
    with data_lock():
        if not same_pair(old):
            return
        changed = [name for name in NAMES
                   if not asset_matches(DATA_DIR / name, *assets[name], old.get(name))]
    if not changed:
        print("Loyalsoldier Geo data are already current")
        return

    # Network operations hold neither lock. Anonymous files on the state
    # filesystem disappear on process exit, even if a download is interrupted.
    with ExitStack() as downloads:
        fetched = {}
        for name in changed:
            file = downloads.enter_context(TemporaryFile(dir=DATA_DIR))
            download(tag, name, *assets[name], file)
            fetched[name] = file

        with data_lock(), apply_lock() as locked:
            if not locked or not update_enabled() or not same_pair(old):
                return
            with staging_dir(stage) as candidate:
                for name in NAMES:
                    path = candidate / name
                    if name in fetched:
                        with path.open("xb") as file:
                            shutil.copyfileobj(fetched[name], file)
                            sync_asset(file)
                    else:
                        os.link(DATA_DIR / name, path)
                validate_pair(candidate)
                state = dae_state()
                if state not in (b"active", b"inactive", b"failed"):
                    print("dae is changing state, so the Geo update was deferred")
                    return
                publish_pair(stage, changed, old, reload_live=state == b"active")
    print(f"Updated Loyalsoldier Geo data to {tag}")


def same_pair(old):
    live = current_pair(DATA_DIR)
    return all(file_identity(old.get(name)) == file_identity(live.get(name)) for name in NAMES)


def main(argv):
    if argv not in ([], ["--seed"]):
        print("Usage: dae-geo-update.py [--seed]", file=sys.stderr)
        return 2
    try:
        if argv:
            seed_pair()
        else:
            update_pair()
    except UpdateError as error:
        print(f"Loyalsoldier Geo data: {error}", file=sys.stderr)
        return 255 if argv else 1
    except Exception as error:
        # Child programs may include credentials in diagnostics. Do not print
        # their output, network response bodies, or arbitrary exception text.
        print(f"Loyalsoldier Geo data failed ({type(error).__name__})", file=sys.stderr)
        return 255 if argv else 1
    return 0


def interrupted(signum, frame):
    raise UpdateError("interrupted")


if __name__ == "__main__":
    signal.signal(signal.SIGTERM, interrupted)
    signal.signal(signal.SIGINT, interrupted)
    sys.exit(main(sys.argv[1:]))
