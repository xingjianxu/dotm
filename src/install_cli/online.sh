# shellcheck shell=bash

# The caller provides two unused paths in a protected work directory after
# network setup. Keep temporary tools and build inputs separate from INSTALL_DIR.
install_prepare_online() (
    set +x
    umask 077
    if (( $# != 3 || EUID != 0 )); then
        printf '%s\n' 'dotm install: online preparation requires root and DIR WORK RESOURCES' >&2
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
        print(f"  \033[36m*\033[0m dotm install: {message}", file=sys.stderr, flush=True)
    else:
        print(f"  * dotm install: {message}", file=sys.stderr, flush=True)


def load_resources(path):
    spec = importlib.util.spec_from_file_location("dotm_resources", path)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def prepare_verifier(arch, bootstrap, default_mirror):
    bootstrap.mkdir()
    root = bootstrap / "root"
    root.mkdir()
    with arch.key_home(bootstrap / "official", official=True) as keys:
        official = arch.Official(bootstrap, keys, default_mirror=default_mirror)
        packages = official.archives(["github-cli"])
        for package in packages:
            actual = arch.package_info(package["archive"])
            arch.require(all(actual[key] == package[key] for key in ("name", "version", "arch")),
                         "Arch verifier package differs from mirror metadata")
        arch.require(any(package["name"] == "github-cli" for package in packages),
                     "Arch mirror lacks github-cli")
        conf = arch.local_conf(bootstrap / "install.conf", keys)
        archives = [package["archive"] for package in packages]
        arch.install_transaction(root, archives, conf, simulate=True)
        # Stage the verified files without executing their hooks or scriptlets
        # in this small root. The blank database transaction checks dependencies.
        for archive in archives:
            arch.run(["bsdtar", "-xf", archive, "-C", root, "--no-same-owner",
                      "--exclude", ".BUILDINFO", "--exclude", ".MTREE",
                      "--exclude", ".PKGINFO", "--exclude", ".INSTALL",
                      "--exclude", ".CHANGELOG"], offline=True, umask=0o022)

    # The verifier chroot shares the LiveCD network. Provide only the public TLS
    # trust store and the resolver configuration it needs for GitHub requests.
    (root / "attest").mkdir()
    (root / "etc/ssl/certs").mkdir(parents=True, exist_ok=True)
    for name in ("resolv.conf", "hosts", "ssl/certs/ca-certificates.crt"):
        destination = root / "etc" / name
        destination.unlink(missing_ok=True)
        shutil.copyfile(Path("/etc") / name, destination)
    (root / "dev/null").touch(mode=0o600)
    (bootstrap / "bin").mkdir()
    wrapper = bootstrap / "bin/gh"
    wrapper.write_text(
        """#!/usr/bin/bash
exec /usr/bin/unshare --mount --propagation private -- /usr/bin/bash -ec '
    /usr/bin/mount --bind /dev/null "$DOTM_ONLINE_VERIFIER_ROOT/dev/null"
    exec /usr/bin/env HOME=/attest GH_CONFIG_DIR=/attest/gh GODEBUG=netdns=go \
        /usr/bin/chroot "$DOTM_ONLINE_VERIFIER_ROOT" /usr/bin/gh "$@"
' dotm-gh "$@"
""",
        encoding="ascii",
    )
    wrapper.chmod(0o700)
    return root, official.mirror


def prepare(source, work, output):
    if (work.parent != output.parent or work == output
            or os.path.lexists(work) or os.path.lexists(output)):
        raise ValueError("online preparation needs unused sibling work and output directories")
    work.mkdir(mode=0o700)
    for name in ("resources.py", "prepare-arch.sh", "channel.sh"):
        shutil.copyfile(source / name, work / name)
    inputs = work / "inputs"
    inputs.mkdir()
    shutil.copyfile(source / "requirements.json", inputs / "requirements.json")
    arch = load_resources(work / "resources.py")
    arch.root_arch("pacman", "pacman-key", "gpg", "gpgconf", "bsdtar", "unshare",
                   "curl", "jq", "chroot", "mount")
    install = arch.parse_json(arch.read_file(source / "install.json"))
    default_mirror = install.get("arch_mirror")
    request = arch.requirements(inputs)
    channel = request.get("dotm_channel", "latest")

    _status("preparing the Arch-signed release verifier")
    bootstrap = work / "verifier"
    root, mirror = prepare_verifier(arch, bootstrap, default_mirror)
    home = work / "home"
    home.mkdir()
    env = {"PATH": "/usr/bin:/bin", "HOME": str(home), "LC_ALL": "C"}
    args = []
    for capability in request.get("required_capabilities", []):
        args.extend(("--require", capability))
    # Relative scratch paths from channel.sh are valid both here and inside
    # gh's chroot. Resolving the channel once also pins its exact asset URL.
    _status("verifying the dotm release")
    selected = arch.run(
        ["/usr/bin/bash", work / "channel.sh", "resolve", channel, *args],
        capture=True, cwd=root,
        env=env | {
            "PATH": f"{bootstrap / 'bin'}:/usr/bin:/bin",
            "TMPDIR": "attest",
            "DOTM_ONLINE_VERIFIER_ROOT": str(root),
            "GH_PROMPT_DISABLED": "1",
        },
    )
    release = arch.parse_json(selected.encode("utf-8"))
    filename = arch.release_filename(release, request)
    package = inputs / filename
    arch.download(release["url"], package)
    arch.require(arch.file_digest(package)[1] == release["sha256"],
                 "downloaded dotm package SHA-256 differs from attested release")
    (inputs / "dotm.json").write_bytes(arch.json_bytes(release))
    shutil.rmtree(bootstrap)

    _status("preparing and checking the local Arch transaction")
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
    sys.exit(f"dotm install: online preparation failed in {Path(error.cmd[0]).name} "
             f"(exit {error.returncode})")
except (OSError, ValueError, KeyError, TypeError) as error:
    sys.exit(f"dotm install: online preparation failed: {error}")
PY
)
