# shellcheck shell=bash

# The scenario sets root and work. A booted scenario also sets machine.
chroot_mounted=false
chroot_pid=

chroot_mount_root() {
    mount --bind "$root" "$root"
    chroot_mounted=true
}

chroot_stop_target() {
    if [[ -n $chroot_pid ]]; then
        machinectl poweroff "$machine" 2>/dev/null || kill "$chroot_pid" 2>/dev/null || true
        wait "$chroot_pid" || true
        chroot_pid=
    fi
}

chroot_cleanup() {
    chroot_stop_target
    if [[ $chroot_mounted == true ]]; then
        umount "$root"
    fi
}

chroot_start_target() {
    local log=$1
    shift
    systemd-nspawn --directory="$root" --machine="$machine" --boot --private-network \
        --link-journal=no --settings=no "$@" > "$log" 2>&1 &
    chroot_pid=$!
}

target_command() {
    nsenter --target "$leader" --mount --pid --uts --net --root --wdns=/ "$@"
}

record() {
    local expected=$1 name=$2 code=0
    shift 2
    "$@" > "$work/$name.json" 2> "$work/$name.err" || code=$?
    printf '%s\t%s\t%s\n' "$name" "$expected" "$code" >> "$work/exits.tsv"
    if [[ $expected == reject && $code -ne 0 || $expected == "$code" ]]; then
        return 0
    fi
    cat "$work/$name.json" "$work/$name.err" >&2
    printf 'Expected %s, observed %s for %s\n' "$expected" "$code" "$name" >&2
    return 1
}

read_build_info() {
    local -n result=$1
    local metadata
    metadata=$(python - "$2" <<'PY'
import json
import re
import sys
from pathlib import Path

[host] = json.loads(Path(sys.argv[1]).read_text())["hosts"]
path, sha256 = host["path"], host["sha256"]
if not path or "\n" in path or not re.fullmatch(r"[0-9a-f]{64}", sha256):
    raise SystemExit("Invalid path or digest in the build result")
print(path, sha256, sep="\n")
PY
    ) || return
    mapfile -t result <<< "$metadata"
}

write_target_frame() {
    python - "$@" <<'PY'
import json
import sys
from pathlib import Path

path, sha256, *install_id = sys.argv[1:]
data = Path(path).read_bytes()
header = dict(frame_version=1, expect_sha256=sha256, bundle_size=len(data), delete_decisions=[])
if install_id:
    [header["install_id"]] = install_id
sys.stdout.buffer.write(json.dumps(header).encode() + b"\n" + data)
PY
}
