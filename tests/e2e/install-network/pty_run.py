import errno
import os
import pty
import select
import signal
import time


def run(command, env, conversation=(), secret=b"", timeout=35):
    pid, terminal = pty.fork()
    if pid == 0:
        os.execvpe(command[0], command, env)
    turns = iter(conversation)
    turn = next(turns, None)
    output = bytearray()
    prompt_start = 0
    deadline = time.monotonic() + timeout
    status = None
    try:
        while True:
            remaining = deadline - time.monotonic()
            if remaining <= 0 or not select.select([terminal], [], [], remaining)[0]:
                raise TimeoutError("PTY script did not reach its next expected prompt")
            try:
                value = os.read(terminal, 65536)
            except OSError as error:
                if error.errno != errno.EIO:
                    raise
                break
            if not value:
                break
            output.extend(value)
            if secret and secret in output:
                raise AssertionError("Wi-Fi credential appeared in PTY output or shell trace")
            if turn is not None:
                prompt, reply = turn
                index = output.lower().find(prompt.lower(), prompt_start)
                if index >= 0:
                    prompt_start = index + len(prompt)
                    os.write(terminal, reply + b"\n")
                    turn = next(turns, None)
        _, status = os.waitpid(pid, 0)
        if turn is not None:
            raise AssertionError("PTY command exited before responding to every prompt")
        return os.waitstatus_to_exitcode(status), bytes(output)
    except Exception as error:
        stdout = bytes(output)
        if secret:
            stdout = stdout.replace(secret, b"[redacted]")
        raise AssertionError(f"{error}\n{stdout.decode(errors='replace')}") from None
    finally:
        os.close(terminal)
        if status is None:
            try:
                os.killpg(pid, signal.SIGKILL)
            except ProcessLookupError:
                pass
            os.waitpid(pid, 0)
