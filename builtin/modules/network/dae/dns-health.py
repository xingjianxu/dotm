# Managed by dotm (builtin/network/dae)

import concurrent.futures
import contextlib
import fcntl
import ipaddress
import json
import pathlib
import re
import secrets
import subprocess
import sys
import time
from dataclasses import dataclass


RUNTIME = pathlib.Path("/run/dotm-dae-dns-health")
STATE = RUNTIME / "state.json"
HELPER = "/etc/dotm-nftables/local-redirect-health"


def invocation_id():
    try:
        result = subprocess.run(
            ["/usr/bin/systemctl", "show", "dae.service", "-p", "ActiveState", "-p", "InvocationID"],
            stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, text=True, timeout=1, check=True,
        )
    except (OSError, subprocess.SubprocessError):
        return None
    properties = dict(line.split("=", 1) for line in result.stdout.splitlines() if "=" in line)
    if properties.get("ActiveState") == "active":
        return properties.get("InvocationID") or None
    return None


def gate(action, redirect, settings=None):
    command = [HELPER, action, redirect]
    if settings is not None:
        command.extend([settings.listener, settings.port])
    try:
        return subprocess.run(command, stdout=subprocess.DEVNULL,
                              stderr=subprocess.DEVNULL, timeout=2).returncode
    except (OSError, subprocess.SubprocessError):
        return 2


def query(server, port, transport, name, timeout, expected=None):
    mode = ["+tcp"] if transport == "tcp" else ["+notcp", "+ignore"]
    try:
        result = subprocess.run(
            ["/usr/bin/dig", "-r", f"@{server}", "-p", port, "-q", f"{name}.", "-t", "A",
             f"+time={timeout}", "+tries=1", "+noall", "+comments", "+answer", "+nocookie", *mode],
            stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, text=True, timeout=timeout,
        )
    except subprocess.TimeoutExpired:
        return "timeout"
    except OSError:
        return "dig unavailable"
    if result.returncode:
        return "query failed"
    status = re.search(r"^;; ->>HEADER<<-.*\bstatus: ([A-Z0-9]+),", result.stdout, re.MULTILINE)
    if not status or status[1] != "NOERROR":
        return status[1] if status else "missing DNS status"
    addresses = []
    for line in result.stdout.splitlines():
        record = line.lower().split()
        if len(record) == 5 and record[0] == f"{name}." and record[2:4] == ["in", "a"]:
            try:
                addresses.append(str(ipaddress.IPv4Address(record[4])))
            except ValueError:
                return "invalid A record"
    if not addresses:
        return "missing A record"
    if expected is not None and expected not in addresses:
        return "unexpected A record"
    return None


def nonce_name(suffix):
    return f"dotm-dae-{secrets.token_hex(16)}.{suffix}"


@dataclass
class Settings:
    redirect: str
    listener: str
    port: str
    backend: str
    local_name: str
    expected_address: str
    direct_name: str
    proxy_name: str
    interval: int
    timeout: int
    failure_threshold: int
    recovery_threshold: int

    def failures(self):
        samples = {
            "local UDP": (self.listener, self.port, "udp", self.local_name, self.expected_address),
            "local TCP": (self.listener, self.port, "tcp", self.local_name, self.expected_address),
            "direct via dae": (self.listener, self.port, "udp", nonce_name(self.direct_name), None),
            "proxy via dae": (self.listener, self.port, "udp", nonce_name(self.proxy_name), None),
            "backend DNS": (self.backend, "53", "udp", nonce_name(self.direct_name), None),
        }
        with concurrent.futures.ThreadPoolExecutor(max_workers=len(samples)) as pool:
            futures = {key: pool.submit(query, server, port, transport, name, self.timeout, expected)
                       for key, (server, port, transport, name, expected) in samples.items()}
            failures = {key: future.result() for key, future in futures.items()}
        return ", ".join(f"{key}: {reason}" for key, reason in failures.items() if reason)


@dataclass
class State:
    redirect: str
    invocation: str
    enabled: bool = False
    successes: int = 0
    failures: int = 0
    last_round: float = 0
    reported_failure: bool = False

    @classmethod
    def read(cls):
        try:
            return cls(**json.loads(STATE.read_text()))
        except (FileNotFoundError, ValueError, TypeError):
            return None

    def save(self):
        temporary = STATE.with_suffix(".tmp")
        temporary.write_text(json.dumps(vars(self)))
        temporary.replace(STATE)

    def degrade(self, reason):
        if self.enabled or not self.reported_failure:
            print(f"DNS redirect fallback ({reason})", flush=True)
        self.enabled = False
        self.reported_failure = True

    def observe(self, settings, failures):
        now = time.monotonic()
        if now - self.last_round > 2 * settings.interval + settings.timeout:
            self.successes = self.failures = 0
        self.last_round = now

        if self.enabled and not failures:
            result = gate("renew", self.redirect, settings)
            if result == 0:
                self.failures = 0
                return
            self.successes = self.failures = 0
            if result == 1:
                self.degrade("authorization expired or reset")
            else:
                reason = "could not renew nftables authorization"
                if gate("disable", self.redirect) != 0:
                    reason += ", authorization will expire"
                self.degrade(reason)
                return

        if failures:
            self.successes = 0
            self.failures += 1
            if self.enabled and self.failures >= settings.failure_threshold:
                if gate("disable", self.redirect) != 0:
                    failures += ", authorization will expire"
                self.degrade(failures)
            elif self.enabled and gate("status", self.redirect, settings) == 1:
                self.degrade(failures)
            elif not self.enabled:
                self.degrade(failures)
            return

        self.failures = 0
        self.successes = min(self.successes + 1, settings.recovery_threshold)
        if self.successes == settings.recovery_threshold:
            if gate("enable", self.redirect, settings) == 0:
                self.enabled = True
                self.reported_failure = False
                print("DNS redirect enabled after successful probes", flush=True)
            else:
                self.degrade("nftables authorization unavailable")


@contextlib.contextmanager
def locked_state():
    with (RUNTIME / "lock").open("a") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX)
        yield


def reset(redirect):
    try:
        with locked_state():
            state = State.read()
            if state and state.redirect != redirect:
                gate("disable", state.redirect)
            gate("disable", redirect)
            STATE.unlink(missing_ok=True)
    except FileNotFoundError:
        gate("disable", redirect)


def probe(settings):
    with (RUNTIME / "probe-lock").open("a") as lock:
        try:
            fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except BlockingIOError:
            return
        probe_locked(settings)


def probe_locked(settings):
    invocation = invocation_id()
    if not invocation:
        return
    failures = settings.failures()
    with locked_state():
        # A daemon stop or restart during sampling invalidates the entire round.
        if invocation_id() != invocation:
            return
        state = State.read()
        if state and (state.redirect, state.invocation) != (settings.redirect, invocation):
            gate("disable", state.redirect)
            state = None
        state = state or State(settings.redirect, invocation)
        state.observe(settings, failures)
        state.save()


if __name__ == "__main__":
    mode, *args = sys.argv[1:]
    if mode == "reset":
        reset(*args)
    elif mode == "probe":
        probe(Settings(*args[:8], *map(int, args[8:])))
    else:
        sys.exit("invalid dae DNS health action")
