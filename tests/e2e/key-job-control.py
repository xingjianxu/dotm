#!/usr/bin/env python3
"""Exercise interactive dotm age editing through a Bash job-control terminal."""

import argparse
import errno
import importlib.util
import os
from pathlib import Path
import pty
import select
import shlex
import signal
import stat
import subprocess
import tempfile
import termios
import time

PROMPT = b"DOTM_TEST_SHELL> "
INITIAL = b"fixture for terminal editing\n"
DRIVER = importlib.util.spec_from_file_location("age_pty", Path(__file__).with_name("age-pty.py"))
age_pty = importlib.util.module_from_spec(DRIVER)
DRIVER.loader.exec_module(age_pty)


def until(check, label):
    deadline = time.monotonic() + 6
    while time.monotonic() < deadline:
        if check():
            return
        time.sleep(0.02)
    raise AssertionError(label)


class Shell:
    def __init__(self, root, visual, environment):
        self.job = None
        self.output = bytearray()
        self.pid, self.terminal = pty.fork()
        if self.pid == 0:
            os.chdir(root)
            env = dict(environment, PS1=PROMPT.decode(), TERM="xterm", EDITOR=visual)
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


def workspace(dotm, directory):
    root = directory / "worktree"
    (root / "hosts").mkdir(parents=True)
    (root / "hosts/lab.rb").touch()
    identity = directory / "identity.txt"
    subprocess.run(["age-keygen", "-o", identity], stderr=subprocess.DEVNULL, check=True)
    (root / "keys").mkdir()
    (root / "keys/dotm.pub").write_bytes(
        subprocess.check_output(["age-keygen", "-y", identity])
    )
    environment = dict(os.environ, XDG_DATA_HOME=str(directory / "data"),
                       XDG_CONFIG_HOME=str(directory / "config"),
                       XDG_CACHE_HOME=str(directory / "cache"))
    return root, identity, environment


def exercise(dotm, visual, editor_input, suffix, *, vim=False, background=False):
    with tempfile.TemporaryDirectory(prefix="dotm-job-control-") as directory:
        root, identity, environment = workspace(dotm, Path(directory))
        encrypted = identity.with_suffix(".age")
        status, output = age_pty.run(
            [dotm, "secret", "key", "export", str(encrypted), "--identity", str(identity)],
            [age_pty.PASSPHRASE] * 2,
            cwd=root, env=environment,
        )
        assert status == 0, output
        subprocess.run([dotm, "secret", "encrypt", "secrets/token.age"], input=INITIAL, cwd=root,
                       env=environment, check=True)
        ciphertext = root / "secrets/token.age"
        before = ciphertext.read_bytes()
        marker = root / "ready"
        (root / "editor.sh").write_text(
            "set -eu\n"
            "stty -echo\n"
            "printf '%s\\n' \"$$\" \"$1\" > starting\n"
            "mv starting ready\n"
            "IFS= read -r answer\n"
            "printf '%s\\n' \"$answer\" >> \"$1\"\n"
            "[ \"$answer\" != 'REJECT FIXTURE' ]\n"
        )
        shell = Shell(root, visual, environment)
        try:
            shell.expect(PROMPT, "Bash did not present an interactive prompt")
            shell.send((shlex.join([
                dotm, "secret", "edit", "secrets/token.age", "--identity", str(encrypted)
            ]) + "\n").encode())
            shell.expect(b"\xe5\x8f\xa3\xe4\xbb\xa4: ", "dotm did not request a passphrase")
            assert not termios.tcgetattr(shell.terminal)[3] & termios.ECHO
            shell.send(age_pty.PASSPHRASE + b"\n")

            def editor_has_terminal():
                if not marker.is_file():
                    return False
                children = Path(f"/proc/{shell.pid}/task/{shell.pid}/children").read_text().split()
                assert len(children) == 1
                shell.job = int(children[0])
                return os.tcgetpgrp(shell.terminal) not in (0, shell.pid, shell.job)

            until(editor_has_terminal, "editor did not take the terminal")
            copy = Path(marker.read_text().splitlines()[1]).resolve()
            assert copy.read_bytes() == INITIAL
            assert stat.S_IMODE(copy.stat().st_mode) == 0o600
            assert stat.S_IMODE(copy.parent.stat().st_mode) == 0o700
            editor_group = os.tcgetpgrp(shell.terminal)
            if vim:
                shell.send(b"Go# saved after vi resume\x1b")
            shell.send(b"\x1a")
            shell.expect(b"Stopped", "Ctrl-Z did not stop the dotm shell job")
            shell.expect(PROMPT, "Ctrl-Z did not return the Bash prompt")
            assert os.tcgetpgrp(shell.terminal) == shell.pid
            # Inspect terminal modes from a foreground command outside Readline.
            shell.send(b"stty -a | grep -Eq '(^|[ ;])echo([ ;]|$)' && printf 'tty-echo-ok\\n'\n")
            shell.expect(b"tty-echo-ok\r\n", "Bash job terminal modes were not restored")
            shell.expect(PROMPT, "Bash did not return after checking terminal modes")
            assert ciphertext.read_bytes() == before
            assert copy.is_file()

            if background:
                shell.send(b"bg\n")
                shell.expect(PROMPT, "background continuation took the Bash prompt")
                assert os.tcgetpgrp(shell.terminal) == shell.pid
                assert ciphertext.read_bytes() == before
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
            shell.expect(f"dotm-status:{code}".encode(), "unexpected age edit result after fg")
            assert (ciphertext.read_bytes() == before) == (suffix is None)
            plaintext = subprocess.check_output(
                [dotm, "secret", "decrypt", ciphertext, "-i", identity], cwd=root, env=environment
            )
            assert plaintext == INITIAL + (suffix or b"")
            assert not copy.parent.exists()
            assert not list(root.glob(".dotm-*"))
        finally:
            shell.close()


def stopped_without_job_control(dotm):
    with tempfile.TemporaryDirectory(prefix="dotm-job-control-") as directory:
        root, _, environment = workspace(dotm, Path(directory))
        (root / "editor.sh").write_text(
            'readlink -f "$1" > copy\nkill -STOP "$$"\n'
        )
        output = subprocess.run(
            [dotm, "secret", "edit", "secrets/new-token.age"],
            cwd=root,
            env=dict(environment, EDITOR="sh editor.sh"),
            start_new_session=True,
            capture_output=True,
            timeout=6,
        )
        assert output.returncode == 1
        assert not (root / "secrets/new-token.age").exists()
        assert not Path((root / "copy").read_text().strip()).parent.exists()
        assert not list(root.glob(".dotm-*"))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("dotm", type=os.path.abspath)
    parser.add_argument("--vim", help="Vim executable for the additional real-editor check")
    options = parser.parse_args()
    exercise(options.dotm, "sh editor.sh", b"# resumed\n", b"# resumed\n", background=True)
    exercise(options.dotm, "sh editor.sh", b"REJECT FIXTURE\n", None)
    stopped_without_job_control(options.dotm)
    print("Bash Ctrl-Z, bg/fg, valid save, rejected edit, and stopped noninteractive editor passed")
    if options.vim:
        visual = shlex.join([options.vim, "-Nu", "NONE", "-i", "NONE", "-n", "-c",
                             "call writefile([string(getpid()), expand('%:p')], 'ready.new') | call rename('ready.new', 'ready')"])
        exercise(options.dotm, visual, b":wq\r", b"# saved after vi resume\n", vim=True)
        print("Vim Ctrl-Z returned the Bash prompt, fg restored editing, and :wq saved the secret")


if __name__ == "__main__":
    main()
