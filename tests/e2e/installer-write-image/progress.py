"""Check the remote receiver's progress with a deterministic clock."""

from contextlib import redirect_stderr, redirect_stdout
import io
import os
import runpy
import sys
import tempfile
from unittest.mock import patch


MIB = 1024 * 1024
receiver = runpy.run_path(sys.argv[1])["main"]


def check_progress(image, clock, expected):
    stdout, stderr = io.StringIO(), io.StringIO()
    source = io.BytesIO(b"start\n" + image)
    preview = {"path": "/dev/test", "capacity": len(image)}

    def check_before_sync(_fd):
        assert stderr.getvalue().splitlines() == expected, stderr.getvalue()
        assert stdout.getvalue().splitlines()[-1] == "ready"

    with tempfile.TemporaryFile() as disk:
        fd = os.dup(disk.fileno())
        with (
            redirect_stdout(stdout),
            redirect_stderr(stderr),
            patch.dict(receiver.__globals__, {
                "request_from": lambda _source: ("/dev/test", len(image), "none", False),
                "disk_paths": lambda _device: ("/dev/test", None, None),
                "inspect_disk": lambda *_args: preview,
            }),
            patch("os.geteuid", return_value=0),
            patch("os.fdopen", return_value=source),
            patch("os.open", return_value=fd),
            patch("os.fsync", side_effect=check_before_sync) as sync,
            patch("time.monotonic", side_effect=clock),
        ):
            receiver()
        sync.assert_called_once_with(fd)
        assert stdout.getvalue().splitlines()[-2:] == ["ready", "synced"]
        disk.seek(0)
        assert disk.read() == image


check_progress(b"x" * (3 * MIB), [10.0, 11.0, 13.0, 14.0], [
    "镜像进度: 已写入 1048576/3145728 字节（未压缩），33%，写入速度 1.00 MiB/s",
    "镜像进度: 已写入 2097152/3145728 字节（未压缩），66%，写入速度 0.50 MiB/s",
    "镜像接收完成: 已写入 3145728/3145728 字节（未压缩），100%，平均写入速度 0.75 MiB/s，正在同步落盘",
])

check_progress(b"x" * MIB, [10.0, 10.25], [
    "镜像接收完成: 已写入 1048576/1048576 字节（未压缩），100%，平均写入速度 4.00 MiB/s，正在同步落盘",
])
