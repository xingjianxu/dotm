#!/usr/bin/env python3
"""Drive a LightDM greeter through QMP and capture real SSH/TTY sessions."""

import json
import os
import re
import select
import socket
import subprocess
import sys
import time
from pathlib import Path


class Console:
    def __init__(self, path):
        self.socket = socket.socket(socket.AF_UNIX)
        self.socket.connect(path)
        self.stream = self.socket.makefile("rwb", buffering=0)
        self.stream.readline()
        self.call("qmp_capabilities")

    def call(self, command, **arguments):
        self.stream.write(json.dumps({"execute": command, "arguments": arguments}).encode() + b"\n")
        while line := self.stream.readline():
            reply = json.loads(line)
            if "return" in reply:
                return reply["return"]
            if "error" in reply:
                raise RuntimeError(reply["error"])
        raise RuntimeError("QMP disconnected")

    def key(self, *keys):
        self.call("send-key", keys=[{"type": "qcode", "data": key} for key in keys], **{"hold-time": 35})
        time.sleep(0.08)

    def text(self, text):
        for char in text:
            self.key({" ": "spc", "-": "minus"}.get(char, char))


def await_text(process, marker, transcript):
    deadline = time.monotonic() + 20
    while marker not in transcript:
        remaining = deadline - time.monotonic()
        if remaining <= 0 or not select.select([process.stdout], [], [], remaining)[0]:
            raise RuntimeError(f"session output did not contain {marker!r}: {transcript!r}")
        data = os.read(process.stdout.fileno(), 65536)
        if not data:
            raise RuntimeError(f"session exited before {marker!r}: {transcript!r}")
        transcript.extend(data)


def probe_session(config, account):
    args = ["ssh", "-F", config, "-tt", "-o", "ConnectTimeout=5", "-l", account, "b"]
    process = subprocess.Popen(args, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
    output = bytearray()
    try:
        await_text(process, b"DOTM_SHELL_READY", output)
        process.stdin.write(b"/usr/local/bin/dotm-login-probe; exit\n")
        process.stdin.flush()
        await_text(process, b"DOTM_PAM_JSON=", output)
        tail, _ = process.communicate(timeout=20)
        output.extend(tail)
        if process.returncode:
            raise RuntimeError(f"session exit {process.returncode}: {output!r}")
        match = re.search(rb"DOTM_PAM_JSON=(\{[^\r\n]+\})", output)
        if not match:
            raise RuntimeError(f"no probe JSON in output: {output!r}")
        print(match.group(1).decode())
    finally:
        if process.poll() is None:
            process.kill()
            process.wait()


if sys.argv[1] == "session":
    probe_session(*sys.argv[2:])
else:
    console = Console(sys.argv[2])
    if sys.argv[1] == "screen":
        console.call("screendump", filename=str(Path(sys.argv[3]).resolve()), format="png")
    elif sys.argv[1] == "tty":
        console.key("ctrl", "alt", "f3")
        time.sleep(0.8)
        console.text(sys.argv[3])
        console.key("ret")
        time.sleep(0.8)
        console.text(sys.argv[4])
        console.key("ret")
    elif sys.argv[1] == "login":
        time.sleep(1)
        console.key("ctrl", "a")
        console.text(sys.argv[3])
        console.key("tab")
        time.sleep(0.6)
        console.text(sys.argv[4])
        console.key("ret")
