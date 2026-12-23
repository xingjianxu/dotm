# shellcheck shell=bash

# The caller provides two unused paths in a protected work directory after
# network setup. Keep temporary tools and build inputs separate from INSTALL_DIR.
install_prepare_online() (
    set +x
    umask 077
    if (( $# != 3 || EUID != 0 )); then
        printf '%s\n' 'dotm 安装: 在线准备需要 root 权限及参数 DIR WORK RESOURCES' >&2
        return 1
    fi

    /usr/bin/python3 -IB - "$@" <<'PY'
import importlib.util
import os
from pathlib import Path
import shutil
import subprocess
import sys


def _status(message):
    if sys.stderr.isatty() and not os.environ.get("NO_COLOR") and os.environ.get("TERM") != "dumb":
        print(f"  \033[36m*\033[0m dotm 安装: {message}", file=sys.stderr, flush=True)
    else:
        print(f"  * dotm 安装: {message}", file=sys.stderr, flush=True)


def load_resources(path):
    spec = importlib.util.spec_from_file_location("dotm_resources", path)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def prepare(source, work, output):
    if (work.parent != output.parent or work == output
            or os.path.lexists(work) or os.path.lexists(output)):
        raise ValueError("在线准备需要同级且尚不存在的工作目录与输出目录")
    work.mkdir(mode=0o700)
    for name in ("resources.py", "prepare-arch.sh", "channel.sh"):
        shutil.copyfile(source / name, work / name)
    inputs = work / "inputs"
    inputs.mkdir()
    shutil.copyfile(source / "requirements.json", inputs / "requirements.json")
    arch = load_resources(work / "resources.py")
    arch.root_arch("pacman", "pacman-key", "gpg", "gpgconf", "bsdtar", "unshare",
                   "curl", "jq")
    install = arch.parse_json(arch.read_file(source / "install.json"))
    default_mirror = install.get("arch_mirror")
    mirror = arch.arch_mirror_source(default_mirror)
    request = arch.requirements(inputs)
    channel = request.get("dotm_channel", "latest")

    home = work / "home"
    home.mkdir()
    env = {"PATH": "/usr/bin:/bin", "HOME": str(home), "LC_ALL": "C"}
    args = []
    for capability in request.get("required_capabilities", []):
        args.extend(("--require", capability))
    _status("正在解析并校验 dotm 发布版本")
    selected = arch.run(
        ["/usr/bin/bash", work / "channel.sh", "resolve", channel, *args],
        capture=True, cwd=work,
        env=env | {"TMPDIR": str(work)},
    )
    release = arch.parse_json(selected.encode("utf-8"))
    filename = arch.release_filename(release, request)
    package = inputs / filename
    arch.download(release["url"], package)
    arch.require(arch.file_digest(package)[1] == release["sha256"],
                 "下载的 dotm 软件包 SHA-256 与发布清单不一致")
    (inputs / "dotm.json").write_bytes(arch.json_bytes(release))

    _status("正在准备并核验本地 Arch 软件包事务")
    env |= {
        "TMPDIR": str(work),
        "DOTM_ARCH_WORK_DIR": str(work),
        "DOTM_ARCH_MIRROR": mirror,
    }
    if "DOTM_ARCH_AUR_CACHE" in os.environ:
        env["DOTM_ARCH_AUR_CACHE"] = os.environ["DOTM_ARCH_AUR_CACHE"]
    arch.run(["/usr/bin/bash", work / "prepare-arch.sh", inputs, output], env=env, cwd=work)


try:
    prepare(*(Path(arg).absolute() for arg in sys.argv[1:]))
except subprocess.CalledProcessError as error:
    sys.exit(f"dotm 安装: 在线准备失败，命令 {Path(error.cmd[0]).name} "
             f"退出码为 {error.returncode}")
except (OSError, ValueError, KeyError, TypeError) as error:
    sys.exit(f"dotm 安装: 在线准备失败：{error}")
PY
)
