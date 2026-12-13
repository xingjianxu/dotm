#!/usr/bin/env bash
set -euo pipefail
umask 077

here=$(cd -- "$(dirname -- "$0")" && pwd)
module=$here/../../src/install_cli
source "$module/resources.sh"
fixture=$here/install-resources/fixture.py
if [[ ${1:-} == --native-btrfs ]]; then
    if [[ $# != 4 || $EUID != 0 || $(uname -m) != x86_64 || ! -e /etc/arch-release ]] ||
        ! systemd-detect-virt --vm --quiet; then
        printf 'Run as root in an isolated x86_64 Arch VM: %s --native-btrfs REQUIREMENTS_DIR ARCHIVE MANIFEST_SHA256\n' "$0" >&2
        exit 2
    fi
    exec unshare --mount --net --propagation private bash "$here/install-resources/btrfs.sh" \
        "$module" "$here/../../src/disk_cli" "$2" "$3" "$4"
fi
if [[ $# == 2 && $1 == --native ]]; then
    [[ $(uname -m) == x86_64 && -e /etc/arch-release ]] || {
        printf 'Native acceptance requires an isolated x86_64 Arch guest.\n' >&2
        exit 2
    }
    if (( EUID == 0 )); then
        exec unshare --mount --propagation private bash "$0" --native-isolated "$2"
    fi
fi
if [[ ${1:-} == --native || ${1:-} == --native-isolated ]]; then
    work=$(mktemp -d -p /var/tmp)
else
    work=$(mktemp -d)
fi
cleanup() {
    if mountpoint -q "$work/root"; then
        umount "$work/root"
    fi
    rm -rf -- "$work"
}
trap cleanup EXIT

runs() {
    local name=$1 expected=$2 status=0
    shift 2
    "$@" > "$work/$name.out" 2> "$work/$name.err" || status=$?
    if [[ $expected == success && $status != 0 || $expected == rejection && $status == 0 ]]; then
        cat "$work/$name.out" "$work/$name.err" >&2
        printf '%s: expected %s, got status %s\n' "$name" "$expected" "$status" >&2
        exit 1
    fi
    printf '%s: %s (%s)\n' "$name" "$expected" "$status"
}

archive_cases() {
    local resources=$work/resources requirements=$work/requirements archive=$work/resources.tar.zst
    local expected actual case output
    python3 "$fixture" fixture "$work"
    read -r expected _ < <(sha256sum "$resources/manifest.json")
    runs check success resources_check "$resources" "$requirements"
    actual=$(cat "$work/check.out")
    [[ $actual == "$expected" ]]
    runs pack success resources_pack "$resources" "$archive"
    [[ $(cat "$work/pack.out") == "$expected" ]]
    runs existing-archive rejection resources_pack "$resources" "$archive"
    runs unpack success resources_unpack "$archive" "$expected" "$requirements" "$work/restored"
    [[ $(cat "$work/unpack.out") == "$expected" ]]
    diff -r -- "$resources" "$work/restored"
    runs existing-output rejection resources_unpack "$archive" "$expected" "$requirements" "$work/restored"
    diff -r -- "$resources" "$work/restored"

    mkdir "$work/wrong-requirements"
    sed 's/"lab"/"other"/' "$requirements/requirements.json" > "$work/wrong-requirements/requirements.json"
    runs requirements-mismatch rejection resources_check "$resources" "$work/wrong-requirements"
    runs archive-requirements-mismatch rejection resources_unpack "$archive" "$expected" \
        "$work/wrong-requirements" "$work/wrong-output"
    [[ ! -e $work/wrong-output ]]
    runs digest-mismatch rejection resources_unpack "$archive" "${expected//?/0}" "$requirements" "$work/wrong-digest"
    [[ ! -e $work/wrong-digest ]]

    cp -R -- "$resources" "$work/broken-signature"
    printf '\n' >> "$work/broken-signature/packages/base-3-1-any.pkg.tar.zst.sig"
    runs signature-file-mismatch rejection resources_check "$work/broken-signature" "$requirements"
    cp -R -- "$resources" "$work/extra-file"
    touch "$work/extra-file/unindexed"
    runs extra-resource rejection resources_check "$work/extra-file" "$requirements"

    for case in traversal absolute symlink hardlink duplicate digest; do
        output=$work/output-$case
        python3 "$fixture" archive "$resources" "$case" | zstd -q -c > "$work/$case.tar.zst"
        runs "archive-$case" rejection resources_unpack "$work/$case.tar.zst" "$expected" "$requirements" "$output"
        [[ ! -e $output && ! -L $output && ! -e $work/outside && ! -L $work/outside ]]
    done
    head -c 20 -- "$archive" > "$work/truncated.tar.zst"
    runs archive-truncated rejection resources_unpack "$work/truncated.tar.zst" "$expected" "$requirements" "$work/truncated"
    [[ ! -e $work/truncated ]]

    local incomplete=$work/incomplete-closure
    mkdir "$incomplete"
    python3 "$fixture" fixture "$incomplete" --without-glibc
    cmp "$requirements/requirements.json" "$incomplete/requirements/requirements.json"
    runs missing-glibc rejection resources_check "$incomplete/resources" "$incomplete/requirements"
    grep -Fx 'dotm resources: base transaction is incomplete (missing packages: glibc)' \
        "$work/missing-glibc.err"
}

native_cases() {
    local requirements=$1 resources=$work/resolved root=$work/root hook
    runs prepare success bash "$module/prepare-arch.sh" "$requirements" "$resources"
    runs native-check success resources_check "$resources" "$requirements"
    runs preflight success offline resources_preflight "$resources" "$requirements"
    cp -R -- "$resources" "$work/forged-signature"
    python3 "$fixture" forge-signature "$work/forged-signature"
    runs native-forged-hashes success resources_check "$work/forged-signature" "$requirements"
    runs native-forged-signature rejection offline resources_preflight "$work/forged-signature" "$requirements"
    grep -Eiq 'bad signature|signature .* (invalid|failed)|signature verification|signature could not be verified' \
        "$work/native-forged-signature.err"
    mkdir "$root"
    truncate -s 8G "$work/root.img"
    mkfs.ext4 -q -F "$work/root.img"
    mount -o loop "$work/root.img" "$root"
    mkdir -p "$root/etc/pacman.d/hooks"
    for hook in 60-mkinitcpio-remove.hook 90-mkinitcpio-install.hook; do
        ln -s /dev/null "$root/etc/pacman.d/hooks/$hook"
    done
    runs install success offline resources_install "$resources" "$requirements" "$root"
    pacman --root "$root" -Q base archlinux-keyring dotm
    python3 - "$resources/manifest.json" "$root" "$requirements/requirements.json" <<'PY'
import json
from pathlib import Path
import stat
import subprocess
import sys

manifest = json.loads(Path(sys.argv[1]).read_bytes())
requirements = json.loads(Path(sys.argv[3]).read_bytes())
pacman = ["pacman", "--root", sys.argv[2]]
installed = subprocess.check_output(pacman + ["-Q"], text=True)
packages = {package["name"]: package for package in manifest["packages"]}
root = Path(sys.argv[2])
assert stat.S_IMODE(root.stat().st_mode) == 0o555
for directory in ("etc", "etc/pacman.d", "etc/pacman.d/hooks", "var", "dev"):
    mode = stat.S_IMODE((root / directory).stat().st_mode)
    assert mode == 0o755, (directory, oct(mode))
assert dict(row.split() for row in installed.splitlines()) == {
    name: package["version"] for name, package in packages.items()
}
assert {"dotm", "base", "archlinux-keyring", "glibc"} <= packages.keys()
for name in requirements["aur"]:
    assert packages[name]["origin"] == "aur", packages[name]
    assert packages[name]["commit"] and packages[name]["build_lock"], packages[name]
if "hello" in requirements["aur"]:
    subprocess.run(["unshare", "--net", "chroot", sys.argv[2], "/usr/bin/hello"], check=True)
for name in requirements["packages"]:
    if name == "xorg-fonts":
        assert subprocess.check_output(pacman + ["-Qg", name], text=True).strip()
    else:
        subprocess.run(pacman + ["-T", name], check=True)
if requirements["rust"]:
    assert manifest["rust"], "no Rust artifacts were staged"
    null = Path(sys.argv[2]) / "dev/null"
    if not null.exists():
        subprocess.run(["mknod", "-m", "666", null, "c", "1", "3"], check=True)
for item in manifest["rust"]:
    target = Path(sys.argv[2]) / "var/lib/dotm-install-resources" / item["file"]
    assert target.is_file(), target
for request in requirements["rust"]:
    for name, toolchain in request["toolchains"].items():
        rustup = ["unshare", "--net", "--pid", "--fork", f"--mount-proc={sys.argv[2]}/proc",
                  "chroot", sys.argv[2], "/usr/bin/env",
                  f"RUSTUP_DIST_SERVER=file:///var/lib/dotm-install-resources/rust/{request['mirror']}",
                  f"RUSTUP_HOME=/tmp/dotm-rust-e2e-{request['mirror']}", "/usr/bin/rustup"]
        install = ["toolchain", "install", name, "--profile", toolchain["profile"], "--no-self-update"]
        for component in toolchain["components"]:
            install.extend(["--component", component])
        for target in toolchain["targets"]:
            install.extend(["--target", target])
        subprocess.run(rustup + install, check=True)
        subprocess.run(rustup + ["run", name, "rustc", "--version"], check=True)
PY
}

native_sudo_cases() {
    local requirements=$1 resources=$work/resolved archive=$work/resources.tar.zst expected
    runs native-sudo-prepare success bash "$module/prepare-arch.sh" "$requirements" "$resources" </dev/null
    runs native-sudo-check success resources_check "$resources" "$requirements"
    read -r expected _ < <(sha256sum "$resources/manifest.json")
    [[ $(cat "$work/native-sudo-check.out") == "$expected" ]]
    [[ $(stat -c '%u:%a' "$resources") == "$EUID:700" ]]
    [[ -z $(find "$resources" ! -uid "$EUID" -print -quit) ]]
    runs native-sudo-pack success resources_pack "$resources" "$archive"
    [[ $(cat "$work/native-sudo-pack.out") == "$expected" ]]
    runs native-sudo-unpack success resources_unpack "$archive" "$expected" "$requirements" "$work/restored"
    [[ $(cat "$work/native-sudo-unpack.out") == "$expected" ]]
    diff -qr -- "$resources" "$work/restored"
}

offline() {
    unshare --net bash -eu -c 'source "$1"; shift; "$@"' resource-test "$module/resources.sh" "$@"
}

case $# in
    0)
        archive_cases
        python3 -I -B "$here/install-resources/aur-provider.py" "$module/resources.py" "$work"
        ;;
    2)
        case $1 in
            --native) native_sudo_cases "$2" ;;
            --native-isolated) native_cases "$2" ;;
            *) exit 2 ;;
        esac
        ;;
    *) printf 'Usage: %s [--native REQUIREMENTS_DIR | --native-btrfs REQUIREMENTS_DIR ARCHIVE MANIFEST_SHA256]\n' "$0" >&2; exit 2 ;;
esac
