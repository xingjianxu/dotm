"""Offline file checks and user-scoped rustup reconciliation for dev/rust."""
import datetime
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import tomllib


def require(condition, message):
    if not condition:
        raise ValueError(message)


def check_cargo(path, mirror):
    require(not os.path.lexists(path.with_name("config")),
            "legacy ~/.cargo/config takes precedence; migrate it or set manage_cargo: false")
    with path.open("rb") as stream:
        config = tomllib.load(stream)
    if mirror == "tuna":
        index = "sparse+https://mirrors.tuna.tsinghua.edu.cn/crates.io-index/"
        require(config.pop("source", None) == {
            "crates-io": {"replace-with": "tuna"}, "tuna": {"registry": index}
        } and config.pop("registries", None) == {"tuna": {"index": index}},
                "invalid Cargo mirror")
    allowed = {"build": "jobs", "net": "retry", "http": "timeout", "term": "verbose"}
    for section, values in config.items():
        require(section in allowed and isinstance(values, dict), "unsupported Cargo section")
        for key, value in values.items():
            valid = (type(value) is bool if section == "term" else
                     type(value) is int and (0 if section == "net" else 1) <= value < 2**31)
            require(key == allowed[section] and valid, f"invalid Cargo {section}.{key}")


def read_manifest(path):
    data = json.loads(path.read_text(encoding="utf-8"))
    chains = data["toolchains"]
    require(data["mirror"] in ("tuna", "official") and isinstance(chains, dict)
            and data["default_toolchain"] in chains, "invalid Rust defaults")
    for name, spec in chains.items():
        channel = re.fullmatch(r"(?:stable|beta|nightly)(?:-([0-9]{4}-[0-9]{2}-[0-9]{2}))?", name)
        require(channel or re.fullmatch(r"[0-9]+\.[0-9]+(?:\.[0-9]+)?", name),
                "invalid Rust toolchain")
        if channel and channel[1]:
            datetime.date.fromisoformat(channel[1])
        require(spec["profile"] in ("default", "minimal"), "invalid Rust profile")
        for key, pattern in (("components", r"[a-z0-9]+(?:[-_][a-z0-9]+)*"),
                             ("targets", r"[a-z0-9_]+(?:-[a-z0-9_.]+)+")):
            require(isinstance(spec[key], list) and all(re.fullmatch(pattern, item)
                    for item in spec[key]), f"invalid Rust {key}")
    return data


def rustup(*args):
    return subprocess.run(["/usr/bin/rustup", *args], check=True, text=True,
                          stdout=subprocess.PIPE).stdout


def ensure_items(name, kind, expected, host=None):
    def missing():
        items = rustup(kind, "list", "--installed", "--toolchain", name).splitlines()
        installed = set(items)
        if host:
            installed.update(item.removesuffix("-" + host) for item in items)
        return sorted(expected - installed)

    needed = missing()
    if needed:
        rustup(kind, "add", "--toolchain", name, *needed)
        require(not missing(), f"{name}: missing {kind} after installation")


def ensure(name, spec):
    # Profiles only apply to new toolchains. Repair missing components separately
    # without advancing a rolling channel or removing the user's other components.
    rustup("toolchain", "install", name, "--profile", spec["profile"],
           "--no-self-update", "--no-update")
    version = rustup("run", name, "rustc", "-vV")
    host = re.search(r"^host: (\S+)$", version, re.MULTILINE)
    require(host, f"{name}: rustc did not report a host")
    components = set(spec["components"]) | {"cargo", "rustc", "rust-std"}
    if spec["profile"] == "default":
        components.update(("clippy", "rustfmt", "rust-docs"))
    ensure_items(name, "component", components, host[1])
    if spec["targets"]:
        ensure_items(name, "target", set(spec["targets"]))


def install(data):
    installing = os.environ.get("DOTM_INSTALL_MODE") == "1"
    if installing:
        resource_dir = os.environ.get("DOTM_INSTALL_RUST_DIST_DIR")
        require(resource_dir, "installation Rust resources were not prepared")
        mirror = Path(resource_dir) / data["mirror"]
        require(mirror.is_absolute() and (mirror / "dist").is_dir(),
                "installation Rust distribution mirror is missing")
        os.environ["RUSTUP_DIST_SERVER"] = mirror.as_uri()
        os.environ.pop("RUSTUP_DIST_ROOT", None)
        os.environ.pop("RUSTUP_UPDATE_ROOT", None)

    default = data["default_toolchain"]
    # rustup implicitly sets a default on first install. Undo that side effect
    # if a later download fails on an account without a previous default.
    previous = subprocess.run(["/usr/bin/rustup", "default"], text=True, capture_output=True)
    if previous.returncode and "no default toolchain is configured" not in previous.stderr:
        raise ValueError(previous.stderr.strip() or "cannot query the rustup default")
    had_default = previous.returncode == 0
    for name, spec in data["toolchains"].items():
        try:
            ensure(name, spec)
        except (ValueError, subprocess.CalledProcessError) as error:
            if not had_default:
                rustup("default", "none")
            hint = ""
            if not installing and data["mirror"] == "tuna":
                hint = " Try mirror: :official for older snapshots."
            raise ValueError(f"rustup failed for {name}: {error}{hint}") from error
    rustup("default", default)
    require(rustup("default").startswith(default + "-"), "unexpected rustup default")


if __name__ == "__main__":
    try:
        if sys.argv[1] == "cargo":
            check_cargo(Path(sys.argv[3]), sys.argv[2])
        elif sys.argv[1] == "check":
            read_manifest(Path(sys.argv[2]))
        elif sys.argv[1] == "install":
            install(read_manifest(Path.home() / ".config/dotm/rust-toolchains.json"))
    except (KeyError, TypeError, ValueError, OSError, subprocess.CalledProcessError) as error:
        sys.exit(f"dev/rust: {error}")
