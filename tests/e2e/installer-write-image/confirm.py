"""Drive the write-image device confirmation through a controlling terminal."""

import errno
import os
import pty
import select
import signal
import subprocess
import sys
import time


def main():
    action, image, device, *command = sys.argv[1:]
    if action not in {"cancel", "truncate"}:
        raise ValueError(f"unknown confirmation action {action!r}")
    prompt = f"请输入 {device} 确认: ".encode()
    pid, terminal = pty.fork()
    if pid == 0:
        os.execvp(command[0], command)
    deadline = time.monotonic() + 35
    tail = b""
    answered = False
    try:
        while time.monotonic() < deadline:
            if not select.select([terminal], [], [], 0.2)[0]:
                continue
            try:
                chunk = os.read(terminal, 4096)
            except OSError as error:
                if error.errno != errno.EIO:
                    raise
                break
            if not chunk:
                break
            sys.stdout.buffer.write(chunk)
            sys.stdout.buffer.flush()
            tail = (tail + chunk)[-4096:]
            if answered or prompt not in tail:
                continue
            if action == "truncate":
                other = subprocess.run([*command, "--dry-run"], stdout=subprocess.PIPE,
                                       stderr=subprocess.STDOUT, timeout=10, check=False)
                sys.stdout.buffer.write(other.stdout)
                sys.stdout.buffer.flush()
                if other.returncode != 1 or b"Device or resource busy" not in other.stdout:
                    raise RuntimeError("second SSH session could acquire the disk during confirmation")
                os.truncate(image, 1024 * 1024)
            answer = device if action == "truncate" else "n"
            os.write(terminal, answer.encode() + b"\n")
            answered = True
        else:
            raise TimeoutError("write-image PTY did not exit")
    except BaseException:
        try:
            os.killpg(pid, signal.SIGKILL)
        except ProcessLookupError:
            pass
        raise
    finally:
        os.close(terminal)
        _, status = os.waitpid(pid, 0)
    if not answered:
        raise RuntimeError("write-image exited before device confirmation")
    return os.waitstatus_to_exitcode(status)


if __name__ == "__main__":
    sys.exit(main())
