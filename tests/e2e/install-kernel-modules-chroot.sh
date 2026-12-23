#!/usr/bin/env bash
set -Eeuo pipefail
umask 077

# The two target trees must come from different, verified Arch kernel packages.
# Build their indices with depmod -b TREE_ROOT RELEASE before running this test.
# The disposable root needs base, sudo and dotm, with no kernel installed.
# Install the same dotm package in the Arch VM to build the input configuration.
if [[ $# != 4 || $EUID != 0 ]] || ! systemd-detect-virt --vm --quiet; then
    echo 'Run as root in a disposable Arch VM: install-kernel-modules-chroot.sh ROOT INSTALL_APPLY_SH MODULE_TREE_A MODULE_TREE_B' >&2
    exit 2
fi
root=$(realpath -e -- "$1")
[[ $root == /var/tmp/*/root && -f $root/etc/arch-release && $(stat -c %u "$root") == 0 ]]
[[ $(ruby --disable-gems -rerb -e 'puts RUBY_VERSION') == 3.4.* ]]
initiator_dotm=/usr/bin/dotm
target_dotm=$root/usr/bin/dotm
pacman -Q dotm
cmp -- "$initiator_dotm" "$target_dotm"
# shellcheck source=/dev/null
source "$(realpath -e -- "$2")"
first=$(realpath -e -- "$3")
second=$(realpath -e -- "$4")
running=$(uname -r)
release_a=${first##*/}
release_b=${second##*/}
[[ $release_a != "$release_b" && $release_a != "$running" && $release_b != "$running" ]]
for tree in "$first" "$second"; do
    [[ -s $tree/pkgbase && -s $tree/vmlinuz && -s $tree/modules.dep.bin ]]
done
[[ -s /usr/lib/modules/$running/modules.dep.bin ]]
[[ ! -e $root/usr/lib/modules/$running && ! -e $root/usr/lib/modules/$release_a && ! -e $root/usr/lib/modules/$release_b ]]
config=/etc/modules-load.d/60-dotm-system.conf
[[ ! -e $root$config ]]

work=$(mktemp -d /var/tmp/dotm-c2-evidence.XXXXXXXX)
printf 'Evidence %s\n' "$work"
trap 'printf "Kernel module check failed at line %s. Evidence %s\n" "$LINENO" "$work" >&2' ERR
mounted=false
cleanup() {
    if [[ $mounted == true ]]; then umount "$root"; fi
}
trap cleanup EXIT
printf 'Live kernel %s, first target %s (%s), second target %s (%s)\n' \
    "$running" "$release_a" "$(< "$first/pkgbase")" "$release_b" "$(< "$second/pkgbase")"
sha256sum "$initiator_dotm" "$target_dotm" "$first/modules.dep.bin" "$second/modules.dep.bin"

record() {
    local expected=$1 name=$2 status=0
    shift 2
    "$@" > "$work/$name.json" 2> "$work/$name.err" || status=$?
    printf '%s\t%s\t%s\n' "$name" "$expected" "$status" | tee -a "$work/exits.tsv"
    if [[ $status != "$expected" ]]; then
        cat "$work/$name.json" "$work/$name.err" >&2
        return 1
    fi
}

export XDG_CACHE_HOME=$work/cache XDG_CONFIG_HOME=$work/config
mkdir "$work/hosts"
cd "$work"
mount --bind "$root" "$root"
mounted=true

bundle_for() {
    local label=$1
    shift
    # Module names in this test come from accepted literal names and Arch package files.
    python - "$@" > hosts/lab.rb <<'PY'
import json
import sys
print('use_module "system/base", kernel_modules: ' + json.dumps(sys.argv[1:]))
PY
    record 0 "$label-build" "$initiator_dotm" build --json --host lab
    readarray -t built < <(python -c 'import json, sys; d=json.load(sys.stdin)["hosts"][0]; print(d["path"]); print(d["sha256"])' < "$work/$label-build.json")
    [[ ${#built[@]} == 2 ]]
}

invalid() {
    local label=$1 id=$2
    shift 2
    bundle_for "$label" "$@"
    record 1 "$label" install_apply "$root" "$id" "${built[@]}"
    grep -Fq 'file validation failed' "$work/$label.json" "$work/$label.err"
    grep -Fq "$config" "$work/$label.json" "$work/$label.err"
}

invalid no-target-kernel 11111111111111111111111111111111 dummy
[[ ! -e $root$config ]]

mkdir -p "$root/usr/lib/modules/unrelated"
cp -a "$first" "$root/usr/lib/modules/"
for name in dummy nf_tables bridge; do
    chroot "$root" modinfo --modname -F name -k "$release_a" -- "$name"
done
bundle_for lts dummy
record 0 lts install_apply "$root" 22222222222222222222222222222222 "${built[@]}"
grep -Fxq dummy "$root$config"
before=$(sha256sum "$root$config")
invalid missing-module 33333333333333333333333333333333 dotm_no_such_kernel_module
[[ $(sha256sum "$root$config") == "$before" && ! -e $root$config.bak ]]

# The directory cannot be treated as unrelated once it advertises an Arch kernel.
cp "$first/pkgbase" "$root/usr/lib/modules/unrelated/pkgbase"
invalid incomplete-kernel 44444444444444444444444444444444 nf_tables
[[ $(sha256sum "$root$config") == "$before" && ! -e $root$config.bak ]]
rm "$root/usr/lib/modules/unrelated/pkgbase"
cp -a "$second" "$root/usr/lib/modules/"
for name in dummy nf_tables bridge; do
    chroot "$root" modinfo --modname -F name -k "$release_b" -- "$name"
done

# Select a module from a verified package that is missing from the other tree.
# This proves that success requires both installed target kernels.
mapfile -t module_files < <(find "$second/kernel" -type f -name '*.ko*' -printf '%f\n' | sort)
unique=
for file in "${module_files[@]}"; do
    name=${file%%.ko*}
    name=${name//-/_}
    [[ $name =~ ^[a-zA-Z0-9_]+$ ]] || continue
    if chroot "$root" modinfo --modname -F name -k "$release_b" -- "$name" > /dev/null 2>&1 &&
        ! chroot "$root" modinfo --modname -F name -k "$release_a" -- "$name" > /dev/null 2>&1; then
        unique=$name
        break
    fi
done
[[ -n $unique ]]
printf 'Only available in %s: %s\n' "$release_b" "$unique"
invalid one-of-two 55555555555555555555555555555555 "$unique"
[[ $(sha256sum "$root$config") == "$before" && ! -e $root$config.bak ]]

bundle_for both dummy nf_tables
record 0 both install_apply "$root" 66666666666666666666666666666666 "${built[@]}"
grep -Fxq dummy "$root$config"
grep -Fxq nf_tables "$root$config"
before=$(sha256sum "$root$config")

# Apply a changed file with neither installed target tree matching the running
# kernel. Daily apply must still ask modinfo about the actual running kernel.
bundle_for ordinary bridge
python - "${built[@]}" > "$work/ordinary.frame" <<'PY'
import json
import sys
from pathlib import Path
data = Path(sys.argv[1]).read_bytes()
header = dict(frame_version=1, expect_sha256=sys.argv[2], bundle_size=len(data), delete_decisions=[])
sys.stdout.buffer.write(json.dumps(header).encode() + b"\n" + data)
PY
ordinary() {
    unshare --mount --net --propagation private -- bash -ec '
        mount -t proc -o ro,nosuid,nodev,noexec proc "$1/proc"
        mount -t tmpfs -o mode=0755,nosuid,nodev tmpfs "$1/run"
        mount --bind /dev "$1/dev"
        exec chroot "$1" /usr/bin/env -i PATH=/usr/bin HOME=/root LANG=C.UTF-8 \
            /usr/bin/dotm __target --mode apply --json
    ' bash "$root" < "$work/ordinary.frame"
}
record 1 ordinary-missing-running ordinary
grep -Fq 'file validation failed' "$work/ordinary-missing-running.json" "$work/ordinary-missing-running.err"
[[ $(sha256sum "$root$config") == "$before" ]]

cp -a "/usr/lib/modules/$running" "$root/usr/lib/modules/"
chroot "$root" modinfo --modname -F name -- bridge
record 0 ordinary-running ordinary
grep -Fxq bridge "$root$config"
printf 'C2 kernel module validation passed in install and ordinary apply\n'
