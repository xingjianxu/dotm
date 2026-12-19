#!/usr/bin/env python3
"""Log into the installed KVM guest and run the boot-side checks."""

import re
import secrets
import socket
import sys
import time


def expect(connection, pattern, seconds):
    deadline = time.monotonic() + seconds
    captured = bytearray()
    while time.monotonic() < deadline:
        try:
            chunk = connection.recv(32768)
        except TimeoutError:
            continue
        if not chunk:
            raise SystemExit("Serial console disconnected")
        captured.extend(chunk)
        match = re.search(pattern, captured)
        if match:
            return captured, match
    raise SystemExit(f"Timed out waiting for the installed console: {pattern!r}")


def main():
    password = sys.stdin.buffer.readline().rstrip(b"\r\n")
    phase = sys.argv[2] if len(sys.argv) == 3 else "verify"
    if (len(sys.argv) not in (2, 3) or not password
            or phase not in ("verify", "verify-native", "verify-native-reboot")):
        raise SystemExit("Usage: boot-login.py SERIAL_SOCKET [VERIFY_PHASE] < FIXTURE_PASSWORD_FILE")

    with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as connection:
        connection.settimeout(1)
        connection.connect(sys.argv[1])
        connection.sendall(b"\r")
        expect(connection, rb"lab login: *$", 120)
        connection.sendall(b"root\r")
        expect(connection, rb"Password: *$", 30)
        connection.sendall(password + b"\r")
        login, _ = expect(connection, rb"\[root@lab [^\r\n]+\]# |root@lab:[^\r\n]+# ", 30)
        if password in login:
            raise SystemExit("The serial login echoed the test credential")

        marker = f"I1_BOOT_{secrets.token_hex(8)}".encode()
        connection.sendall(
            b"bash /root/dotm-i1-fixture/install-flow.sh " + phase.encode()
            + b"; printf '" + marker + b"=%d\\n' \"$?\"\r"
        )
        logs, result = expect(connection, rb"\r\n" + marker + rb"=([0-9]+)\r\n", 180)
        sys.stdout.buffer.write(logs)
        raise SystemExit(int(result[1]))


if __name__ == "__main__":
    main()
