"""Receive a dotm raw image over the SSH command's standard streams."""

from array import array
import fcntl
import json
import os
from pathlib import Path
import shutil
import stat
import subprocess
import sys
import time


BLKROGET = 0x125e
BLKSSZGET = 0x1268
MAX_CONTROL_BYTES = 8192


def require(condition, message):
    if not condition:
        raise ValueError(message)


def under_dev(path):
    return (path.startswith("/dev/")
            and all(part not in ("", ".", "..") for part in path[5:].split("/")))


def request_from(stream):
    line = stream.readline(MAX_CONTROL_BYTES + 1)
    require(len(line) <= MAX_CONTROL_BYTES and line.endswith(b"\n"), "无效的写入请求")
    request = json.loads(line)
    require(isinstance(request, dict) and type(request.get("version")) is int
            and request["version"] == 1, "不支持的写入协议版本")
    device, size, compression, plan = (request.get(key) for key in
                                      ("device", "size", "compression", "plan"))
    require(isinstance(device, str) and under_dev(device) and "\0" not in device,
            "设备必须是 /dev 下的绝对路径")
    require(type(size) is int and size > 0 and size % 512 == 0, "无效的镜像大小")
    require(compression in ("zstd", "openssh", "none"), "无效的压缩模式")
    require(type(plan) is bool, "无效的预览选项")
    return Path(device), size, compression, plan


def disk_paths(device):
    resolved = device.resolve(strict=True)
    require(under_dev(str(resolved)), "目标设备解析后必须位于 /dev 下")
    info = resolved.stat()
    require(stat.S_ISBLK(info.st_mode), "目标设备必须是整盘块设备")
    number = f"{os.major(info.st_rdev)}:{os.minor(info.st_rdev)}"
    sysfs = (Path("/sys/dev/block") / number).resolve(strict=True)
    require(not (sysfs / "partition").exists(), "目标设备必须是整盘，不能是分区")
    devname = next((line[8:] for line in (sysfs / "uevent").read_text().splitlines()
                    if line.startswith("DEVNAME=")), "")
    path = Path("/dev") / devname
    require(under_dev(str(path)) and path.resolve(strict=True) == path,
            "无法解析规范磁盘路径")
    require(path.stat().st_rdev == info.st_rdev, "目标设备已变化")
    return path, sysfs, number


def block_value(fd, ioctl):
    value = array("i", [0])
    fcntl.ioctl(fd, ioctl, value)
    return value[0]


def check_idle(sysfs, view):
    partitions = (entry.parent for entry in sysfs.glob("*/partition"))
    for entry in (sysfs, *partitions):
        require(not any((entry / "holders").iterdir()), "目标磁盘或其分区被其他块设备占用")
    devices = [view]
    while devices:
        entry = devices.pop()
        require(not any(entry["mountpoints"] or []), "目标磁盘或其分区已挂载或用于交换空间")
        devices.extend(entry.get("children", []))


def inspect_disk(fd, device, path, sysfs, number, size):
    held = os.fstat(fd)
    current = path.lstat()
    require(stat.S_ISBLK(held.st_mode) and stat.S_ISBLK(current.st_mode)
            and (held.st_dev, held.st_ino, held.st_rdev)
            == (current.st_dev, current.st_ino, current.st_rdev)
            and disk_paths(device) == (path, sysfs, number)
            and number == f"{os.major(held.st_rdev)}:{os.minor(held.st_rdev)}",
            "已打开的目标磁盘与指定设备不一致")
    require(block_value(fd, BLKROGET) == 0, "目标磁盘为只读设备")
    require(block_value(fd, BLKSSZGET) == 512, "目标磁盘的逻辑扇区大小必须是 512 字节")
    capacity = os.lseek(fd, 0, os.SEEK_END)
    require(capacity >= size, "目标磁盘容量小于镜像")
    os.lseek(fd, 0, os.SEEK_SET)

    columns = "PATH,MAJ:MIN,TYPE,MODEL,SERIAL,WWN,MOUNTPOINTS"
    report = subprocess.check_output(["lsblk", "--json", "--tree", "--output", columns,
                                      "--", path], stdin=subprocess.DEVNULL)
    devices = json.loads(report)["blockdevices"]
    require(len(devices) == 1 and devices[0]["type"] == "disk"
            and devices[0]["maj:min"] == number, "目标设备必须是整盘块设备")
    view = devices[0]
    check_idle(sysfs, view)
    return {"path": str(path), "capacity": capacity,
            **{key: view[key] for key in ("model", "serial", "wwn")}}


def receive(source, fd, size):
    print("ready", flush=True)
    remaining = size
    started = last_report = time.monotonic()
    last_report_bytes = 0
    now = started
    while remaining:
        data = source.read(min(remaining, 1024 * 1024))
        require(data, f"镜像数据提前结束，尚缺 {remaining} 字节")
        contents = memoryview(data)
        while contents:
            written = os.write(fd, contents)
            require(written > 0, "磁盘写入没有进展")
            contents = contents[written:]
        remaining -= len(data)
        now = time.monotonic()
        interval = now - last_report
        if remaining and interval >= 1:
            total_written = size - remaining
            percent = total_written * 100 // size
            speed = (total_written - last_report_bytes) / interval / (1024 * 1024)
            print(f"镜像进度: 已写入 {total_written}/{size} 字节（未压缩），"
                  f"{percent}%，写入速度 {speed:.2f} MiB/s",
                  file=sys.stderr, flush=True)
            last_report = now
            last_report_bytes = total_written
    require(not source.read(1), "收到超过镜像预期长度的数据")
    return now - started


def receive_zstd(source, fd, size, executable):
    with subprocess.Popen([executable, "-q", "-d", "-c"], stdin=source,
                          stdout=subprocess.PIPE) as decoder:
        try:
            elapsed = receive(decoder.stdout, fd, size)
            require(decoder.wait() == 0, "zstd 解码失败或压缩流不完整")
            return elapsed
        finally:
            if decoder.poll() is None:
                decoder.kill()


def main():
    require(sys.platform == "linux" and os.geteuid() == 0, "需要远端 Linux root 权限")
    # The decoder inherits the underlying stdin FD. Control reads must not
    # buffer data in Python where the decoder cannot see it.
    with os.fdopen(0, "rb", buffering=0, closefd=False) as stream:
        device, size, compression, plan = request_from(stream)
        zstd = None
        if compression == "zstd":
            zstd = shutil.which("zstd")
            require(zstd is not None, "远端缺少 zstd 可执行文件")

        path, sysfs, number = disk_paths(device)
        access = os.O_RDONLY if plan else os.O_RDWR
        fd = os.open(path, access | os.O_EXCL | os.O_NOFOLLOW | os.O_NONBLOCK)
        try:
            # Coordinate with disk provision, reinstall and udev as well as
            # holding the kernel block-device claim against mounts and swaps.
            fcntl.flock(fd, fcntl.LOCK_EX | fcntl.LOCK_NB)
            preview = inspect_disk(fd, device, path, sysfs, number, size)
            print(json.dumps(preview), flush=True)
            if plan:
                return

            command = stream.readline(len(b"start\n") + 1)
            if not command:
                return
            require(command == b"start\n", "未收到有效的写入授权")
            require(inspect_disk(fd, device, path, sysfs, number, size) == preview,
                    "确认后目标磁盘信息发生变化")
            if zstd is not None:
                elapsed = receive_zstd(stream, fd, size, zstd)
            else:
                elapsed = receive(stream, fd, size)
            average = size / elapsed / (1024 * 1024) if elapsed > 0 else 0.0
            print(f"镜像接收完成: 已写入 {size}/{size} 字节（未压缩），"
                  f"100%，平均写入速度 {average:.2f} MiB/s，正在同步落盘",
                  file=sys.stderr, flush=True)
            os.fsync(fd)
        finally:
            os.close(fd)
        print("synced", flush=True)


if __name__ == "__main__":
    try:
        main()
    except (OSError, ValueError, RuntimeError, subprocess.CalledProcessError) as error:
        print(f"远端镜像写入器: {error}", file=sys.stderr)
        sys.exit(1)
