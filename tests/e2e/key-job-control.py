#!/usr/bin/env python3
"""Exercise interactive dotm key editing through a Bash job-control terminal."""

import argparse
import errno
import os
from pathlib import Path
import pty
import select
import shlex
import signal
import subprocess
import tempfile
import termios
import time

PROMPT = b"DOTM_TEST_SHELL> "


def until(check, label):
    deadline = time.monotonic() + 6
    while time.monotonic() < deadline:
        if check():
            return
        time.sleep(0.02)
    raise AssertionError(label)


class Shell:
    def __init__(self, root, visual):
        self.job = None
        self.output = bytearray()
        self.pid, self.terminal = pty.fork()
        if self.pid == 0:
            os.chdir(root)
            env = dict(os.environ, PS1=PROMPT.decode(), TERM="xterm", VISUAL=visual)
            env.pop("PROMPT_COMMAND", None)
            os.execvpe("bash", ["bash", "--noprofile", "--norc", "-i"], env)
        termios.tcsetwinsize(self.terminal, (28, 100))

    def send(self, data):
        os.write(self.terminal, data)

    def expect(self, marker, label):
        def seen():
            if select.select([self.terminal], [], [], 0.04)[0]:
                try:
                    self.output.extend(os.read(self.terminal, 4096))
                except OSError as error:
                    if error.errno != errno.EIO:
                        raise
            return marker in self.output

        until(seen, label)
        del self.output[: self.output.index(marker) + len(marker)]

    def close(self):
        if self.job is not None:
            for sig in (signal.SIGTERM, signal.SIGCONT):
                try:
                    os.killpg(self.job, sig)
                except ProcessLookupError:
                    pass
        os.close(self.terminal)
        until(lambda: os.waitpid(self.pid, os.WNOHANG)[0], "test shell did not exit")


def exercise(dotm, visual, editor_input, suffix, *, vim=False, background=False):
    with tempfile.TemporaryDirectory(prefix="dotm-job-control-") as directory:
        root = Path(directory)
        subprocess.run([dotm, "key", "init", "-i", "keys.txt"], cwd=root,
                       stdout=subprocess.DEVNULL, check=True)
        key = root / "keys.txt"
        before = key.read_bytes()
        marker = root / "ready"
        (root / "editor.sh").write_text(
            "set -eu\n"
            "stty -echo\n"
            "printf '%s\\n' \"$$\" > ready\n"
            "IFS= read -r answer\n"
            "printf '%s\\n' \"$answer\" >> \"$1\"\n"
        )
        shell = Shell(root, visual)
        try:
            shell.expect(PROMPT, "Bash did not present an interactive prompt")
            shell.send(f"{shlex.quote(dotm)} key edit -i keys.txt\n".encode())
            def editor_has_terminal():
                if not marker.is_file():
                    return False
                children = Path(f"/proc/{shell.pid}/task/{shell.pid}/children").read_text().split()
                assert len(children) == 1
                shell.job = int(children[0])
                return os.tcgetpgrp(shell.terminal) not in (0, shell.pid, shell.job)

            until(editor_has_terminal, "editor did not take the terminal")
            editor_group = os.tcgetpgrp(shell.terminal)
            if vim:
                shell.send(b"Go# saved after vi resume\x1b")
            shell.send(b"\x1a")
            shell.expect(b"Stopped", "Ctrl-Z did not stop the dotm shell job")
            shell.expect(PROMPT, "Ctrl-Z did not return the Bash prompt")
            assert os.tcgetpgrp(shell.terminal) == shell.pid
            # Readline can disable kernel echo while displaying its prompt.
            # Inspect the tty from a command that Bash runs in the foreground.
            shell.send(b"stty -a | grep -Eq '(^|[ ;])echo([ ;]|$)' && printf 'tty-echo-ok\\n'\n")
            shell.expect(b"tty-echo-ok\r\n", "Bash job terminal modes were not restored")
            shell.expect(PROMPT, "Bash did not return after checking terminal modes")
            assert key.read_bytes() == before
            assert len(list(root.glob(".dotm-*/edit"))) == 1

            if background:
                shell.send(b"bg\n")
                shell.expect(PROMPT, "background continuation took the Bash prompt")
                assert os.tcgetpgrp(shell.terminal) == shell.pid
                assert key.read_bytes() == before
            shell.send(b"fg\n")
            until(
                lambda: os.tcgetpgrp(shell.terminal) == editor_group
                and not termios.tcgetattr(shell.terminal)[3] & termios.ECHO,
                "fg did not restore the editor and its terminal modes",
            )
            shell.send(editor_input)
            shell.expect(PROMPT, "editor completion did not return the Bash prompt")
            shell.job = None
            shell.send(b"printf 'dotm-status:%s\\n' \"$?\"\n")
            code = 1 if suffix is None else 0
            shell.expect(f"dotm-status:{code}".encode(), "unexpected key edit result after fg")
            assert key.read_bytes() == before + (suffix or b"")
            assert not list(root.glob(".dotm-*"))
        finally:
            shell.close()


def stopped_without_job_control(dotm):
    with tempfile.TemporaryDirectory(prefix="dotm-job-control-") as directory:
        root = Path(directory)
        subprocess.run([dotm, "key", "init", "-i", "keys.txt"], cwd=root,
                       stdout=subprocess.DEVNULL, check=True)
        before = (root / "keys.txt").read_bytes()
        (root / "editor.sh").write_text('kill -STOP "$$"\n')
        output = subprocess.run(
            [dotm, "key", "edit", "-i", "keys.txt"],
            cwd=root,
            env=dict(os.environ, VISUAL="sh editor.sh"),
            start_new_session=True,
            capture_output=True,
            timeout=6,
        )
        assert output.returncode == 1
        assert (root / "keys.txt").read_bytes() == before
        assert not list(root.glob(".dotm-*"))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("dotm", type=os.path.abspath)
    parser.add_argument("--vim", help="Vim executable for the additional real-editor check")
    options = parser.parse_args()
    exercise(options.dotm, "sh editor.sh", b"# resumed\n", b"# resumed\n", background=True)
    exercise(options.dotm, "sh editor.sh", b"INVALID FIXTURE\n", None)
    stopped_without_job_control(options.dotm)
    print("Bash Ctrl-Z, bg/fg, valid save, rejected edit, and stopped noninteractive editor passed")
    if options.vim:
        visual = shlex.join([options.vim, "-Nu", "NONE", "-i", "NONE", "-n", "-c",
                             "call writefile([string(getpid())], 'ready')"])
        exercise(options.dotm, visual, b":wq\r", b"# saved after vi resume\n", vim=True)
        print("Vim Ctrl-Z returned the Bash prompt, fg restored editing, and :wq saved the key")


if __name__ == "__main__":
    main()
