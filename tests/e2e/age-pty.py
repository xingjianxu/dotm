#!/usr/bin/env python3
"""Supply a synthetic passphrase through a controlling terminal in the Arch lab."""

import errno
import os
import pty
import select
import signal
import sys
import termios
import time


PASSPHRASE = b"dotm-lab-passphrase-fixture"
PROMPTS = (b"passphrase: ", "口令: ".encode())


def run(command, answers, *, cwd=None, env=None):
    pid, terminal = pty.fork()
    if pid == 0:
        if cwd is not None:
            os.chdir(cwd)
        os.execvpe(command[0], command, os.environ if env is None else env)
    prompts = iter(answers)
    answer = next(prompts, None)
    transcript = bytearray()
    offset = 0
    deadline = time.monotonic() + 90
    try:
        while time.monotonic() < deadline:
            if not select.select([terminal], [], [], 0.1)[0]:
                continue
            try:
                chunk = os.read(terminal, 4096)
            except OSError as error:
                if error.errno != errno.EIO:
                    raise
                break
            if not chunk:
                break
            transcript.extend(chunk)
            if PASSPHRASE in transcript:
                raise AssertionError("passphrase was echoed")
            lower = transcript.lower()
            prompts_seen = [
                (position, marker)
                for marker in PROMPTS
                if (position := lower.find(marker, offset)) >= 0
            ]
            hidden = not termios.tcgetattr(terminal)[3] & termios.ECHO
            if answer is not None and prompts_seen and hidden:
                position, marker = min(prompts_seen)
                os.write(terminal, answer + b"\n")
                answer = next(prompts, None)
                offset = position + len(marker)
        else:
            raise TimeoutError("dotm terminal did not finish")
    except BaseException:
        try:
            os.kill(pid, signal.SIGKILL)
        except ProcessLookupError:
            pass
        raise
    finally:
        os.close(terminal)
        _, status = os.waitpid(pid, 0)
    if answer is not None:
        raise AssertionError("dotm exited before reading the expected passphrases")
    return os.waitstatus_to_exitcode(status), bytes(transcript)


if __name__ == "__main__":
    count, *command = sys.argv[1:]
    status, output = run(command, [PASSPHRASE] * int(count))
    sys.stdout.buffer.write(output)
    sys.exit(status)
