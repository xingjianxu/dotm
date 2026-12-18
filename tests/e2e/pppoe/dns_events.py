#!/usr/bin/env python3
"""Record Linux inotify writes and renames at the exact resolver paths."""

import ctypes
import os
from pathlib import Path
import struct
import sys


events = {
    0x08: "close-write",
    0x40: "moved-from",
    0x80: "moved-to",
    0x100: "create",
    0x200: "delete",
}
header = struct.Struct("iIII")
libc = ctypes.CDLL(None, use_errno=True)


def checked(result):
    if result < 0:
        raise OSError(ctypes.get_errno(), os.strerror(ctypes.get_errno()))
    return result


ready, *watched = map(Path, sys.argv[1:])
files = set(watched)
fd = checked(libc.inotify_init1(os.O_CLOEXEC))
directories = {
    checked(libc.inotify_add_watch(fd, os.fsencode(parent), sum(events))): parent
    for parent in sorted({path.parent for path in files})
}
ready.touch()
while True:
    data = os.read(fd, 65536)
    offset = 0
    while offset < len(data):
        watch, mask, _, length = header.unpack_from(data, offset)
        start = offset + header.size
        offset = start + length
        if mask & 0x4000:
            raise RuntimeError("inotify queue overflow")
        name = os.fsdecode(data[start:offset].split(b"\0", 1)[0])
        path = directories[watch] / name
        if path in files:
            for bit, event in events.items():
                if mask & bit:
                    print(event, path, flush=True)
