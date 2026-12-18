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
            "unsafe target installation state root or database path")
    directory = root
    for name in database.parent.relative_to(root).parts:
        directory /= name
        try:
            info = directory.lstat()
        except FileNotFoundError:
            return None
        group_allowed = name == "dotm" and stat.S_IMODE(info.st_mode) == 0o2775
        require(stat.S_ISDIR(info.st_mode) and info.st_uid == 0 and
                (not info.st_mode & 0o022 or group_allowed), "unsafe target installation state directory")
    if not os.path.lexists(database):
        return None
    info = database.lstat()
    require(stat.S_ISREG(info.st_mode) and info.st_uid == 0 and info.st_nlink == 1
            and not info.st_mode & 0o002 and
            (not info.st_mode & 0o020 or info.st_gid == directory.stat().st_gid),
            "unsafe target installation state database")
    require(not any(os.path.lexists(str(database) + suffix) for suffix in ("-journal", "-wal", "-shm")),
            "target installation state has unfinished SQLite recovery")
    return database


def read_target(root, host, install_id, bundle, physical):
    database = safe_database(root, physical or root / "var/lib/dotm/state.db")
    if database is None:
        return {"runs": {}, "actions": {}, "success": None}
    with closing(sqlite3.connect(database.as_uri() + "?mode=ro", uri=True)) as db:
        db.execute("PRAGMA trusted_schema = OFF")
        require(db.execute("PRAGMA quick_check").fetchall() == [("ok",)],
                "target installation state database is damaged")
        bindings = db.execute("SELECT host FROM host_binding WHERE singleton = 1").fetchall()
        sessions = db.execute("SELECT install_id, bundle_sha256 FROM install_sessions").fetchall()
        rows = db.execute("""
            SELECT r.id, r.status, r.host, r.bundle_sha256, i.install_id
            FROM install_attempts i JOIN apply_runs r ON r.id = i.run_id
        """).fetchall()
        require((not rows and not bindings and not sessions) or
                (bindings == [(host,)] and sessions == [(install_id, bundle)] and rows),
                "target installation state belongs to another host or installation")
        runs = {}
        for identifier, status, bound_host, digest, session in rows:
            require((bound_host, digest, session) == (host, bundle, install_id),
                    "target installation state has a mismatched run")
            runs[str(identifier)] = status
        actions = {}
        for session, account, name, run in db.execute("""
            SELECT install_id, account, name, run_id FROM install_actions WHERE status = 'succeeded'
        """):
            require(session == install_id and str(run) in runs,
                    "target installation state has a mismatched successful action")
            actions[action_id(account, name)] = run
        last = db.execute("SELECT run_id, bundle_sha256 FROM last_success WHERE singleton = 1").fetchone()
        require(last is None or (last[1] == bundle and runs.get(str(last[0])) == "succeeded"),
                "target installation state has a mismatched successful apply")
        return {"runs": runs, "actions": actions, "success": last[0] if last else None}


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
    data = private_json(path, "unsafe installation recovery proof for the target state")
    if data is None:
        return {**identity, "pending": False, "runs": {}, "actions": {}, "success": None}
    require(all(data.get(key) == value for key, value in identity.items()),
            "target installation state recovery proof belongs to another installation")
    return data


def check_configuration(state_dir, install_id, progress):
    # C1's sanitized report is published after capture. It independently shows
    # that configuration reached a successful action even if the progress
    # record and the target database were subsequently lost.
    report = private_json(state_dir / "configuration.json", "unsafe installation configuration report")
    if report is None:
        return
    require(report.get("schema") == 1 and report.get("install_id") == install_id
            and type(report.get("succeeded")) is bool and type(report.get("actions")) is list
            and all(type(action) is dict for action in report["actions"]),
            "target installation state has a mismatched configuration report")
    succeeded = sum(action.get("status") in SUCCESSFUL_ACTION for action in report["actions"])
    require(len(progress["actions"]) >= succeeded,
            "target installation state is missing recovery evidence for reported successful actions")
    require(not report["succeeded"] or progress["success"] is not None,
            "target installation state is missing recovery evidence for reported successful configuration")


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
            and report["install_id"] == install_id, "target installation state has a mismatched configuration result")
    hosts = report["hosts"]
    if not hosts:
        return
    require(len(hosts) == 1 and hosts[0]["host"] == host, "target installation state has a mismatched result host")
    for action in hosts[0].get("actions", []):
        if action.get("status") in SUCCESSFUL_ACTION:
            key = action_id(action.get("account") or "", action["name"])
            require(key in state["actions"], "target installation state is missing a reported successful action")
    if hosts[0]["exit_code"] == 0:
        require(state["success"] is not None, "target installation state is missing a successful apply")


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
            "target installation state is missing recorded runs or successful actions")
    if prior["success"] is not None:
        require(current["runs"].get(str(prior["success"])) == "succeeded",
                "target installation state has lost a successful apply")
    if phase in {"verify", "preverify"}:
        require(not prior["pending"] and prior["success"] is not None and
                current["success"] == prior["success"] and current["actions"] == prior["actions"],
                "target installation state differs from the verified configuration")
        return
    if phase in {"begin", "precheck"}:
        require(not prior["pending"] or current["runs"].keys() - prior["runs"].keys(),
                "target installation state is missing the interrupted configuration attempt")
        if phase == "precheck":
            return
        pending = True
    elif phase == "capture":
        check_report(raw, current, host, install_id)
        # A lost response without SQLite evidence cannot establish whether a
        # previously started application already ran an action.
        require(not prior["pending"] or current["runs"] or report_data(raw) is not None,
                "target installation state cannot verify the interrupted configuration")
        pending = False
    else:
        raise ValueError("unknown target installation state check")
    save_progress(path, {**identity, **current, "pending": pending})


if __name__ == "__main__":
    try:
        phase, root, state, host, installation, bundle, *raw = sys.argv[1:]
        if phase in {"precheck", "preverify"}:
            check_progress(phase, Path(root), Path(state), host, installation, bundle, physical=Path(raw[0]))
        else:
            check_progress(phase, Path(root), Path(state), host, installation, bundle,
                           Path(raw[0]) if raw else None)
    except (OSError, ValueError, KeyError, TypeError, IndexError, sqlite3.Error) as error:
        detail = str(error) if type(error) is ValueError else "cannot read or record target installation state"
        line = f"dotm install: {detail}"
        if sys.stderr.isatty() and not os.environ.get("NO_COLOR") and os.environ.get("TERM") != "dumb":
            line = f"\033[1;31m{line}\033[0m"
        print(line, file=sys.stderr)
        sys.exit(1)
