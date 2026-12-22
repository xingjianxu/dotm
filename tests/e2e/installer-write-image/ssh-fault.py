"""Inject stream failures after the real SSH receiver has opened the test disk."""

import shutil
import subprocess
import sys


def main():
    fault, *ssh = sys.argv[1:]
    if fault not in {"short", "corrupt", "interrupt"}:
        raise ValueError(f"unknown SSH fault {fault!r}")
    incoming = sys.stdin.buffer
    outgoing = sys.stdout.buffer
    with subprocess.Popen(ssh, stdin=subprocess.PIPE, stdout=subprocess.PIPE) as child:
        assert child.stdin is not None and child.stdout is not None
        for expected in (None, b"start\n"):
            request = incoming.readline()
            if not request or (expected is not None and request != expected):
                raise ValueError(f"unexpected request before stream injection: {request!r}")
            child.stdin.write(request)
            child.stdin.flush()
            reply = child.stdout.readline()
            outgoing.write(reply)
            outgoing.flush()
            if not reply and expected is None:
                return child.wait()
        if reply != b"ready\n":
            raise ValueError(f"unexpected receiver readiness: {reply!r}")

        if fault == "corrupt":
            child.stdin.write(b"this is not a zstd frame\n")
        else:
            prefix = incoming.read(2 * 1024 * 1024)
            if len(prefix) != 2 * 1024 * 1024:
                raise ValueError("local stream ended before fault injection")
            child.stdin.write(prefix)
        child.stdin.flush()
        if fault == "interrupt":
            child.terminate()
            child.wait()
            return 255
        child.stdin.close()
        # Continue reading the local process so it can close its pipe normally.
        while incoming.read(1024 * 1024):
            pass
        shutil.copyfileobj(child.stdout, outgoing)
        outgoing.flush()
        return child.wait()


if __name__ == "__main__":
    sys.exit(main())
