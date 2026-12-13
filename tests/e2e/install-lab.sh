#!/usr/bin/env bash
set -euo pipefail

repo=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/../.." && pwd)
lab=$repo/scripts/kvm/install-lab.sh

# Keep the fixture root short enough for Unix-domain socket paths.
scratch=$(mktemp -d /tmp/dotm-lab.XXXXXX)
export DOTM_LAB_ROOT="$scratch/data" DOTM_LAB_FIXTURE="$scratch"
cleanup() {
    local status=$? id
    for id in simulated optical; do
        if [[ -e $DOTM_LAB_ROOT/runs/$id/install/qemu.pid ]]; then
            bash "$lab" down "$id" >/dev/null 2>&1 || true
        fi
    done
    rm -r -- "$scratch"
    exit "$status"
}
trap cleanup EXIT
mkdir -p "$scratch/bin" "$DOTM_LAB_ROOT"/{images,runs}
for command in curl wget; do
    cat > "$scratch/bin/$command" <<'BASH'
#!/usr/bin/env bash
printf '%s\n' "$0" >> "$DOTM_LAB_FIXTURE/network.log"
exit 91
BASH
done

# A local QMP and serial double records the launch arguments without booting a
# guest. qemu-img remains real and checks genuine file-backed qcow2 chains.
cat > "$scratch/bin/qemu-system-x86_64" <<'PY'
#!/usr/bin/env python3
import json
import os
from pathlib import Path
import selectors
import socket
import sys

args = sys.argv[1:]
if "--version" in args or "-version" in args:
    print("QEMU emulator version 11.0.0 (test fixture)")
    sys.exit(0)


def value(flag):
    return args[args.index(flag) + 1]


def listen(path):
    server = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
    server.bind(path)
    server.listen()
    return server


def send(stream, message):
    stream.write(json.dumps(message).encode() + b"\n")
    stream.flush()


pidfile = Path(value("-pidfile"))
qmp_path = value("-qmp").removeprefix("unix:").split(",")[0]
serial_options = dict(entry.split("=", 1) for entry in value("-chardev").split(",")[1:])
serial_path = serial_options["path"]
with Path(serial_options["logfile"]).open("a") as serial_log:
    serial_log.write("fixture console ready\n")

network_enabled = "-netdev" in args or ("-nic" in args and value("-nic") != "none")
with (Path(os.environ["DOTM_LAB_FIXTURE"]) / "qemu.jsonl").open("a") as launches:
    launches.write(json.dumps(args) + "\n")

qmp_socket = listen(qmp_path)
serial_socket = listen(serial_path)
pid = os.fork()
if pid:
    pidfile.write_text(str(pid) + "\n")
    sys.exit(0)

os.setsid()
with open(os.devnull, "r+b", buffering=0) as devnull:
    for fd in (0, 1, 2):
        os.dup2(devnull.fileno(), fd)

blocks = []
for i, arg in enumerate(args[:-1]):
    if arg == "-drive":
        drive = dict(entry.split("=", 1) for entry in args[i + 1].split(",") if "=" in entry)
        if "file" in drive:
            blocks.append({"device": drive.get("id", f"drive{i}"), "inserted": {"file": drive["file"]}})

replies = {
    "qmp_capabilities": {},
    "query-status": {"running": True, "status": "running"},
    "query-kvm": {"enabled": True, "present": True},
    "query-block": blocks,
    "query-rx-filter": [{"name": "fixture-net0"}] if network_enabled else [],
    "query-pci": [],
    "quit": {},
    "system_powerdown": {},
}

try:
    with selectors.DefaultSelector() as selector:
        selector.register(qmp_socket, selectors.EVENT_READ, "qmp")
        selector.register(serial_socket, selectors.EVENT_READ, "serial")
        running = True
        while running:
            events = selector.select(timeout=60)
            if not events:
                break
            for key, _ in events:
                connection, _ = key.fileobj.accept()
                with connection:
                    if key.data == "serial":
                        connection.sendall(b"fixture console ready\n")
                        continue
                    connection.settimeout(5)
                    with connection.makefile("rwb") as stream:
                        send(stream, {"QMP": {"version": {}, "capabilities": []}})
                        for line in stream:
                            request = json.loads(line)
                            cmd = request["execute"]
                            if cmd in replies:
                                send(stream, {"return": replies[cmd]})
                            else:
                                send(stream, {"error": {"class": "CommandNotFound", "desc": cmd}})
                            if cmd in ("quit", "system_powerdown"):
                                running = False
                                break
finally:
    for path in (qmp_path, serial_path):
        Path(path).unlink(missing_ok=True)
PY
chmod +x "$scratch/bin/"{curl,wget,qemu-system-x86_64}
export PATH=$scratch/bin:$PATH

run_lab() {
    bash "$lab" "$@"
}

expect_failure() {
    local diagnostic=$1
    shift
    if run_lab "$@" > "$scratch/stdout" 2> "$scratch/stderr"; then
        printf 'Unexpected install lab success for %s\n' "$*" >&2
        return 1
    fi
    if ! grep -Eiq -- "$diagnostic" "$scratch/stderr"; then
        cat -- "$scratch/stdout" "$scratch/stderr" >&2
        printf 'Expected failure matching %q for %s\n' "$diagnostic" "$*" >&2
        return 1
    fi
}

key=$(python3 -B -c 'import sys; sys.path.insert(0, sys.argv[1]); import lab; print(lab.baseline_key())' "$repo/scripts/kvm")
images=$DOTM_LAB_ROOT/images
roles=$images/roles/$key
mkdir -p "$roles"
qemu-img create -q -f qcow2 "$images/foundation.qcow2" 8M
qemu-img create -q -f qcow2 -F qcow2 -b "$images/foundation.qcow2" "$images/base.qcow2"
for role in a b; do
    qemu-img create -q -f qcow2 -F qcow2 -b "$images/base.qcow2" "$roles/$role.qcow2"
done
chmod a-w -- "$images/"*.qcow2 "$roles/"*.qcow2
sha256sum -- "$images/"*.qcow2 "$roles/"*.qcow2 > "$scratch/baselines.sha256"

mv -- "$images/foundation.qcow2" "$images/foundation.absent"
expect_failure 'backing|foundation\.qcow2|chain' up missing --role a
for disk in live system data; do
    [[ ! -e $DOTM_LAB_ROOT/runs/missing/install/$disk.qcow2 ]]
done
[[ ! -e $scratch/qemu.jsonl && ! -e $scratch/network.log ]]
mv -- "$images/foundation.absent" "$images/foundation.qcow2"

medium=$scratch/optical-fixture.iso
mkdir -p "$scratch/media"
printf 'synthetic optical fixture\n' > "$scratch/media/FIXTURE"
xorriso -as mkisofs -quiet -o "$medium" "$scratch/media"
expect_failure 'sha-?256|digest|checksum' up corrupt --role a \
    --iso "$medium" --iso-sha256 "$(printf '%064d' 0)"
[[ ! -e $scratch/qemu.jsonl && ! -e $scratch/network.log ]]

export DOTM_LAB_OVMF_CODE=$scratch/OVMF_CODE.fd DOTM_LAB_OVMF_VARS=$scratch/OVMF_VARS.fd
printf 'synthetic OVMF code\n' > "$DOTM_LAB_OVMF_CODE"
printf 'synthetic OVMF variables\n' > "$DOTM_LAB_OVMF_VARS"
sha256sum -- "$medium" "$DOTM_LAB_OVMF_CODE" "$DOTM_LAB_OVMF_VARS" >> "$scratch/baselines.sha256"

run_lab check
for value in 0 -1 1023 131073 1.5 nope 99999999999999999999; do
    expect_failure 'memory-mib|memory' up bad-memory --memory-mib "$value"
    [[ ! -e $DOTM_LAB_ROOT/runs/bad-memory && ! -e $scratch/qemu.jsonl ]]
done
expect_failure 'memory-mib|memory' up bad-memory --memory-mib
[[ ! -e $DOTM_LAB_ROOT/runs/bad-memory && ! -e $scratch/qemu.jsonl ]]
for limit in 1024 131072; do
    DOTM_LAB_ROOT="$scratch/absent-root" expect_failure 'directory' up memory-limit --memory-mib "$limit"
done

run_lab up simulated --role b --firmware bios --simulated-system --memory-mib 6144
run=$DOTM_LAB_ROOT/runs/simulated/install
jq -e '.memory_mib == 6144' "$run/state.json"
expect_failure 'exists|running|already|reserved' up simulated --role b
run_lab collect simulated
jq -e '
    .stage == "installer" and .guest.running and (.guest.network_devices | length) > 0
    and .real_iso == null and .simulation != null and .templates_unchanged and .memory_mib == 6144
' "$run/report.json"
sha256sum -- "$run/data.qcow2" > "$scratch/data.sha256"

run_lab boot simulated --offline
run_lab collect simulated
jq -e '
    .stage == "system" and .guest.running and .guest.network_devices == []
    and .disks.system != null and .disks.data != null and .templates_unchanged and .memory_mib == 6144
' "$run/report.json"
sha256sum --check --status "$scratch/data.sha256"
expect_failure 'running|shut down|snapshot' collect simulated --snapshot post-boot

python3 - "$scratch/qemu.jsonl" "$run/serial.sock" <<'PY'
import json
from pathlib import Path
import socket
import sys

installer, system = map(json.loads, Path(sys.argv[1]).read_text().splitlines())
for phase in (installer, system):
    assert phase[phase.index("-m") + 1] == "6144", phase
assert any("live.qcow2" in arg for arg in installer), installer
assert any("seed.iso" in arg for arg in installer), installer
assert any("/system.qcow2" in arg for arg in installer), installer
assert not any("preinstalled-system.qcow2" in arg for arg in installer), installer
assert not any("live.qcow2" in arg or ".iso" in arg for arg in system), system
assert "-netdev" not in system and "-nic" in system and system[system.index("-nic") + 1] == "none", system
assert not any("/system.qcow2" in arg for arg in system), system
for disk in ("preinstalled-system.qcow2", "data.qcow2"):
    assert any(disk in arg for arg in system), system

with socket.socket(socket.AF_UNIX) as serial:
    serial.settimeout(5)
    serial.connect(sys.argv[2])
    with serial.makefile("rb") as stream:
        assert stream.readline() == b"fixture console ready\n"
PY
grep -Fq -- 'fixture console ready' "$run/serial.log"

# Exercise the separate OVMF and local optical-medium attachments in the double.
# The synthetic assets only check launch and provenance handling.
read -r medium_digest _ < <(sha256sum -- "$medium")
run_lab up optical --role a --firmware uefi --offline --iso "$medium" --iso-sha256 "$medium_digest"
optical=$DOTM_LAB_ROOT/runs/optical/install
run_lab collect optical
jq -e '
    .stage == "installer" and .guest.running and .guest.network_devices == []
    and .real_iso != null and .simulation == null and .templates_unchanged and .memory_mib == 4096
' "$optical/report.json"
tail -n 1 "$scratch/qemu.jsonl" |
    jq -e --arg iso "$medium" --arg code "$DOTM_LAB_OVMF_CODE" --arg run "$optical/" '
        .[index("-m") + 1] == "4096"
        and any(.[]; contains($iso)) and any(.[]; contains($code))
        and any(.[]; contains("if=pflash") and contains($run))
    '

pid=$(< "$run/qemu.pid")
python3 - "$run/qmp.sock" "/proc/$pid/cmdline" <<'PY'
import json
from pathlib import Path
import socket
import sys
import time

with socket.socket(socket.AF_UNIX) as qmp:
    qmp.settimeout(5)
    qmp.connect(sys.argv[1])
    with qmp.makefile("rwb") as stream:
        assert "QMP" in json.loads(stream.readline())
        for command in ("qmp_capabilities", "system_powerdown"):
            stream.write(json.dumps({"execute": command}).encode() + b"\n")
            stream.flush()
            assert "return" in json.loads(stream.readline()), command

cmdline = Path(sys.argv[2])
deadline = time.monotonic() + 5
while cmdline.exists() and cmdline.read_bytes():
    assert time.monotonic() < deadline, "fixture VM still running"
    time.sleep(0.02)
PY
run_lab collect simulated --snapshot post-boot
jq -e '
    .snapshot == "post-boot" and .guest.running == false and .data_marker.preserved
    and any(.disks.system[0].snapshots[]; .name == "post-boot")
    and any(.disks.data[0].snapshots[]; .name == "post-boot")
' "$run/snapshot-post-boot.json"

run_lab down simulated
[[ -s $run/report.json && -s $run/serial.log ]]
for path in live.qcow2 system.qcow2 preinstalled-system.qcow2 data.qcow2 seed.iso qmp.sock serial.sock qemu.pid; do
    [[ ! -e $run/$path ]]
done
if [[ -r /proc/$pid/cmdline ]] && tr '\0' '\n' < "/proc/$pid/cmdline" | grep -Fxq -- "$run/qemu.pid"; then
    printf 'Fixture QEMU still running with PID %s\n' "$pid" >&2
    exit 1
fi
run_lab collect optical
jq -e '.guest.running' "$optical/report.json"
run_lab down optical
[[ -s $optical/report.json && -s $optical/serial.log ]]
[[ ! -e $optical/qmp.sock && ! -e $optical/qemu.pid && ! -e $optical/system.qcow2 ]]
sha256sum --check --status "$scratch/baselines.sha256"
[[ ! -e $scratch/network.log ]]
printf '%s\n' 'Install lab qcow2, QMP and serial fixture passed.'
