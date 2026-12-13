"""Manage private QEMU test machines and their qcow2 overlays."""

import argparse
import fcntl
import hashlib
import ipaddress
import json
import os
import re
import shlex
import shutil
import signal
import socket
import subprocess
import sys
import tempfile
import time
from contextlib import contextmanager
from pathlib import Path
from string import Template

SOURCE = Path(__file__).resolve().parent
DATA = Path("/data/dotm")
RUNS = DATA / "runs"
IMAGES = DATA / "images"
CACHE = DATA / "cache"
ROLES = {
    "a": {"name": "dotm-control", "cpu": "4", "ram": "4096", "disk": "32G",
          "home": "/home/alice", "address": 10},
    "b": {"name": "dotm-target", "cpu": "2", "ram": "2048", "disk": "16G",
          "home": "/srv/home/alice", "address": 11},
}
LOCK = json.loads((SOURCE / "image.lock.json").read_text())


class LabError(Exception):
    pass


def command(*args, **kwargs):
    return subprocess.run(args, check=True, text=True, **kwargs)


def output(*args, **kwargs):
    return command(*args, stdout=subprocess.PIPE, **kwargs).stdout.strip()


def write_json(path, value):
    temporary = path.with_suffix(".tmp")
    temporary.write_text(json.dumps(value, indent=2) + "\n")
    temporary.replace(path)


def prepare_data():
    for directory in (DATA, RUNS, IMAGES, CACHE):
        try:
            directory.mkdir(parents=True, exist_ok=True)
            if directory.resolve() != directory:
                raise LabError(f"data directory must not be a symlink: {directory}")
            with tempfile.TemporaryFile(dir=directory):
                pass
        except OSError as error:
            raise LabError(f"data directory is not writable: {directory}: {error}") from error


def require_tools():
    required = ("qemu-system-x86_64", "qemu-img", "xorriso", "curl", "gpg",
                "ssh", "ssh-keygen", "socat")
    missing = [tool for tool in required if not shutil.which(tool)]
    if missing:
        raise LabError("missing host tools: " + ", ".join(missing))
    require_kvm_host()


def require_kvm_host():
    if sys.platform != "linux" or os.uname().machine != "x86_64":
        raise LabError("an x86_64 Linux KVM host is required")
    try:
        with open("/dev/kvm", "r+b"):
            pass
    except OSError as error:
        raise LabError(f"cannot open /dev/kvm as uid {os.getuid()}: {error}") from error


@contextmanager
def locked(path):
    with path.open("a") as handle:
        fcntl.flock(handle, fcntl.LOCK_EX)
        yield


def render(name, **values):
    return Template((SOURCE / name).read_text()).substitute(values)


@contextmanager
def staged_file(path):
    temporary = path.with_name(path.name + ".partial")
    temporary.unlink(missing_ok=True)
    try:
        yield temporary
        temporary.replace(path)
    finally:
        temporary.unlink(missing_ok=True)


def fetch(url, path):
    with staged_file(path) as temporary:
        command("curl", "--fail", "--silent", "--show-error", "--location", "--retry", "3",
                "--output", temporary, url)


def sha256(path):
    with path.open("rb") as handle:
        return hashlib.file_digest(handle, "sha256").hexdigest()


def get_image():
    downloads = IMAGES / "downloads"
    downloads.mkdir(exist_ok=True)
    image = downloads / LOCK["filename"]
    checksum = downloads / (image.name + ".SHA256")
    signature = downloads / (checksum.name + ".sig")
    key = downloads / "arch-boxes.asc"
    for path, url in (
        (checksum, LOCK["url"] + ".SHA256"),
        (signature, LOCK["url"] + ".SHA256.sig"),
        (key, LOCK["key_url"]),
    ):
        if not path.is_file():
            fetch(url, path)
    with tempfile.TemporaryDirectory(prefix="arch-key-", dir=CACHE) as keyring:
        gpg = ("gpg", "--no-options", "--batch", "--homedir", keyring)
        command(*gpg, "--import", key, stderr=subprocess.PIPE)
        verified = output(*gpg, "--status-fd", "1", "--verify", signature, checksum,
                          stderr=subprocess.PIPE)
    expected = f"[GNUPG:] VALIDSIG {LOCK['checksum_signer']} "
    if not any(line.startswith(expected) and line.endswith(" " + LOCK["primary_key"])
               for line in verified.splitlines()):
        raise LabError("Arch checksum signature does not match the locked signing key")
    if checksum.read_text().split() != [LOCK["sha256"], image.name]:
        raise LabError("Arch signed checksum does not match image.lock.json")
    if not image.is_file():
        fetch(LOCK["url"], image)
    if sha256(image) != LOCK["sha256"]:
        raise LabError(f"checksum mismatch: {image}; inspect or remove the cached file")
    image.chmod(0o444)
    return image


def qmp(path, execute, arguments=None):
    with socket.socket(socket.AF_UNIX) as client:
        client.settimeout(5)
        client.connect(str(path))
        with client.makefile("rwb") as stream:
            def read():
                line = stream.readline()
                if not line:
                    raise LabError(f"QMP connection closed: {path}")
                return json.loads(line)

            def request(name, parameters=None):
                message = {"execute": name}
                if parameters is not None:
                    message["arguments"] = parameters
                stream.write(json.dumps(message).encode() + b"\n")
                stream.flush()
                while True:
                    reply = read()
                    if "return" in reply:
                        return reply["return"]
                    if "error" in reply:
                        raise LabError(f"QMP {name}: {reply['error']}")

            read()
            request("qmp_capabilities")
            return request(execute, arguments)


def process_matches(pidfile, pid):
    try:
        arguments = (Path("/proc") / str(pid) / "cmdline").read_bytes().split(b"\0")
        return os.fsencode(pidfile) in arguments
    except (FileNotFoundError, ProcessLookupError):
        return False


def running_pid(machine):
    pidfile = machine / "qemu.pid"
    try:
        pid = int(pidfile.read_text())
    except FileNotFoundError:
        return None
    return pid if process_matches(pidfile, pid) else None


def running(machine):
    return running_pid(machine) is not None


def wait_until(predicate, description, seconds=180):
    deadline = time.monotonic() + seconds
    while not predicate():
        if time.monotonic() >= deadline:
            raise LabError(f"timed out waiting for {description}")
        time.sleep(1)


def require_kvm(machine):
    result = qmp(machine / "qmp.sock", "query-kvm")
    if not (result["enabled"] and result["present"]):
        raise LabError(f"KVM is unavailable in {machine}")
    return result


def start_qemu(machine, role=None, disk=None, seed=None, lan=None, macs=None, desktop=False):
    if running(machine):
        return require_kvm(machine)
    for name in ("qmp.sock", "ssh.sock", "vnc.sock"):
        (machine / name).unlink(missing_ok=True)
    name = f"{machine.parents[1].name}-{role}" if role else machine.name
    args = [
        "qemu-system-x86_64", "-machine", "q35,accel=kvm", "-cpu", "host",
        "-m", ROLES[role]["ram"] if role else "128",
        "-smp", ROLES[role]["cpu"] if role else "1",
        "-display", "none", "-nodefaults", "-no-user-config", "-daemonize",
        "-name", name, "-pidfile", machine / "qemu.pid",
        "-qmp", f"unix:{machine / 'qmp.sock'},server=on,wait=off",
        "-netdev", f"user,id=wan,ipv6=off,hostfwd=unix:{machine / 'ssh.sock'}-:22",
        "-device", f"virtio-net-pci,netdev=wan,mac={macs[0] if macs else '52:54:00:00:00:01'}",
    ]
    if desktop:
        args += ["-device", "VGA", "-device", "qemu-xhci", "-device", "usb-tablet",
                 "-vnc", f"unix:{machine / 'vnc.sock'}"]
    if disk:
        args += [
            "-drive", f"file={disk},if=virtio,format=qcow2",
            "-drive", f"file={seed},if=ide,media=cdrom,format=raw,readonly=on",
            "-boot", "order=c",
            "-chardev", f"file,id=log,path={machine / 'serial.log'},append=on",
            "-serial", "chardev:log",
        ]
    if lan:
        if role == "a":
            lan.unlink(missing_ok=True)
        endpoint = "server=on" if role == "a" else "server=off,reconnect-ms=1000"
        args += ["-netdev", f"stream,id=lab,addr.type=unix,addr.path={lan},{endpoint}"]
    elif macs:
        args += ["-netdev", "user,id=lab,restrict=on,ipv6=off"]
    if macs:
        args += ["-device", f"virtio-net-pci,netdev=lab,mac={macs[1]}"]
    if not disk:
        args.append("-S")
    with (machine / "qemu.log").open("a") as log:
        result = subprocess.run(args, check=False, stderr=log, text=True)
    if result.returncode:
        details = (machine / "qemu.log").read_text().splitlines()[-5:]
        raise LabError(f"QEMU launch failed for {name}: {'; '.join(details)}")
    return require_kvm(machine)


def stop(machine):
    pid = running_pid(machine)
    if pid is None:
        return
    def exited():
        return not process_matches(machine / "qemu.pid", pid)
    try:
        qmp(machine / "qmp.sock", "system_powerdown")
        wait_until(exited, f"{machine.name} shutdown", seconds=30)
        return
    except (LabError, OSError) as error:
        if exited():
            return
        print(f"QMP shutdown of {machine} failed ({error}). Stopping the verified QEMU process.",
              file=sys.stderr)

    # A pidfd prevents signalling an unrelated process after PID reuse.
    try:
        process = os.pidfd_open(pid)
    except ProcessLookupError:
        return
    try:
        if not exited():
            signal.pidfd_send_signal(process, signal.SIGTERM)
    except ProcessLookupError:
        return
    finally:
        os.close(process)
    wait_until(exited, f"{machine.name} QEMU exit", seconds=10)


def host_check():
    with tempfile.TemporaryDirectory(prefix="kvm-check-", dir=RUNS) as name:
        machine = Path(name)
        try:
            kvm = start_qemu(machine)
        finally:
            pid = running_pid(machine)
            if pid is not None:
                qmp(machine / "qmp.sock", "quit")
                wait_until(lambda: not process_matches(machine / "qemu.pid", pid),
                           "KVM probe exit", seconds=10)
        assert kvm["enabled"]
    print(output("qemu-system-x86_64", "--version").splitlines()[0])
    print(output("qemu-img", "--version").splitlines()[0])
    print("KVM enabled; Unix SSH forwarding available; data directory writable")


def make_key(path):
    if not path.is_file():
        with tempfile.TemporaryDirectory(prefix="key-", dir=path.parent) as directory:
            generated = Path(directory) / path.name
            command("ssh-keygen", "-q", "-t", "ed25519", "-N", "", "-f", generated)
            generated.replace(path)
    public_key = output("ssh-keygen", "-y", "-f", path, stdin=subprocess.DEVNULL)
    with staged_file(path.with_suffix(".pub")) as temporary:
        temporary.write_text(public_key + "\n")
    return public_key


def seed_disk(machine, instance, hostname, cloud_data, network=None):
    seed = machine / "seed.iso"
    data = machine / "seed"
    data.mkdir(exist_ok=True)
    (data / "meta-data").write_text(f"instance-id: {instance}\nlocal-hostname: {hostname}\n")
    (data / "user-data").write_text(cloud_data)
    if network is not None:
        (data / "network-config").write_text(network)
    with staged_file(seed) as temporary:
        command("xorriso", "-as", "mkisofs", "-quiet", "-volid", "cidata",
                "-joliet", "-rock", "-output", temporary, data, stderr=subprocess.PIPE)
        temporary.chmod(0o400)
    return seed


def host_ssh_options(machine, alias, identity, known_hosts, user):
    return (
        "HostName localhost",
        f"User {user}",
        f"IdentityFile {identity}",
        f"UserKnownHostsFile {known_hosts}",
        f"HostKeyAlias {alias}",
        f"ProxyCommand socat STDIO UNIX-CONNECT:{machine / 'ssh.sock'}",
        "IdentitiesOnly yes",
        "BatchMode yes",
        "StrictHostKeyChecking accept-new",  # The proxy uses a private Unix socket.
        "ConnectTimeout 5",
    )


def ssh_config(path, entries):
    config = []
    for host, options in entries.items():
        config += ["Host " + host] + ["    " + option for option in options]
    path.write_text("\n".join(config) + "\n")


def ssh(config, alias, *args, check=False, **kwargs):
    return subprocess.run(["ssh", "-F", config, alias, *args], check=check, text=True, **kwargs)


def wait_ssh(config, alias, log):
    with log.open("a") as handle:
        wait_until(lambda: ssh(config, alias, "true", stdout=handle, stderr=handle,
                               timeout=15).returncode == 0, f"SSH for {alias} (see {log})")
    with log.open("a") as handle:
        result = ssh(config, alias, "cloud-init status --wait --long",
                     stdout=handle, stderr=handle, timeout=300)
    if result.returncode:
        raise LabError(f"cloud-init failed for {alias}; see {log}")


def overlay(path, backing, size=None):
    if not path.exists():
        with staged_file(path) as temporary:
            args = ["qemu-img", "create", "-q", "-f", "qcow2", "-F", "qcow2",
                    "-b", backing, temporary]
            if size:
                args.append(size)
            command(*args, stderr=subprocess.PIPE)


def build_role(run, image, role, baseline):
    machine = run / "bootstrap" / role
    machine.mkdir(parents=True, exist_ok=True)
    if running(machine):
        raise LabError(f"previous provisioning is still running: {machine}")
    identity = machine / "admin"
    admin_key = make_key(identity)
    instance = f"dotm-bootstrap-{role}-{time.time_ns()}"
    attempt = machine / instance
    attempt.mkdir()
    disk = attempt / "disk.qcow2"
    overlay(disk, image, ROLES[role]["disk"])
    seed = seed_disk(attempt, instance, ROLES[role]["name"],
                     render("bootstrap.yaml", admin_key=admin_key))
    config = attempt / "ssh_config"
    ssh_config(config, {"bootstrap": host_ssh_options(
        machine, instance, identity, attempt / "known_hosts", "root")})
    start_qemu(machine, role, disk, seed)
    try:
        log = attempt / "provision.log"
        wait_ssh(config, "bootstrap", log)
        provision = shlex.join(["bash", "-s", "--", role, LOCK["archive_server"]])
        with log.open("a") as handle:
            result = ssh(config, "bootstrap", provision, input=(SOURCE / "provision.sh").read_text(),
                         stdout=handle, stderr=handle, timeout=1200)
        if (result.returncode not in (0, 255)
                or "dotm lab provisioning complete" not in log.read_text().splitlines()):
            raise LabError(f"role {role} provisioning failed; see {log}")
        wait_until(lambda: not running(machine), f"role {role} to shut itself down", seconds=30)
        disk.chmod(0o444)
        disk.replace(baseline)
    except (LabError, OSError, subprocess.SubprocessError):
        print(f"Role {role} provisioning stopped. Logs and disk: {attempt}", file=sys.stderr)
        raise


def baseline_key():
    digest = hashlib.sha256()
    digest.update(json.dumps(ROLES, sort_keys=True).encode())
    for name in ("image.lock.json", "bootstrap.yaml", "provision.sh"):
        digest.update((SOURCE / name).read_bytes())
    return digest.hexdigest()


def roles_for(run, roles):
    directory = IMAGES / "roles" / baseline_key()
    with locked(IMAGES / ".build.lock"):
        directory.mkdir(parents=True, exist_ok=True)
        if any(not (directory / f"{role}.qcow2").is_file() for role in roles):
            image = get_image()
            for role in roles:
                baseline = directory / f"{role}.qcow2"
                if not baseline.is_file():
                    build_role(run, image, role, baseline)
    return directory


def role_ip(state, role):
    return str(ipaddress.IPv4Network(state["subnet"]).network_address + ROLES[role]["address"])


def allocate_network(requested):
    existing = {json.loads(path.read_text())["subnet"] for path in RUNS.glob("*/run.json")}
    if requested:
        if requested in existing:
            raise LabError(f"lab subnet already allocated: {requested}")
        return requested
    for third_octet in range(193, 256):
        subnet = f"192.168.{third_octet}.0/24"
        if subnet not in existing:
            return subnet
    raise LabError("all default lab subnets are allocated; choose an unused private /24 with --subnet")


def machine_config(run, roles, subnet, desktop=None):
    path = run / "run.json"
    with locked(RUNS / ".subnets.lock"):
        if path.exists():
            state = json.loads(path.read_text())
            if subnet and subnet != state["subnet"]:
                raise LabError(f"run already uses {state['subnet']}")
            if desktop and desktop != state.get("desktop"):
                raise LabError("run already exists with a different desktop role")
            if roles and roles != state["roles"]:
                raise LabError(f"run already uses roles {', '.join(state['roles'])}")
        else:
            if desktop and desktop not in (roles or ["a", "b"]):
                raise LabError("desktop role must be present in the run")
            state = {
                "run_id": run.name,
                "roles": roles or ["a", "b"],
                "subnet": allocate_network(subnet),
                "image": LOCK,
                "baseline": baseline_key(),
            }
            if desktop:
                state["desktop"] = desktop
            write_json(path, state)
    return state


def role_macs(subnet, role):
    prefix = ipaddress.IPv4Network(subnet).network_address.packed[:3].hex(":")
    end = "0a" if role == "a" else "0b"
    return (f"52:{prefix}:01:{end}", f"52:{prefix}:02:{end}")


def guest_options(name, state, role):
    return (
        f"HostName {role_ip(state, role)}",
        "User runner",
        "IdentityFile ~/.ssh/dotm-lab",
        "UserKnownHostsFile ~/.ssh/dotm-lab-known_hosts",
        f"HostKeyAlias {name}",
        "IdentitiesOnly yes",
        "BatchMode yes",
        "StrictHostKeyChecking yes",
        "ConnectTimeout 5",
    )


def set_up_guest_ssh(current, state):
    config = current / "ssh_config"
    ssh_dir = current / "guest-ssh"
    ssh_dir.mkdir(exist_ok=True)
    aliases = {variant["name"]: role for role, variant in ROLES.items() if role in state["roles"]}
    aliases["lab"] = "b" if "b" in state["roles"] else "a"
    known = {}
    for alias, role in aliases.items():
        result = ssh(config, role, "cat /etc/ssh/ssh_host_ed25519_key.pub", check=True,
                     stdout=subprocess.PIPE, timeout=15)
        known[alias] = " ".join(result.stdout.strip().split()[:2])
    if "b" in state["roles"] and known["dotm-control"] == known["dotm-target"]:
        raise LabError("guest A and B have the same SSH host key")
    ssh_config(ssh_dir / "config",
               {alias: guest_options(alias, state, role) for alias, role in aliases.items()})
    (ssh_dir / "known_hosts").write_text(
        "".join(f"{alias} {key}\n" for alias, key in known.items()))
    for role in state["roles"]:
        for dest, source in (("config", ssh_dir / "config"),
                             ("dotm-lab-known_hosts", ssh_dir / "known_hosts"),
                             ("dotm-lab", current / "runner")):
            remote = f"umask 077 && mkdir -p ~/.ssh && cat > ~/.ssh/{dest}"
            ssh(config, role, remote, check=True, input=source.read_text(), timeout=15)


def up(run, state):
    current = run / "current"
    current.mkdir(exist_ok=True)
    if state["baseline"] != baseline_key() and not all(
        (current / role / "disk.qcow2").exists() for role in state["roles"]
    ):
        raise LabError("locked baseline changed since this run was allocated; create a new run ID")
    baselines = IMAGES / "roles" / state["baseline"]
    if any(not (current / role / "disk.qcow2").exists() for role in state["roles"]):
        baselines = roles_for(run, state["roles"])
    runner_key = make_key(current / "runner")
    admin_key = make_key(current / "admin")
    instance = current / "instance"
    if not instance.exists():
        instance.write_text(f"{run.name}-{time.time_ns()}\n")
    generation = instance.read_text().strip()
    entries = {}
    kvm = {}
    for role in state["roles"]:
        machine = current / role
        machine.mkdir(exist_ok=True)
        variant = ROLES[role]
        macs = role_macs(state["subnet"], role)
        disk = machine / "disk.qcow2"
        overlay(disk, baselines / f"{role}.qcow2")
        seed = machine / "seed.iso"
        if not seed.is_file():
            data = render("guest.yaml", runner_key=runner_key, admin_key=admin_key,
                          alice_home=variant["home"], control_accounts=(
                              (SOURCE / "control-accounts.yaml").read_text() if role == "a" else ""))
            network = render("network.yaml", wan_mac=macs[0], lab_mac=macs[1],
                             lab_ip=role_ip(state, role))
            seed_disk(machine, f"dotm-{generation}-{role}", variant["name"], data, network)
        lan = current / "lab.sock" if "b" in state["roles"] else None
        kvm[role] = start_qemu(machine, role, disk, seed, lan, macs,
                               desktop=state.get("desktop") == role)
        for alias, user, key in ((role, "runner", "runner"), (f"admin-{role}", "labadmin", "admin")):
            entries[alias] = host_ssh_options(machine, variant["name"], current / key,
                                              current / "known_hosts", user)
    config = current / "ssh_config"
    ssh_config(config, entries)
    for role in state["roles"]:
        wait_ssh(config, role, current / role / "ready.log")
    ready = current / "ready.json"
    if not ready.is_file():
        set_up_guest_ssh(current, state)
    write_json(ready, {"instance": generation, "kvm": kvm, "ssh_config": str(config),
                       "addresses": {role: role_ip(state, role) for role in state["roles"]}})
    print(f"{run.name}: {state['subnet']}; SSH config {config}")


def test(run, state):
    current = run / "current"
    config = current / "ssh_config"
    report = current / "test.log"
    if not (current / "ready.json").is_file():
        raise LabError(f"run is not ready: {run}; run up first")
    with report.open("w") as log:
        for role in state["roles"]:
            log.write(f"{role}: KVM {require_kvm(current / role)}\n")
            log.flush()
            args = ["bash", "-s", "--", role, ROLES[role]["home"],
                    role_ip(state, role), state["image"]["archive_server"]]
            ssh(config, role, shlex.join(args), input=(SOURCE / "check-role.sh").read_text(),
                stdout=log, stderr=log, check=True, timeout=30)
            if role == "b":
                result = ssh(config, "admin-b", "sudo -n find /home /srv/home /root /opt /tmp /var/tmp -name .git -print",
                             stdout=subprocess.PIPE, stderr=log, check=True, timeout=30)
                if result.stdout.strip():
                    raise LabError(f"configuration repository found on target: {result.stdout.strip()}")
                log.write("target configuration repositories: absent\n")
        for role in state["roles"]:
            for peer in state["roles"]:
                alias = ROLES[peer]["name"]
                result = ssh(config, role, f"ssh {alias} cat /proc/sys/kernel/hostname", stdout=subprocess.PIPE,
                             stderr=log, timeout=20, check=True)
                if result.stdout.strip() != alias:
                    raise LabError(f"unexpected SSH host for {role} -> {alias}: see {report}")
                log.write(f"{role} -> {alias}: SSH OK\n")
    print(report.read_text(), end="")


def collect(run, state):
    current = run / "current"
    report = {"run": state, "qemu": output("qemu-system-x86_64", "--version").splitlines()[0],
              "images": {}, "guests": {}}
    config = current / "ssh_config"
    for role in state["roles"]:
        machine = current / role
        pid = running_pid(machine)
        guest = {"running": pid is not None}
        report["guests"][role] = guest
        disk = machine / "disk.qcow2"
        if disk.exists():
            try:
                report["images"][role] = json.loads(output(
                    "qemu-img", "info", "--force-share", "--backing-chain", "--output=json", disk))
            except (OSError, subprocess.SubprocessError, ValueError) as error:
                guest["image_error"] = str(error)
        if pid is None:
            continue
        guest["pid"] = pid
        try:
            guest["kvm"] = require_kvm(machine)
            guest["name"] = qmp(machine / "qmp.sock", "query-name")["name"]
        except (LabError, OSError) as error:
            guest["qmp_error"] = str(error)
        if config.is_file():
            try:
                with (machine / "collect.log").open("w") as log:
                    result = ssh(config, f"admin-{role}",
                                 "cat /proc/sys/kernel/hostname; cloud-init status --long; ip -br addr; "
                                 "sudo -n cat /var/log/cloud-init-output.log; "
                                 "if command -v dotm; then dotm --version; fi",
                                 stdout=log, stderr=log, timeout=30)
                guest["ssh_status"] = result.returncode
            except (OSError, subprocess.SubprocessError) as error:
                guest["ssh_error"] = str(error)
    report["logs"] = sorted(str(path.relative_to(run)) for path in run.rglob("*.log"))
    path = run / "report.json"
    write_json(path, report)
    print(path)


def down(run, state):
    errors = []
    for role in reversed(state["roles"]):
        for machine in (run / "current" / role, run / "bootstrap" / role):
            try:
                stop(machine)
            except (LabError, OSError) as error:
                errors.append(f"{machine}: {error}")
    if errors:
        raise LabError("could not stop every guest; disks retained:\n" + "\n".join(errors))
    print(f"{run.name}: QEMU stopped, disks and logs retained")


def reset(run, state):
    if state["baseline"] != baseline_key():
        raise LabError("locked baseline changed since this run was allocated; create a new run ID")
    down(run, state)
    current = run / "current"
    if current.exists():
        archived = run / "previous"
        archived.mkdir(exist_ok=True)
        current.rename(archived / str(time.time_ns()))
    up(run, state)


def parse_run_id(value):
    if not re.fullmatch(r"[a-z0-9][a-z0-9-]{0,23}", value):
        raise argparse.ArgumentTypeError("run ID must be 1 to 24 lowercase letters, digits or hyphens")
    return value


def parse_subnet(value):
    try:
        subnet = ipaddress.IPv4Network(value)
    except ValueError as error:
        raise argparse.ArgumentTypeError(str(error)) from error
    private_ranges = [ipaddress.IPv4Network(network) for network in
                      ("10.0.0.0/8", "172.16.0.0/12", "192.168.0.0/16")]
    if (subnet.prefixlen != 24 or not any(subnet.subnet_of(net) for net in private_ranges)
            or subnet == ipaddress.IPv4Network("10.0.2.0/24")):
        raise argparse.ArgumentTypeError("choose an RFC 1918 IPv4 /24 other than 10.0.2.0/24")
    return str(subnet)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="command", required=True)
    commands.add_parser("check", help="check host tools, storage and KVM")
    handlers = {"up": up, "test": test, "collect": collect, "reset": reset, "down": down}
    for name in handlers:
        subparser = commands.add_parser(name)
        subparser.add_argument("run_id", type=parse_run_id)
        if name == "up":
            subparser.add_argument("--a-only", action="store_true", help="omit VM-B for a local smoke test")
            subparser.add_argument("--subnet", type=parse_subnet, help="select a private test network")
            subparser.add_argument("--desktop", choices=("a", "b"), help="enable a private VNC desktop for this role")
    args = parser.parse_args()

    os.umask(0o077)
    prepare_data()
    require_tools()
    if args.command == "check":
        host_check()
        return
    run = RUNS / args.run_id
    if args.command == "up":
        run.mkdir(exist_ok=True)
    if run.resolve() != run or not run.is_dir() or run.stat().st_uid != os.getuid():
        raise LabError(f"missing or unsafe run directory: {run}; run up first")
    if args.command != "up" and not (run / "run.json").is_file():
        raise LabError(f"missing run metadata: {run}; run up first")
    temp = run / "tmp"
    temp.mkdir(exist_ok=True)
    os.environ["TMPDIR"] = str(temp)
    with locked(run / ".lock"):
        roles = ["a"] if getattr(args, "a_only", False) else None
        subnet = getattr(args, "subnet", None)
        state = machine_config(run, roles, subnet, getattr(args, "desktop", None))
        handlers[args.command](run, state)


if __name__ == "__main__":
    try:
        main()
    except (LabError, subprocess.SubprocessError, OSError) as exc:
        print(f"dotm KVM: {exc}", file=sys.stderr)
        if getattr(exc, "stderr", None):
            print(exc.stderr, file=sys.stderr)
        sys.exit(1)
