"""Check dae's generated link entries before invoking its offline validator."""
import base64
import ipaddress
import json
import os
from pathlib import Path
import re
import resource
import stat
import subprocess
import sys
from urllib.parse import parse_qs, unquote_to_bytes, urlsplit
from uuid import UUID


URI_CHARS = re.compile(r"[A-Za-z0-9._~:/?#\[\]@!$&()*+,;=%-]+")
BAD_PERCENT = re.compile(r"%(?![0-9A-Fa-f]{2})")
LABEL = re.compile(r"[A-Za-z0-9](?:[A-Za-z0-9-]{0,61}[A-Za-z0-9])?")
GEO_ASSET_NAMES = ("geoip.dat", "geosite.dat")
NODE_SCHEMES = {
    "socks5", "http", "https", "ss", "ssr", "vmess", "vless", "trojan", "tuic",
    "juicity", "hysteria2", "hy2", "anytls", "shadowtls",
}


def check_host(host):
    if ":" in host:
        if not re.fullmatch(r"[A-Fa-f0-9:.]+", host):
            raise ValueError
        ipaddress.IPv6Address(host)
    elif "." in host and re.fullmatch(r"[0-9.]+", host):
        ipaddress.IPv4Address(host)
    else:
        name = host.removesuffix(".")
        if len(name) > 253 or not all(LABEL.fullmatch(part) for part in name.split(".")):
            raise ValueError


def check_port(text):
    if not re.fullmatch(r"[0-9]{1,5}", str(text)) or not 1 <= int(text) <= 65535:
        raise ValueError


def check_endpoint(authority, *, implicit_port=False):
    if authority.startswith("["):
        match = re.fullmatch(r"\[([A-Fa-f0-9.]*:[A-Fa-f0-9:.]*)\](?::([0-9]+))?", authority)
    else:
        match = re.fullmatch(r"([A-Za-z0-9.-]+)(?::([0-9]+))?", authority)
    if match is None:
        raise ValueError
    host, port = match.groups()
    check_host(host)
    if port is not None or not implicit_port:
        check_port(port)


def decode_base64(text):
    if not (re.fullmatch(r"[A-Za-z0-9+/]+={0,2}", text) or re.fullmatch(r"[A-Za-z0-9_-]+={0,2}", text)):
        raise ValueError
    return base64.b64decode(text + "=" * (-len(text) % 4), altchars=b"-_", validate=True)


def check_vmess(body):
    encoded, query, _ = body.partition("?")
    decoded = decode_base64(encoded).decode("utf-8")
    if query:
        security, colon, rest = decoded.partition(":")
        identity, at, endpoint = rest.partition("@")
        if not security or not colon or not at:
            raise ValueError
        UUID(identity)
        check_endpoint(endpoint)
    else:
        node = json.loads(decoded)
        if not isinstance(node, dict) or not isinstance(node.get("id"), str) or not isinstance(node.get("add"), str):
            raise ValueError
        UUID(node["id"])
        check_host(node["add"])
        check_port(node["port"])


def check_ssr(body):
    decoded = decode_base64(body).decode("utf-8")
    data = decoded.split("/?", 1)[0]
    host, port, protocol, method, obfs, password = data.rsplit(":", 5)
    check_host(host.removeprefix("[").removesuffix("]"))
    check_port(port)
    if not protocol or not method or not obfs or not decode_base64(password):
        raise ValueError


def check_ss(body):
    payload, _, _ = body.partition("#")
    # SIP002 user info can itself be encoded. Standard base64 may contain '/',
    # so locate its '@' delimiter before parsing the endpoint.
    payload, query, _ = payload.partition("?")
    if "@" not in payload:
        if query:
            raise ValueError
        payload = decode_base64(payload).decode("utf-8")
    userinfo, endpoint = payload.split("@")
    check_endpoint(re.split(r"[/#?]", endpoint, maxsplit=1)[0])
    auth = unquote_to_bytes(userinfo)
    if ":" not in userinfo:
        auth = decode_base64(auth.decode("ascii"))
    method, colon, password = auth.partition(b":")
    if not method or not colon or (not password and method.lower() not in (b"none", b"plain")):
        raise ValueError


def check_link(link, section):
    if not URI_CHARS.fullmatch(link) or BAD_PERCENT.search(link):
        raise ValueError
    scheme, separator, body = link.partition("://")
    allowed = {"https"} if section == "subscription" else NODE_SCHEMES
    if not separator or scheme not in allowed:
        raise ValueError

    encoded_protocols = {"ss": check_ss, "ssr": check_ssr, "vmess": check_vmess}
    if scheme in encoded_protocols:
        encoded_protocols[scheme](body)
        return

    url = urlsplit(link)
    if url.netloc.count("@") > 1:
        raise ValueError
    check_endpoint(url.netloc.rsplit("@", 1)[-1],
                   implicit_port=scheme in {"http", "https", "hysteria2", "hy2"})
    if scheme in {"vless", "tuic", "juicity"}:
        UUID(unquote_to_bytes(url.username or "").decode("ascii"))
        if (scheme == "vless" and url.password is not None) or (scheme != "vless" and not url.password):
            raise ValueError
    elif scheme in {"trojan", "hysteria2", "hy2", "anytls"} and not url.username:
        raise ValueError
    elif scheme == "shadowtls":
        options = parse_qs(url.query)
        user = url.username or ""
        version_marker = re.fullmatch(r"v([0-9]+)", user)
        version = options.get("version", [version_marker[1] if version_marker else "3"])[0]
        password = any(options.get(key) for key in ("password", "passwd", "pwd"))
        if version not in {"1", "2", "3"} or (version != "1" and not password and (not user or version_marker)):
            raise ValueError


def check_links(path):
    # Core supplies full JSON strings. dae treats quotes literally, so the
    # accepted URI alphabet excludes backslash escapes and additional quotes.
    section = None
    with path.open(encoding="utf-8", newline="\n") as config:
        for line in config:
            line = line.removesuffix("\n")
            if section is None:
                if line in {"node {", "subscription {"}:
                    section = line.split()[0]
            elif line == "}":
                section = None
            elif line.startswith('    "') and line.endswith('"'):
                check_link(line[5:-1], section)
            else:
                raise ValueError
    if section is not None:
        raise ValueError


def geo_directory_exists(directory):
    # Match the ownership and permission checks at dae startup.
    try:
        info = directory.lstat()
    except FileNotFoundError:
        return False
    if not stat.S_ISDIR(info.st_mode) or info.st_uid != os.geteuid() or info.st_mode & 0o022:
        raise ValueError
    return True


def geo_pair_count(directory, *, managed=False):
    uid = os.geteuid()
    count = 0
    for name in GEO_ASSET_NAMES:
        try:
            entry = (directory / name).lstat()
        except FileNotFoundError:
            continue
        if not stat.S_ISREG(entry.st_mode) or not entry.st_size:
            raise ValueError
        if managed and (entry.st_uid != uid or stat.S_IMODE(entry.st_mode) != 0o644):
            raise ValueError
        count += 1
    return count


def loyalsoldier_assets():
    active = Path("/var/lib/loyalsoldier-v2ray-rules-dat")
    packaged = Path("/usr/share/dotm/geo/loyalsoldier-v2ray-rules-dat")
    stage = active / ".dotm-update"
    backup = stage / "backup"
    if all(geo_directory_exists(directory) for directory in (active, stage, backup)):
        if any(entry.name not in GEO_ASSET_NAMES for entry in backup.iterdir()):
            raise ValueError
        # A restart restores this pair before using Geo data. An empty backup
        # means the install was interrupted before the first pair was ready.
        active = backup
    count = geo_pair_count(active, managed=True)
    if count == 2:
        return active
    if count == 0 and geo_pair_count(packaged) == 2:
        return packaged
    raise ValueError


def validate(path, *, loyalsoldier=False):
    check_links(path)
    env = dict(os.environ, DAE_LOCATION_ASSET=str(loyalsoldier_assets())) if loyalsoldier else None
    candidate = path
    if path.suffix != ".dae":
        # dae requires a .dae extension. Use a same-directory alias so the
        # staged file is neither copied nor modified during validation.
        candidate = path.with_name(path.name + ".dae")
        candidate.symlink_to(path.name)
    try:
        subprocess.run(["/usr/bin/dae", "validate", "-c", candidate],
                       env=env, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, check=True)
    finally:
        if candidate != path:
            candidate.unlink()


try:
    resource.setrlimit(resource.RLIMIT_CORE, (0, 0))
    validate(Path(sys.argv[1]), loyalsoldier=sys.argv[2:] == ["--loyalsoldier"])
except (ValueError, LookupError, TypeError, OSError, RecursionError, subprocess.SubprocessError):
    sys.exit(1)
