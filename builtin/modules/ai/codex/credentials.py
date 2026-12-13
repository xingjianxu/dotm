"""Target-side Codex configuration checks and one-time credential import."""
import json
import os
from pathlib import Path
import re
import shutil
import stat
import subprocess
import sys
import tempfile
import tomllib


class MigrationError(Exception):
    pass


# dotm starts both validators and user actions in the account's actual home.
codex_home = Path.cwd() / ".codex"
auth_file = codex_home / "auth.json"
private_dir = codex_home / "dotm"
marker = private_dir / "chatgpt-auth.initialized"


def regular_file(path):
    try:
        mode = path.lstat().st_mode
    except FileNotFoundError:
        return False
    if not stat.S_ISREG(mode):
        raise MigrationError(f"Expected a regular file at {path.name}.")
    return True


def store_setting(path):
    if not regular_file(path):
        return None
    with path.open("rb") as source:
        return tomllib.load(source).get("cli_auth_credentials_store")


def managed_chatgpt(path):
    with path.open("rb") as source:
        auth = json.load(source)
    # Earlier Codex versions inferred the login mode from the saved tokens.
    if (not isinstance(auth, dict) or auth.get("auth_mode", "chatgpt") != "chatgpt"
            or auth.get("OPENAI_API_KEY") is not None):
        raise MigrationError("Expected a ChatGPT login. Migrate the Codex login first.")
    # Codex's login status can recognize a file without this timestamp, but its
    # token loader needs it to supply a bearer for the first actual request.
    if not isinstance(auth.get("last_refresh"), str) or not auth["last_refresh"].strip():
        raise MigrationError("ChatGPT login is missing its last_refresh timestamp.")
    tokens = auth.get("tokens")
    if not isinstance(tokens, dict) or not all(
        isinstance(tokens.get(key), str) and tokens[key].strip()
        for key in ("id_token", "access_token", "refresh_token")
    ):
        raise MigrationError("Expected a refreshable ChatGPT login.")
    check_with_codex(path, is_auth=True)


def check_storage(using_chatgpt):
    system = Path("/etc/codex")
    required = store_setting(system / "requirements.toml")
    default = store_setting(system / "config.toml") or "file"
    current = required or store_setting(codex_home / "config.toml") or default
    desired = required or ("file" if using_chatgpt else default)
    if current != desired or (using_chatgpt and desired != "file"):
        raise MigrationError("Codex credential storage would change. Migrate the existing store first.")


def cli_environment(tmp):
    return {"HOME": tmp, "CODEX_HOME": tmp, "PATH": "/usr/bin:/bin", "LC_ALL": "C"}


def check_agent(candidate, name):
    with candidate.open("rb") as source:
        role = tomllib.load(source)
    fields = {"name", "description", "developer_instructions", "model", "model_reasoning_effort"}
    if (name not in ("worker", "tester", "explorer", "reviewer") or set(role) != fields
            or not all(isinstance(v, str) and v.strip() for v in role.values())
            or role["name"] != name or role["model_reasoning_effort"] != "xhigh"
            or not re.fullmatch(r"[A-Za-z0-9._:/-]+", role["model"])):
        raise MigrationError("Invalid Codex agent definition.")

    # A malformed role can produce only a startup warning and a successful exit.
    # Keep stdin open until config/read confirms startup notifications were sent.
    with tempfile.TemporaryDirectory() as tmp:
        agents = Path(tmp) / "agents"
        agents.mkdir()
        shutil.copyfile(candidate, agents / f"{name}.toml")
        with subprocess.Popen(
            ["/usr/bin/codex", "app-server", "--strict-config"], cwd=tmp, env=cli_environment(tmp),
            stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL,
        ) as server:
            try:
                server.stdin.write(
                    b'{"id":1,"method":"initialize","params":{"clientInfo":{"name":"dotm","version":"1"}}}\n'
                    b'{"method":"initialized"}\n'
                    b'{"id":2,"method":"config/read","params":{}}\n'
                )
                server.stdin.flush()
                for line in server.stdout:
                    event = json.loads(line)
                    if event.get("method") == "configWarning" or "error" in event:
                        break
                    if event.get("id") == 2 and "result" in event:
                        return
            finally:
                server.terminate()
    raise MigrationError(f"Codex rejected the candidate {name} role or reported a startup warning.")


def check_with_codex(candidate, is_auth):
    # Codex writes caches even for local queries. Use an empty home and working directory.
    with tempfile.TemporaryDirectory() as tmp:
        home = Path(tmp)
        filename = "auth.json" if is_auth else "config.toml"
        shutil.copyfile(candidate, home / filename)
        if is_auth:
            (home / "config.toml").write_text('cli_auth_credentials_store = "file"\n')
        args = ["login", "status"] if is_auth else ["features", "list"]
        result = subprocess.run(
            ["/usr/bin/codex", *args], cwd=home,
            env=cli_environment(tmp),
            stdin=subprocess.DEVNULL, stdout=subprocess.PIPE if is_auth else subprocess.DEVNULL,
            stderr=subprocess.STDOUT,
        )
    if result.returncode or (is_auth and b"Logged in using ChatGPT" not in result.stdout.splitlines()):
        raise MigrationError(f"Codex rejected the candidate {filename}.")


def initialize():
    if regular_file(marker):
        return
    check_storage(True)
    if not regular_file(auth_file):
        # Publish a separate inode and never replace a concurrent Codex login.
        seed = private_dir / "chatgpt-auth.seed"
        if not regular_file(seed):
            raise MigrationError("ChatGPT seed is missing.")
        with tempfile.NamedTemporaryFile(dir=codex_home) as staged, seed.open("rb") as source:
            shutil.copyfileobj(source, staged)
            staged.flush()
            os.fsync(staged.fileno())
            managed_chatgpt(Path(staged.name))
            try:
                os.link(staged.name, auth_file)
            except FileExistsError:
                pass
    if not regular_file(auth_file):
        raise MigrationError("Codex login changed during initialization. Retry apply.")
    managed_chatgpt(auth_file)
    marker.touch(mode=0o600, exist_ok=False)


def main():
    os.umask(0o077)
    operation = sys.argv[1]
    if operation == "initialize":
        initialize()
        return
    candidate = Path(sys.argv[2])
    if operation == "agent":
        check_agent(candidate, sys.argv[3])
        return
    if operation == "seed":
        managed_chatgpt(candidate)
        return
    if operation in ("config", "config-chatgpt"):
        using_chatgpt = operation == "config-chatgpt"
        check_storage(using_chatgpt)
        if using_chatgpt and not regular_file(marker) and regular_file(auth_file):
            managed_chatgpt(auth_file)
    elif operation != "profile":
        raise MigrationError("Unknown Codex check.")
    check_with_codex(candidate, is_auth=False)


try:
    main()
except MigrationError as error:
    sys.exit(str(error))
except (OSError, ValueError, RecursionError):
    # Native parsers can include secret input in their diagnostics.
    sys.exit("Cannot read, validate or initialize the Codex configuration or credential file.")
