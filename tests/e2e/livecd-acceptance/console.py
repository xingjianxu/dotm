"""Drive the serial console of a private install-lab guest."""

import argparse
import base64
import os
from pathlib import Path
import re
import secrets
import socket
import sys
import tempfile
import time


REDACTED = b"[redacted fixture password]"


class ConsoleError(Exception):
    pass


class Console:
    def __init__(self, connection, password, marker):
        self.connection = connection
        self.password = password
        self.marker = marker
        self.pending = b""
        self.leaked = False
        self.marked = False

    def record(self, data):
        self.leaked |= self.password in data
        self.marked |= self.marker in data.splitlines()
        sys.stdout.buffer.write(data.replace(self.password, REDACTED))
        sys.stdout.buffer.flush()

    def expect(self, pattern, seconds, description):
        deadline = time.monotonic() + seconds
        while time.monotonic() < deadline:
            match = pattern.search(self.pending)
            if match:
                self.record(self.pending[:match.end()])
                self.pending = self.pending[match.end():]
                return match
            complete = self.pending.rfind(b"\n") + 1
            if complete:
                self.record(self.pending[:complete])
                self.pending = self.pending[complete:]
            try:
                data = self.connection.recv(32768)
            except TimeoutError:
                continue
            if not data:
                raise ConsoleError(f"serial disconnected while waiting for {description}")
            self.pending += data
        raise ConsoleError(f"timed out waiting for {description}")

    def send(self, line):
        self.connection.sendall(line + b"\r")

    def run(self, script, seconds, description):
        token = b"T2_RESULT_" + secrets.token_hex(16).encode()
        data = base64.b64encode(script)
        command = (b"printf %s " + data + b" | base64 -d | bash -euo pipefail; "
                   b"printf '\\n" + token + b"=%d\\n' \"$?\"")
        if len(command) >= 4096:
            raise ConsoleError("stage command exceeds the serial terminal's line limit")
        self.send(command)
        result = self.expect(re.compile(rb"(?:^|\n)" + token + rb"=(\d{1,3})\r*\n"),
                             seconds, description)
        return int(result[1])

    def poweroff(self):
        self.send(b"systemctl --no-block poweroff")
        deadline = time.monotonic() + 120
        while time.monotonic() < deadline:
            try:
                data = self.connection.recv(32768)
            except TimeoutError:
                continue
            if not data:
                print("serial disconnected after guest poweroff", flush=True)
                return
            self.pending += data
            complete = self.pending.rfind(b"\n") + 1
            if complete:
                self.record(self.pending[:complete])
                self.pending = self.pending[complete:]
        raise ConsoleError("timed out waiting for guest poweroff")


def wait_live_autologin(path):
    deadline = time.monotonic() + 300
    while time.monotonic() < deadline:
        try:
            with path.open("rb") as log:
                log.seek(max(0, path.stat().st_size - 131072))
                if b"archiso login: root (automatic login)" in log.read():
                    return
        except FileNotFoundError:
            pass
        time.sleep(1)
    raise ConsoleError("real Arch LiveCD did not start its ttyS0 root autologin")


def drive(args, password):
    hostname = ("t2" + args.case).encode()
    marker = f"T2-{args.phase.upper()}-OK {args.case}".encode()
    if args.phase == "exercise":
        wait_live_autologin(args.log)
    with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as connection:
        connection.settimeout(1)
        connection.connect(str(args.serial))
        console = Console(connection, password, marker)
        try:
            if args.phase != "exercise":
                console.send(b"")
                console.expect(re.compile(rb"(?:^|\n)" + hostname + rb" login:[ \t]*"),
                               300, f"{hostname.decode()} root login prompt")
                console.send(b"root")
                console.expect(re.compile(rb"(?:^|\n)Password:[ \t]*"), 30, "password prompt")
                console.send(password)
                console.expect(re.compile(rb"(?:\[root@" + hostname + rb" [^\r\n]+\]# |root@"
                                          + hostname + rb":[^\r\n]+# )"),
                               30, f"{hostname.decode()} root shell")
                if console.leaked:
                    raise ConsoleError("fixture password echoed by the serial terminal")

            # A whole-line marker from the component and the serial shell's
            # independent random return token must both indicate success.
            code = console.run(sys.stdin.buffer.read(), args.seconds, f"{args.phase} status")
            print(f"guest_exit={code}", flush=True)
            if console.leaked:
                raise ConsoleError("fixture password echoed by guest output")
            if code:
                return code
            if not console.marked:
                raise ConsoleError(f"guest returned 0 without marker {marker.decode()}")
            if args.poweroff:
                console.poweroff()
            if console.leaked or password in console.pending:
                raise ConsoleError("fixture password echoed by guest output")
            return 0
        finally:
            if console.pending:
                console.record(console.pending)


def redact(password, paths):
    """Replace matching lines atomically in private files before archiving them."""
    found = False
    for path in paths:
        with path.open("rb") as src:
            if not any(password in line for line in src):
                continue
            found = True
            src.seek(0)
            fd, scratch = tempfile.mkstemp(dir=path.parent)
            try:
                with os.fdopen(fd, "wb") as out:
                    for line in src:
                        out.write(line.replace(password, REDACTED))
                os.replace(scratch, path)
            finally:
                Path(scratch).unlink(missing_ok=True)
    return 3 if found else 0


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("password", type=Path)
    commands = parser.add_subparsers(dest="command", required=True)
    scrub = commands.add_parser("redact")
    scrub.add_argument("paths", nargs="+", type=Path)
    guest = commands.add_parser("run")
    guest.add_argument("phase", choices=("exercise", "verify", "updated"))
    guest.add_argument("case", choices=("online", "offline", "bios"))
    guest.add_argument("serial", type=Path)
    guest.add_argument("log", type=Path)
    guest.add_argument("seconds", type=int)
    guest.add_argument("--poweroff", action="store_true")
    args = parser.parse_args()
    try:
        password = args.password.read_bytes().rstrip(b"\r\n")
        if not re.fullmatch(rb"[0-9a-f]{48}-aA9", password):
            raise ConsoleError("invalid fixture password format")
        return (redact(password, args.paths) if args.command == "redact"
                else drive(args, password))
    except (ConsoleError, OSError) as error:
        print(f"serial: {error}", file=sys.stderr)
        return 1


if __name__ == "__main__":
    sys.exit(main())
