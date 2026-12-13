"""Run a private KVM installation guest using local role templates."""

import argparse
import json
import os
import re
import shutil
import stat
import struct
import subprocess
import sys
import time
from pathlib import Path

import lab


QEMU = "qemu-system-x86_64"
MARKER = {"pattern": "0x5a", "offset": 1048576, "length": 4096}
DISKS = {"system": "system.qcow2", "data": "data.qcow2", "live": "live.qcow2"}
SOCKETS = ("qmp.sock", "serial.sock", "vnc.sock")
SEED = """#cloud-config
ssh_pwauth: false
users:
  - name: install-lab
    shell: /bin/bash
    lock_passwd: false
    sudo: 'ALL=(root) NOPASSWD: ALL'
chpasswd:
  expire: false
  users:
    - {name: install-lab, password: install-lab, type: text}
runcmd:
  - [sh, -c, 'echo "dotm simulated installer ready" > /dev/ttyS0']
"""


def directory(path):
    if path.resolve() != path or not path.is_dir() or path.stat().st_uid != os.getuid():
        raise lab.LabError(f"missing or unsafe install lab directory: {path}")
    return path


def regular_file(path):
    try:
        metadata = path.stat()
    except FileNotFoundError as error:
        raise lab.LabError(f"missing local file: {path}") from error
    if path.resolve() != path or not stat.S_ISREG(metadata.st_mode):
        raise lab.LabError(f"expected a local regular file: {path}")
    return metadata


def local_chain(path, images):
    """Check backing paths before giving them to QEMU's protocol-aware loader."""
    chain = []
    while True:
        if not path.is_relative_to(images) or path in chain:
            raise lab.LabError(f"backing chain must use local files below {images}: {path}")
        metadata = regular_file(path)
        chain.append(path)
        with path.open("rb") as image:
            # The qcow2 header identifies the backing filename and external-data flag.
            header = image.read(104)
            if len(header) < 104:
                raise lab.LabError(f"truncated qcow2 header: {path}")
            magic, version, offset, length = struct.unpack_from(">4sIQI", header)
            if magic != b"QFI\xfb" or version not in (2, 3):
                raise lab.LabError(f"expected a qcow2 template: {path}")
            if version == 3 and struct.unpack_from(">Q", header, 72)[0] & (1 << 2):
                raise lab.LabError(f"external qcow2 data files are unsupported: {path}")
            if offset == 0:
                return chain
            if not 0 < length <= 1023 or offset + length > metadata.st_size:
                raise lab.LabError(f"invalid qcow2 backing filename range: {path}")
            image.seek(offset)
            backing = image.read(length)
            if len(backing) != length or b":" in backing or b"\0" in backing:
                raise lab.LabError(f"invalid or non-local qcow2 backing filename: {path}")
        candidate = path.parent / os.fsdecode(backing)
        path = Path(os.path.abspath(candidate))
        if candidate.resolve() != path:
            raise lab.LabError(f"symlink in qcow2 backing filename: {candidate}")


def image_info(path, active=False):
    flags = ("--force-share",) if active else ()
    return json.loads(lab.output("qemu-img", "info", *flags, "--backing-chain",
                                 "--output=json", path, stderr=subprocess.PIPE))


def templates(root, digest=False):
    images = root / "images"
    roles = images / "roles" / lab.baseline_key()
    reports = {}
    for role in lab.ROLES:
        chain = local_chain(roles / f"{role}.qcow2", images)
        info = image_info(chain[0])
        if len(info) != len(chain) or any(layer["format"] != "qcow2" for layer in info):
            raise lab.LabError(f"expected a complete qcow2 backing chain: {chain[0]}")
        if any(layer.get("dirty-flag") or layer["format-specific"]["data"].get("corrupt")
               for layer in info):
            raise lab.LabError(f"dirty or corrupt qcow2 backing chain: {chain[0]}")
        reports[role] = {"files": [str(path) for path in chain],
                         "virtual_size": info[0]["virtual-size"]}
    if digest:
        hashes = {name: lab.sha256(Path(name))
                  for name in sorted({name for entry in reports.values() for name in entry["files"]})}
        for entry in reports.values():
            entry["sha256"] = {name: hashes[name] for name in entry["files"]}
    return reports


def media(path, expected, name):
    if path is None and expected is None:
        return None
    if path is None or expected is None or not re.fullmatch(r"[a-fA-F0-9]{64}", expected):
        raise lab.LabError(f"supply both --{name} and --{name}-sha256 with a SHA-256 digest")
    path = Path(os.path.abspath(path))
    metadata = regular_file(path)
    actual = lab.sha256(path)
    if actual != expected.lower():
        raise lab.LabError(f"SHA-256 mismatch: {path}")
    return {"path": str(path), "sha256": actual, "size": metadata.st_size}


def firmware():
    code = os.environ.get("DOTM_LAB_OVMF_CODE")
    variables = os.environ.get("DOTM_LAB_OVMF_VARS")
    if bool(code) != bool(variables):
        raise lab.LabError("set DOTM_LAB_OVMF_CODE and DOTM_LAB_OVMF_VARS together")
    if not code:
        candidates = [Path(line) for line in lab.output(QEMU, "-L", "help").splitlines()]
        for directory in candidates:
            code = directory / "edk2-x86_64-code.fd"
            variables = directory / "edk2-i386-vars.fd"
            if code.is_file() and variables.is_file():
                break
        else:
            raise lab.LabError("missing local OVMF pair; set DOTM_LAB_OVMF_CODE and DOTM_LAB_OVMF_VARS")
    result = {"code": Path(code).resolve(), "vars": Path(variables).resolve()}
    for file in result.values():
        regular_file(file)
    return {key: {"path": str(file), "sha256": lab.sha256(file)} for key, file in result.items()}


def require_host():
    missing = [name for name in (QEMU, "qemu-img", "qemu-io", "xorriso", "socat")
               if not shutil.which(name)]
    if missing:
        raise lab.LabError("missing host tools: " + ", ".join(missing))
    lab.require_kvm_host()


def disk_map(path):
    return json.loads(lab.output("qemu-img", "map", "--output=json", path))


def create_disks(machine, state):
    role = state["templates"][state["role"]]
    baseline = Path(role["files"][0])
    system = machine / DISKS["system"]
    data = machine / DISKS["data"]
    lab.overlay(system, baseline)
    # Zero clusters in this overlay hide every byte of the read-only role template.
    lab.command("qemu-io", "-f", "qcow2", "-c",
                f"write -z -n 0 {role['virtual_size']}", system, stdout=subprocess.PIPE)
    extents = disk_map(system)
    if (sum(entry["length"] for entry in extents) != role["virtual_size"]
            or any(not entry["zero"] or entry["depth"] != 0 for entry in extents)):
        raise lab.LabError("system overlay did not map entirely to local zero clusters")
    lab.write_json(machine / "blank-system-map.json", extents)
    lab.command("qemu-img", "create", "-q", "-f", "qcow2", data, "4G")
    lab.command("qemu-io", "-f", "qcow2", "-c",
                f"write -P {MARKER['pattern']} {MARKER['offset']} {MARKER['length']}",
                data, stdout=subprocess.PIPE)
    if state["real_iso"] is None:
        lab.overlay(machine / DISKS["live"], baseline)
        lab.seed_disk(machine, f"dotm-install-{state['id']}-{time.time_ns()}", "install-lab", SEED)
    if state["ovmf"]:
        variables = machine / "ovmf-vars.fd"
        shutil.copyfile(state["ovmf"]["vars"]["path"], variables)
        if lab.sha256(variables) != state["ovmf"]["vars"]["sha256"]:
            raise lab.LabError("OVMF variable template changed during copying")


def system_disk(machine, state):
    if state["simulated_system"] and state["stage"] == "system":
        return machine / "preinstalled-system.qcow2"
    return machine / DISKS["system"]


def escaped(path):
    return str(path).replace(",", ",,")


def virtio(path, name, boot=False):
    index = ",bootindex=1" if boot else ""
    return ["-drive", f"file={escaped(path)},if=none,format=qcow2,id={name}",
            "-device", f"virtio-blk-pci,drive={name},serial=DOTM-{name.upper()}{index}"]


def cdrom(path, name, bus, boot=False):
    index = ",bootindex=1" if boot else ""
    return ["-drive", f"file={escaped(path)},if=none,format=raw,readonly=on,media=cdrom,id={name}",
            "-device", f"ide-cd,drive={name},bus=ide.{bus}{index}"]


def launch(machine, state):
    for socket in SOCKETS:
        (machine / socket).unlink(missing_ok=True)
    pidfile = machine / "qemu.pid"
    pidfile.unlink(missing_ok=True)
    installer = state["stage"] == "installer"
    role = lab.ROLES[state["role"]]
    args = [
        QEMU, "-machine", "q35,accel=kvm", "-cpu", "host",
        "-m", str(state["memory_mib"]), "-smp", role["cpu"],
        "-nodefaults", "-no-user-config", "-no-reboot", "-daemonize",
        "-name", f"dotm-install-{state['id']}", "-pidfile", pidfile,
        "-qmp", f"unix:{escaped(machine / 'qmp.sock')},server=on,wait=off",
        "-chardev", f"socket,id=serial,path={escaped(machine / 'serial.sock')},server=on,wait=off,"
                    f"logfile={escaped(machine / 'serial.log')},logappend=on",
        "-serial", "chardev:serial",
        "-device", "VGA", "-vnc", f"unix:{escaped(machine / 'vnc.sock')}",
        "-boot", "strict=on", "-nic", "none",
    ]
    if state["ovmf"]:
        code = state["ovmf"]["code"]
        if lab.sha256(Path(code["path"])) != code["sha256"]:
            raise lab.LabError("local OVMF code changed since run creation")
        args += ["-drive", f"file={escaped(code['path'])},if=pflash,unit=0,format=raw,readonly=on",
                 "-drive", f"file={escaped(machine / 'ovmf-vars.fd')},if=pflash,unit=1,format=raw"]
    if not state["offline"]:
        args += ["-netdev", "user,id=wan,ipv6=off", "-device", "virtio-net-pci,netdev=wan"]
    args += virtio(system_disk(machine, state), "system", boot=not installer)
    args += virtio(machine / DISKS["data"], "data")
    if installer:
        if state["real_iso"]:
            args += cdrom(state["real_iso"]["path"], "installer", 0, boot=True)
        else:
            args += virtio(machine / DISKS["live"], "live", boot=True)
            args += cdrom(machine / "seed.iso", "seed", 0)
        if state["resources_iso"]:
            args += cdrom(state["resources_iso"]["path"], "resources", 1)
    with (machine / "qemu.log").open("a") as log:
        try:
            lab.command(*args, stderr=log)
        except subprocess.CalledProcessError as error:
            raise lab.LabError(f"QEMU launch failed; see {machine / 'qemu.log'}") from error
    try:
        lab.require_kvm(machine)
    except (lab.LabError, OSError):
        lab.stop(machine)
        raise
    print(f"{state['id']}: {state['stage']} boot, serial {machine / 'serial.sock'}")


def take_snapshot(machine, state, name):
    disks = [system_disk(machine, state), machine / DISKS["data"]]
    for disk in disks:
        if any(snap["name"] == name for snap in image_info(disk)[0].get("snapshots", [])):
            raise lab.LabError(f"snapshot already exists: {name}")
    created = []
    try:
        for disk in disks:
            lab.command("qemu-img", "snapshot", "-c", name, disk)
            created.append(disk)
    except (subprocess.SubprocessError, OSError):
        for disk in created:
            lab.command("qemu-img", "snapshot", "-d", name, disk)
        raise


def collect(machine, state, root, snapshot=None):
    active = lab.running(machine)
    errors = {}
    try:
        templates_unchanged = templates(root, digest=True) == state["templates"]
    except (lab.LabError, subprocess.SubprocessError, OSError, ValueError) as error:
        templates_unchanged = False
        errors["templates"] = getattr(error, "stderr", None) or str(error)
    if snapshot:
        if active:
            raise lab.LabError("shut down the guest from its console before taking a disk snapshot")
        if not templates_unchanged:
            raise lab.LabError("local role templates changed since run creation")
        take_snapshot(machine, state, snapshot)
    disks = {}
    for name, filename in DISKS.items():
        disk = system_disk(machine, state) if name == "system" else machine / filename
        if disk.is_file() and (name == "data" or templates_unchanged):
            try:
                disks[name] = image_info(disk, active)
            except (subprocess.SubprocessError, OSError, ValueError) as error:
                errors[name] = getattr(error, "stderr", None) or str(error)
    guest = {"running": active}
    if active:
        monitor = machine / "qmp.sock"
        try:
            guest.update(kvm=lab.require_kvm(machine),
                         status=lab.qmp(monitor, "query-status"),
                         block=lab.qmp(monitor, "query-block"),
                         network_devices=lab.qmp(monitor, "query-rx-filter"))
        except (lab.LabError, OSError) as error:
            guest["running"] = lab.running(machine)
            errors["qmp"] = str(error)
    marker = {"location": MARKER, "preserved": None}
    if "data" in disks and not active:
        result = subprocess.run(
            ["qemu-io", "-r", "-f", "qcow2", "-c",
             f"read -P {MARKER['pattern']} {MARKER['offset']} {MARKER['length']}",
             machine / DISKS["data"]], capture_output=True, text=True, check=False)
        marker.update(preserved=result.returncode == 0, output=result.stdout + result.stderr)
    report = {
        "run": state["id"], "stage": state["stage"], "role": state["role"],
        "memory_mib": state["memory_mib"],
        "firmware": state["firmware"], "ovmf": state["ovmf"], "offline": state["offline"],
        "qemu": lab.output(QEMU, "--version").splitlines()[0], "guest": guest, "disks": disks,
        "real_iso": state["real_iso"], "resources_iso": state["resources_iso"],
        "simulation": ({"template_role": state["role"],
                        "preinstalled_system": state["simulated_system"] and state["stage"] == "system"}
                       if state["real_iso"] is None else None),
        "data_marker": marker, "templates": state["templates"],
        "templates_unchanged": templates_unchanged, "errors": errors,
        "serial": {"log": str(machine / "serial.log"), "socket": str(machine / "serial.sock")},
    }
    if snapshot:
        report["snapshot"] = snapshot
        lab.write_json(machine / f"snapshot-{snapshot}.json", report)
    lab.write_json(machine / "report.json", report)
    if active:
        lab.write_json(machine / f"report-{state['stage']}-running.json", report)
    print(machine / "report.json")


def options(parser):
    parser.add_argument("--firmware", choices=("bios", "uefi"), default="bios")
    parser.add_argument("--iso", type=Path, help="local installation ISO; omit for role simulation")
    parser.add_argument("--iso-sha256")
    parser.add_argument("--resources-iso", type=Path, help="additional read-only local resources ISO")
    parser.add_argument("--resources-iso-sha256")


def parse_memory_mib(value):
    digits = value.lstrip("0")
    if re.fullmatch(r"[0-9]{4,6}", digits):
        size = int(digits)
        if 1024 <= size <= 131072:
            return size
    raise argparse.ArgumentTypeError("memory must be a decimal integer from 1024 to 131072 MiB")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="command", required=True)
    check = commands.add_parser("check", help="check local role chains and requested media")
    check.add_argument("run_id", nargs="?", type=lab.parse_run_id)
    options(check)
    up = commands.add_parser("up", help="prepare and boot a fresh installation guest")
    up.add_argument("run_id", type=lab.parse_run_id)
    options(up)
    up.add_argument("--role", choices=lab.ROLES, default="b")
    up.add_argument("--memory-mib", type=parse_memory_mib, metavar="N",
                    help="guest memory in MiB (1024-131072, defaults to the role quota)")
    up.add_argument("--offline", action="store_true", help="start with no network devices")
    up.add_argument("--simulated-system", action="store_true",
                    help="use a preinstalled role overlay for the simulated disk-only boot")
    boot = commands.add_parser("boot", help="restart with only the system and data disks")
    boot.add_argument("run_id", type=lab.parse_run_id)
    network = boot.add_mutually_exclusive_group()
    network.add_argument("--offline", action="store_true", default=None)
    network.add_argument("--online", action="store_false", dest="offline")
    extract = commands.add_parser("collect", help="write disk, serial and QEMU evidence")
    extract.add_argument("run_id", type=lab.parse_run_id)
    extract.add_argument("--snapshot", type=lab.parse_run_id, metavar="NAME")
    down = commands.add_parser("down", help="stop the guest, collect and remove transient state")
    down.add_argument("run_id", type=lab.parse_run_id)
    args = parser.parse_args()

    os.umask(0o077)
    root = directory(Path(os.environ.get("DOTM_LAB_ROOT", lab.DATA)))
    runs = directory(root / "runs")
    if args.command in ("check", "up", "boot"):
        require_host()
    if args.command in ("check", "up"):
        real_iso = media(args.iso, args.iso_sha256, "iso")
        resources_iso = media(args.resources_iso, args.resources_iso_sha256, "resources-iso")
        ovmf = firmware() if args.firmware == "uefi" else None
        roles = templates(root, digest=args.command == "up")
        if args.command == "check":
            print(json.dumps({"templates": roles, "real_iso": real_iso,
                              "resources_iso": resources_iso, "ovmf": ovmf}, indent=2))
            return

    run = runs / args.run_id
    machine = run / "install"
    if args.command == "up":
        if real_iso and args.simulated_system:
            raise lab.LabError("--simulated-system requires simulation without --iso")
        run.mkdir()
        machine.mkdir()
        state = {"id": args.run_id, "role": args.role, "stage": "installer",
                 "memory_mib": args.memory_mib or int(lab.ROLES[args.role]["ram"]),
                 "firmware": args.firmware, "ovmf": ovmf, "offline": args.offline,
                 "templates": roles, "real_iso": real_iso, "resources_iso": resources_iso,
                 "simulated_system": args.simulated_system, "cleaned": False}
        with lab.locked(machine / ".lock"):
            lab.write_json(machine / "state.json", state)
            create_disks(machine, state)
            launch(machine, state)
        return

    directory(run)
    directory(machine)
    with lab.locked(machine / ".lock"):
        state = json.loads((machine / "state.json").read_text())
        state.setdefault("memory_mib", int(lab.ROLES[state["role"]]["ram"]))
        if state["cleaned"]:
            if args.command == "collect" and args.snapshot:
                raise lab.LabError("this run was cleaned; snapshots require the run disks")
            if args.command in ("collect", "down"):
                print(machine / "report.json")
                return
            raise lab.LabError("this run was cleaned; use a new run ID")
        if args.command == "collect":
            collect(machine, state, root, args.snapshot)
            return
        if args.command == "boot" and templates(root, digest=True) != state["templates"]:
            raise lab.LabError("local role templates changed since run creation")
        lab.stop(machine)
        if args.command == "boot":
            if args.offline is not None:
                state["offline"] = args.offline
            state["stage"] = "system"
            if state["simulated_system"]:
                role = state["templates"][state["role"]]
                lab.overlay(system_disk(machine, state), Path(role["files"][0]))
            lab.write_json(machine / "state.json", state)
            launch(machine, state)
            return
        collect(machine, state, root)
        for filename in (*DISKS.values(), *SOCKETS, "seed.iso", "ovmf-vars.fd", "qemu.pid",
                         "preinstalled-system.qcow2"):
            (machine / filename).unlink(missing_ok=True)
        if (machine / "seed").is_dir():
            shutil.rmtree(machine / "seed")
        state["cleaned"] = True
        lab.write_json(machine / "state.json", state)


if __name__ == "__main__":
    try:
        main()
    except (lab.LabError, subprocess.SubprocessError, OSError, ValueError) as error:
        print(f"dotm install KVM: {error}", file=sys.stderr)
        if getattr(error, "stderr", None):
            print(error.stderr, file=sys.stderr)
        sys.exit(1)
