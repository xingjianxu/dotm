"""Drive the fixture's real password and confirmation prompts on a PTY."""

import errno
import json
import os
import pty
import re
import select
import signal
import sys
import termios
import time


CREDENTIAL_MARKER = re.compile(rb"AGE-SECRET-KEY-|\$(?:1|2[abxy]|5|6|y|gy|argon2(?:id|i|d))\$")


def contains_credential(data, protected):
    return any(secret in data for secret in protected) or CREDENTIAL_MARKER.search(data) is not None


def check_report(path, protected):
    try:
        with open(path, "rb") as stream:
            # Decode JSON escapes and keep every entry of each object, including duplicate keys.
            report = json.load(stream, object_pairs_hook=list)
        data = json.dumps(report).encode("ascii")
    except (ValueError, RecursionError):
        raise RuntimeError("invalid installer report") from None
    if contains_credential(data, protected):
        raise RuntimeError("credential material appeared in the installer report")


def drive(command, turns, protected, log):
    pid, terminal = pty.fork()
    if pid == 0:
        os.execvp(command[0], command)
    deadline = time.monotonic() + 2400
    pending = b""
    transcript = bytearray()
    status = None
    try:
        while True:
            remaining = deadline - time.monotonic()
            if remaining <= 0:
                raise TimeoutError("terminal conversation timed out")
            if not select.select([terminal], [], [], min(remaining, 1))[0]:
                continue
            try:
                data = os.read(terminal, 65536)
            except OSError as error:
                if error.errno != errno.EIO:
                    raise
                break
            if not data:
                break
            transcript.extend(data)
            pending = (pending + data)[-8192:]
            if turns and pending.endswith(turns[0][0]):
                _, reply, secret = turns.pop(0)
                if secret and termios.tcgetattr(terminal)[3] & termios.ECHO:
                    raise RuntimeError("refusing to type a secret while terminal echo is enabled")
                os.write(terminal, reply + b"\n")
                pending = b""
            elif not turns and pending.endswith(b"\r\n> "):
                raise RuntimeError("unexpected confirmation prompt")
            # Publish complete lines so a secret split across PTY reads stays private.
            lines, separator, tail = transcript.rpartition(b"\n")
            if separator:
                publish(log, lines + separator, protected)
                transcript = bytearray(tail)
        publish(log, transcript, protected)
        status = os.waitpid(pid, 0)[1]
        code = os.waitstatus_to_exitcode(status)
        if turns:
            raise RuntimeError(f"command exited with status {code} before reaching {turns[0][0]!r}")
        return code if code >= 0 else 128 - code
    finally:
        os.close(terminal)
        if status is None:
            try:
                os.killpg(pid, signal.SIGKILL)
            except ProcessLookupError:
                pass
            os.waitpid(pid, 0)


def publish(log, data, protected):
    if contains_credential(data, protected):
        raise RuntimeError("credential material appeared in terminal output")
    log.write(data)
    log.flush()
    sys.stdout.buffer.write(data)
    sys.stdout.buffer.flush()


def main():
    password = sys.stdin.buffer.readline().rstrip(b"\n")
    if not re.fullmatch(rb"[a-f0-9]{16,}-aA9", password):
        raise SystemExit("expected a synthetic random fixture password")
    management = password + b"-management"
    wrong = password + b"-wrong"
    protected = (password, management, wrong)
    if sys.argv[1] == "check-report":
        _, _, path = sys.argv
        check_report(path, protected)
        return

    log_path, mode, *command = sys.argv[1:]
    if mode == "init":
        turns = [(b"Passphrase: ", management, True),
                 (b"Confirm passphrase: ", management, True)]
    elif mode == "generate":
        turns = [(b"Passphrase: ", management, True),
                 (b"Installation passphrase: ", password, True),
                 (b"Confirm installation passphrase: ", password, True)]
    elif mode in ("install", "cancel-erase", "resume", "wrong", "unlock"):
        turns = [(b"Enter passphrase: ", wrong if mode == "wrong" else password, True)]
        if mode in ("install", "cancel-erase"):
            erase = b"ERASE t2offline/system /dev/vda"
            turns += [(b"Type exactly: LOGIN root\r\n> ", b"LOGIN root", False),
                      (b"Type exactly: " + erase + b"\r\n> ",
                       erase if mode == "install" else b"cancel", False)]
    elif mode == "none":
        turns = []
    else:
        raise SystemExit(f"unknown terminal conversation {mode}")
    with open(log_path, "wb") as log:
        raise SystemExit(drive(command, turns, protected, log))


if __name__ == "__main__":
    try:
        main()
    except (OSError, RuntimeError, TimeoutError) as error:
        print(f"fixture terminal: {error}", file=sys.stderr)
        raise SystemExit(125) from None
