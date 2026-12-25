"""Read target installation accounting and preserve recovery evidence off-target."""

import hashlib
import json
import os
from pathlib import Path
import sqlite3
import stat
import sys
import tempfile
from contextlib import closing


SUCCESSFUL_ACTION = {"succeeded", "already_succeeded"}


def require(condition, detail):
    if not condition:
        raise ValueError(detail)


def report_data(file):
    if file is None or not file.stat().st_size:
        return None
    return json.loads(file.read_bytes())


def action_id(account, name):
    return hashlib.sha256(json.dumps([account, name]).encode()).hexdigest()


def safe_database(root, database):
    require(root.is_absolute() and root != Path("/") and root.resolve() == root
            and root.stat().st_uid == 0 and database.is_relative_to(root)
            and database.name == "state.db" and ".." not in database.parts,
            "目标安装状态根目录或数据库路径不安全")
    directory = root
    for name in database.parent.relative_to(root).parts:
        directory /= name
        try:
            info = directory.lstat()
        except FileNotFoundError:
            return None
        group_allowed = (directory == database.parent and name == "state"
                         and stat.S_IMODE(info.st_mode) == 0o2775)
        require(stat.S_ISDIR(info.st_mode) and info.st_uid == 0 and
                (not info.st_mode & 0o022 or group_allowed), "目标安装状态目录不安全")
    if not os.path.lexists(database):
        return None
    info = database.lstat()
    require(stat.S_ISREG(info.st_mode) and info.st_uid == 0 and info.st_nlink == 1
            and not info.st_mode & 0o002 and
            (not info.st_mode & 0o020 or info.st_gid == directory.stat().st_gid),
            "目标安装状态数据库权限不安全")
    require(not any(os.path.lexists(str(database) + suffix) for suffix in ("-journal", "-wal", "-shm")),
            "目标安装状态存在未完成的 SQLite 恢复日志")
    return database


def read_target(root, host, install_id, bundle, physical):
    database = safe_database(root, physical or root / "var/lib/dotm/state/state.db")
    if database is None:
        return {"runs": {}, "actions": {}, "success": None}
    with closing(sqlite3.connect(database.as_uri() + "?mode=ro", uri=True)) as db:
        db.execute("PRAGMA trusted_schema = OFF")
        require(db.execute("PRAGMA quick_check").fetchall() == [("ok",)],
                "目标安装状态数据库已损坏")
        bindings = db.execute("SELECT host FROM host_binding WHERE singleton = 1").fetchall()
        sessions = db.execute("SELECT install_id, bundle_sha256 FROM install_sessions").fetchall()
        rows = db.execute("""
            SELECT r.id, r.status, r.host, r.bundle_sha256, i.install_id
            FROM install_attempts i JOIN apply_runs r ON r.id = i.run_id
        """).fetchall()
        require((not rows and not bindings and not sessions) or
                (bindings == [(host,)] and sessions == [(install_id, bundle)] and rows),
                "目标安装状态属于其他主机或另一次安装")
        runs = {}
        for identifier, status, bound_host, digest, session in rows:
            require((bound_host, digest, session) == (host, bundle, install_id),
                    "目标安装状态中的运行记录不匹配")
            runs[str(identifier)] = status
        actions = {}
        for session, account, name, run in db.execute("""
            SELECT install_id, account, name, run_id FROM install_actions WHERE status = 'succeeded'
        """):
            require(session == install_id and str(run) in runs,
                    "目标安装状态中的成功动作记录不匹配")
            actions[action_id(account, name)] = run
        last = db.execute("SELECT run_id, bundle_sha256 FROM last_success WHERE singleton = 1").fetchone()
        require(last is None or (last[1] == bundle and runs.get(str(last[0])) == "succeeded"),
                "目标安装状态中的成功应用记录不匹配")
        return {"runs": runs, "actions": actions, "success": last[0] if last else None}


def pending_disk_directories(root):
    database = safe_database(root, root / "var/lib/dotm/state/state.db")
    require(database is not None, "目标安装状态数据库不存在")
    with closing(sqlite3.connect(database.as_uri() + "?mode=ro", uri=True)) as db:
        db.execute("PRAGMA trusted_schema = OFF")
        has_queue = db.execute(
            "SELECT EXISTS (SELECT 1 FROM sqlite_schema "
            "WHERE type = 'table' AND name = 'pending_disk_directories')"
        ).fetchone()[0]
        if not has_queue:
            return 0
        return db.execute("SELECT EXISTS (SELECT 1 FROM pending_disk_directories)").fetchone()[0]


def private_json(path, diagnostic):
    if not os.path.lexists(path):
        return None
    info = path.lstat()
    require(stat.S_ISREG(info.st_mode) and info.st_uid == 0 and info.st_nlink == 1
            and stat.S_IMODE(info.st_mode) == 0o600, diagnostic)
    data = json.loads(path.read_bytes())
    require(type(data) is dict, diagnostic)
    return data


def load_progress(path, identity):
    data = private_json(path, "目标状态的安装恢复凭证不安全")
    if data is None:
        return {**identity, "pending": False, "runs": {}, "actions": {}, "success": None}
    require(all(data.get(key) == value for key, value in identity.items()),
            "目标安装状态恢复凭证属于另一次安装")
    return data


def check_configuration(state_dir, install_id, progress):
    # C1's sanitized report is published after capture. It independently shows
    # that configuration reached a successful action even if the progress
    # record and the target database were subsequently lost.
    report = private_json(state_dir / "configuration.json", "安装配置报告不安全")
    if report is None:
        return
    require(report.get("schema") == 1 and report.get("install_id") == install_id
            and type(report.get("succeeded")) is bool and type(report.get("actions")) is list
            and all(type(action) is dict for action in report["actions"]),
            "目标安装状态的配置报告不匹配")
    succeeded = sum(action.get("status") in SUCCESSFUL_ACTION for action in report["actions"])
    require(len(progress["actions"]) >= succeeded,
            "目标安装状态缺少已报告成功动作的恢复凭证")
    require(not report["succeeded"] or progress["success"] is not None,
            "目标安装状态缺少已报告成功配置的恢复凭证")


def save_progress(path, value):
    with tempfile.NamedTemporaryFile(dir=path.parent, prefix=".target-progress-", delete=False) as stream:
        staged = Path(stream.name)
        try:
            stream.write((json.dumps(value, sort_keys=True) + "\n").encode())
            stream.flush()
            os.fsync(stream.fileno())
            os.replace(staged, path)
            fd = os.open(path.parent, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW)
            try:
                os.fsync(fd)
            finally:
                os.close(fd)
        finally:
            staged.unlink(missing_ok=True)


def check_report(raw, state, host, install_id):
    report = report_data(raw)
    if report is None:
        return
    require(report["schema_version"] == 1 and report["command"] == "install-apply"
            and report["install_id"] == install_id, "目标安装状态的配置结果不匹配")
    hosts = report["hosts"]
    if not hosts:
        return
    require(len(hosts) == 1 and hosts[0]["host"] == host, "目标安装状态的结果主机不匹配")
    for action in hosts[0].get("actions", []):
        if action.get("status") in SUCCESSFUL_ACTION:
            key = action_id(action.get("account") or "", action["name"])
            require(key in state["actions"], "目标安装状态缺少已报告成功的动作")
    if hosts[0]["exit_code"] == 0:
        require(state["success"] is not None, "目标安装状态缺少成功的应用记录")


def check_progress(phase, root, state_dir, host, install_id, bundle, raw=None, physical=None):
    path = state_dir / "target-progress.json"
    identity = {"schema": 1, "host": host, "install_id": install_id, "bundle_sha256": bundle}
    prior = load_progress(path, identity)
    if phase != "capture":
        check_configuration(state_dir, install_id, prior)
    current = read_target(root, host, install_id, bundle, physical)
    require(all(run in current["runs"] and
                (status != "succeeded" or current["runs"][run] == "succeeded")
                for run, status in prior["runs"].items()) and
            all(current["actions"].get(key) == run for key, run in prior["actions"].items()),
            "目标安装状态缺少已记录的运行或成功动作")
    if prior["success"] is not None:
        require(current["runs"].get(str(prior["success"])) == "succeeded",
                "目标安装状态丢失了成功的应用记录")
    if phase in {"verify", "preverify"}:
        require(not prior["pending"] and prior["success"] is not None and
                current["success"] == prior["success"] and current["actions"] == prior["actions"],
                "目标安装状态与已验证的配置不一致")
        return
    if phase in {"begin", "precheck"}:
        require(not prior["pending"] or current["runs"].keys() - prior["runs"].keys(),
                "目标安装状态缺少中断的配置尝试记录")
        if phase == "precheck":
            return
        pending = True
    elif phase == "capture":
        check_report(raw, current, host, install_id)
        # A lost response without SQLite evidence cannot establish whether a
        # previously started application already ran an action.
        require(not prior["pending"] or current["runs"] or report_data(raw) is not None,
                "目标安装状态无法核实中断的配置结果")
        pending = False
    else:
        raise ValueError("未知的目标安装状态检查操作")
    save_progress(path, {**identity, **current, "pending": pending})


if __name__ == "__main__":
    try:
        if len(sys.argv) == 3 and sys.argv[1] == "disk-directories":
            print(pending_disk_directories(Path(sys.argv[2])))
            sys.exit(0)
        phase, root, state, host, installation, bundle, *raw = sys.argv[1:]
        if phase in {"precheck", "preverify"}:
            check_progress(phase, Path(root), Path(state), host, installation, bundle, physical=Path(raw[0]))
        else:
            check_progress(phase, Path(root), Path(state), host, installation, bundle,
                           Path(raw[0]) if raw else None)
    except (OSError, ValueError, KeyError, TypeError, IndexError, sqlite3.Error) as error:
        detail = str(error) if type(error) is ValueError else "无法读取或记录目标安装状态"
        line = f"dotm 安装: {detail}"
        if sys.stderr.isatty() and not os.environ.get("NO_COLOR") and os.environ.get("TERM") != "dumb":
            line = f"\033[1;31m{line}\033[0m"
        print(line, file=sys.stderr)
        sys.exit(1)
