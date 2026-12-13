"""Drive only the expected console login and disk authorization prompts."""

import errno
import json
import os
from pathlib import Path
import pty
import re
import select
import signal
import sys
import termios
import time


CREDENTIAL = re.compile(
    rb"AGE-SECRET-KEY-|-----BEGIN (?:[A-Z0-9]+ )*PRIVATE KEY(?: BLOCK)?-----"
    rb"|\$(?:[156]|2[aby]|g?y)\$[./A-Za-z0-9=]+\$"
)


def read_password(path):
    password = Path(path).read_bytes().rstrip(b"\n")
    if not re.fullmatch(rb"[A-Za-z0-9._-]{16,128}", password):
        raise SystemExit("invalid synthetic fixture password")
    return password


def contains_credential(data, password):
    return password in data or CREDENTIAL.search(data) is not None


def check_report(path, password):
    report = Path(path).read_bytes()
    # JSON escape sequences can conceal a credential until the report is rendered.
    if contains_credential(report, password) or contains_credential(
        json.dumps(json.loads(report)).encode(), password
    ):
        print("Credential material appeared in the installer report", file=sys.stderr)
        return 1
    return 0


def drive(terminal, password, host, timeout):
    prompts = [
        (b"Type exactly: LOGIN root\r\n> ", b"LOGIN root", False),
        (b"Initial password for root: ", password, True),
        (b"Repeat initial password: ", password, True),
        (f"Type exactly: ERASE {host}/system /dev/vda\r\n> ".encode(),
         f"ERASE {host}/system /dev/vda".encode(), False),
    ]
    pending = b""
    output = b""
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        if not select.select([terminal], [], [], 1)[0]:
            continue
        try:
            data = os.read(terminal, 32768)
        except OSError as error:
            if error.errno != errno.EIO:
                raise
            break
        if not data:
            break
        output += data
        # Inspect the unfinished line too, before forwarding output or
        # answering another prompt. A credential can span multiple PTY reads.
        if contains_credential(output, password):
            raise RuntimeError("credential material appeared in installer output")
        last_line = output.rfind(b"\n") + 1
        if last_line:
            sys.stdout.buffer.write(output[:last_line])
            sys.stdout.buffer.flush()
            output = output[last_line:]
        pending = (pending + data)[-4096:]
        if prompts and pending.endswith(prompts[0][0]):
            _, answer, secret = prompts.pop(0)
            if secret and termios.tcgetattr(terminal)[3] & termios.ECHO:
                raise RuntimeError("refused to enter an initial password while PTY echo is enabled")
            os.write(terminal, answer + b"\n")
            pending = b""
        elif re.search(rb"Type exactly: [^\r\n]*\r\n> $", pending):
            raise RuntimeError("installer requested an unexpected authorization")
    else:
        raise TimeoutError("installer PTY exceeded the time limit")
    sys.stdout.buffer.write(output)
    sys.stdout.buffer.flush()
    if prompts:
        print(f"Installer stopped with {len(prompts)} expected prompts pending", file=sys.stderr)
    return not prompts


def main():
    if sys.argv[1] == "--check-report":
        _, path, report = sys.argv[1:]
        return check_report(report, read_password(path))
    path, host, *command = sys.argv[1:]
    password = read_password(path)
    pid, terminal = pty.fork()
    if pid == 0:
        os.execvp(command[0], command)
    try:
        complete = drive(terminal, password, host, timeout=1500)
    except (OSError, RuntimeError, TimeoutError) as error:
        print(f"Installer PTY: {error}", file=sys.stderr)
        os.close(terminal)
        try:
            os.kill(pid, signal.SIGKILL)
        except ProcessLookupError:
            pass
        os.waitpid(pid, 0)
        return 124
    os.close(terminal)
    result = os.waitstatus_to_exitcode(os.waitpid(pid, 0)[1])
    if result:
        return result if result > 0 else 128 - result
    return 0 if complete else 125


if __name__ == "__main__":
    raise SystemExit(main())
