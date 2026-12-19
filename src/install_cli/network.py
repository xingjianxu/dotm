"""Configure temporary LiveCD connectivity using the merged NM declaration."""

import contextlib
import fcntl
import getpass
import hashlib
import io
import ipaddress
import json
import os
from pathlib import Path
import re
import runpy
import shutil
import signal
import stat
import subprocess
import sys
import time
import unicodedata
from urllib.parse import urlsplit
import uuid
import warnings


RUNTIME = Path("/run")
NETWORK_DIR = RUNTIME / "systemd/network"
DEVICE = re.compile(r"[a-zA-Z0-9_.-]{1,15}")
NAME = re.compile(r"[a-zA-Z0-9][a-zA-Z0-9_.-]{0,63}")
VIRTUAL_TYPES = {"bond", "bridge", "vlan"}
MENU = """安装源暂不可达
  1  使用主机声明的连接
  2  有线 DHCP
  3  静态地址
  4  扫描 Wi-Fi
  5  临时 Shell
  6  使用离线资源包
  7  退出
"""


class NetworkError(Exception):
    pass


class CleanupError(NetworkError):
    pass


def message(text):
    print(text, file=sys.stderr, flush=True)


def run(*args, required=True, timeout=15):
    # Tool diagnostics may contain untrusted network names or local configuration.
    try:
        result = subprocess.run(
            args, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
            stderr=subprocess.DEVNULL, timeout=timeout, check=False,
            env={**os.environ, "LC_ALL": "C.UTF-8", "SYSTEMD_COLORS": "0"},
        )
    except (OSError, subprocess.TimeoutExpired):
        if required:
            raise NetworkError(f"{args[0]} 不可用或运行超时") from None
        return None
    if result.returncode and required:
        raise NetworkError(f"{args[0]} 操作失败")
    return result


def tool_ok(*args, timeout=15):
    result = run(*args, required=False, timeout=timeout)
    return result is not None and result.returncode == 0


def service_active_state(service):
    result = run("systemctl", "show", "--property=ActiveState", "--value", "--", service, required=False)
    if result is not None and result.returncode == 0:
        state = result.stdout.strip()
        if state in {
            b"inactive", b"failed", b"active", b"reloading", b"activating",
            b"deactivating", b"maintenance", b"refreshing",
        }:
            return state
    raise NetworkError(f"无法确认 {service} 的运行状态")


def service_running(service):
    return service_active_state(service) not in {b"inactive", b"failed"}


def stop_service(service):
    run("systemctl", "stop", service)
    if service_running(service):
        raise NetworkError(f"{service} 尚未停止")


def read_json(path):
    try:
        return json.loads(path.read_text(encoding="utf-8"))
    except (OSError, ValueError):
        raise NetworkError(f"无法读取 {path.name}") from None


def parse_sources(data):
    if not isinstance(data, dict) or type(data.get("schema")) is not int or data["schema"] != 1:
        raise NetworkError("network.json 的 schema 必须为 1")
    sources = data.get("sources")
    if not isinstance(sources, list) or not sources:
        raise NetworkError("network.json 须提供安装源")
    for source in sources:
        try:
            if not isinstance(source, str) or re.search(r"[\s\x00-\x1f\x7f]", source):
                raise ValueError
            url = urlsplit(source)
            if url.scheme not in {"http", "https"} or not url.hostname or url.username is not None:
                raise ValueError
            if url.fragment or url.port == 0:
                raise ValueError
        except ValueError:
            raise NetworkError("安装源必须是无凭据的 HTTP 或 HTTPS URL") from None
    return list(dict.fromkeys(sources))


def effective_sources(sources, default_mirror=None):
    if default_mirror is None:
        return sources
    # Resolve the effective Arch pacman mirror using the same rules as resources.py.
    arch = runpy.run_path(str(Path(__file__).with_name("resources.py")))
    try:
        default_normalized = arch["normalize_arch_mirror"](default_mirror)
        mirror = arch["arch_mirror_source"](default_normalized)
    except ValueError:
        raise NetworkError("Arch 镜像源须为有效的 HTTPS 或本地 file:/// pacman 镜像地址") from None
    default_db = (
        f"{arch['expand_arch_mirror'](default_normalized, 'core')}/core.db"
        if urlsplit(default_normalized).scheme == "https"
        else None
    )
    if urlsplit(mirror).scheme == "file":
        return [source for source in sources if source != default_db]
    database = f"{arch['expand_arch_mirror'](mirror, 'core')}/core.db"
    if default_db in sources:
        return list(dict.fromkeys(database if source == default_db else source for source in sources))
    return list(dict.fromkeys([*sources, database]))


def probe(sources):
    for source in sources:
        protocols = "=https" if urlsplit(source).scheme == "https" else "=http,https"
        args = (
            "curl", "--disable", "--silent", "--globoff", "--location", "--max-redirs", "5",
            "--connect-timeout", "3", "--max-time", "5", "--proto", protocols,
            "--proto-redir", protocols, "--output", "/dev/null",
            "--write-out", "%{response_code}",
        )
        result = run(*args, "--head", "--", source, required=False, timeout=6)
        if result and result.returncode == 0 and result.stdout in {b"405", b"501"}:
            result = run(*args, "--range", "0-0", "--max-filesize", "65536",
                         "--", source, required=False, timeout=6)
        if not result or result.returncode or not re.fullmatch(rb"2[0-9]{2}", result.stdout):
            return False
    return True


def wait_for_sources(sources, seconds):
    deadline = time.monotonic() + seconds
    while True:
        if probe(sources):
            return True
        if time.monotonic() >= deadline:
            return False
        time.sleep(1)


def is_interface(name):
    return isinstance(name, str) and DEVICE.fullmatch(name) and name not in {".", "..", "lo"}


def is_secret_name(name):
    return isinstance(name, str) and bool(name) and name not in {".", ".."} and not re.search(r"[/\x00]", name)


def sequence(value):
    if isinstance(value, list) and value:
        return value
    if isinstance(value, (str, dict)):
        return [value]
    raise ValueError


def metric(value):
    if type(value) is not int or not 0 <= value <= 4294967295:
        raise ValueError
    return value


def affirmative(data, key, default=False):
    value = data.get(key, default)
    if type(value) is not bool:
        raise ValueError
    return value


def ip_value(value, family, parser):
    # Accept only ordinary addresses and numeric prefix lengths. Scoped IPv6 and
    # injected networkd syntax are outside the NM declaration.
    if not isinstance(value, str) or not re.fullmatch(r"[0-9a-fA-F:.]+(/[0-9]+)?", value):
        raise ValueError
    parsed = parser(value)
    if parsed.version != family:
        raise ValueError
    if parser is not ipaddress.ip_address and "/" not in value:
        raise ValueError
    return parsed


def parse_family(data, family, default):
    if not isinstance(data, dict):
        raise ValueError
    mode = data.get("method", default)
    if mode not in ("auto", "manual", "disabled"):
        raise ValueError
    result = {"method": mode}
    if mode == "disabled":
        if set(data) - {"method"}:
            raise ValueError
        return result
    never_default = affirmative(data, "never_default")
    result.update(
        dns=[str(ip_value(dns, family, ipaddress.ip_address)) for dns in sequence(data["dns"])]
        if "dns" in data else [],
        ignore_auto_dns=affirmative(data, "ignore_auto_dns"),
        never_default=never_default,
        route_metric=metric(data["route_metric"]) if "route_metric" in data else None,
        addresses=[],
        routes=[],
    )
    if mode == "manual":
        for raw in sequence(data.get("addresses")):
            address = ip_value(raw, family, ipaddress.ip_interface)
            if not address.network.prefixlen:
                raise ValueError
            result["addresses"].append(str(address))
    elif "addresses" in data or "gateway" in data:
        raise ValueError
    if "gateway" in data:
        if never_default:
            raise ValueError
        gateway = str(ip_value(data["gateway"], family, ipaddress.ip_address))
        result["routes"].append(("0.0.0.0/0" if family == 4 else "::/0", gateway, None))
    for route in sequence(data["routes"]) if "routes" in data else []:
        if not isinstance(route, dict):
            raise ValueError
        destination = ip_value(route.get("to"), family, ipaddress.ip_network)
        if not destination.prefixlen and (never_default or "gateway" in data):
            raise ValueError
        via = str(ip_value(route["via"], family, ipaddress.ip_address)) if "via" in route else None
        result["routes"].append((str(destination), via, metric(route["metric"]) if "metric" in route else None))
    return result


def wifi_ssid(value):
    if not isinstance(value, str) or not 1 <= len(value.encode("utf-8")) <= 32:
        raise ValueError
    if any(unicodedata.category(char) == "Cc" for char in value):
        raise ValueError
    return value


def plan_connections(declarations):
    if not isinstance(declarations, dict):
        raise NetworkError("connections 必须是对象")
    profiles = {}
    for name, raw in declarations.items():
        if not NAME.fullmatch(name):
            raise NetworkError("无效连接名称")
        if raw is None:
            continue
        try:
            if not isinstance(raw, dict):
                raise ValueError
            kind = raw.get("type")
            if kind not in ("ethernet", "wifi", "bond", "bridge", "vlan"):
                raise ValueError
            interface = raw.get("interface")
            if not is_interface(interface) and not (kind == "wifi" and interface is None):
                raise ValueError
            profile = {"type": kind, "interface": interface}
            if kind == "wifi":
                security = raw.get("security", "wpa_psk")
                secret = raw.get("psk_secret")
                if security == "wpa_psk":
                    if not is_secret_name(secret):
                        raise ValueError
                elif security != "open" or "psk_secret" in raw:
                    raise ValueError
                priority = raw.get("autoconnect_priority", 0)
                if type(priority) is not int or not -999 <= priority <= 999:
                    raise ValueError
                profile.update(
                    ssid=wifi_ssid(raw.get("ssid")), security=security,
                    secret=secret, hidden=affirmative(raw, "hidden"), priority=priority,
                )
            if kind in ("bond", "bridge"):
                ports = sequence(raw["ports"]) if "ports" in raw else []
                if (kind == "bond" and not ports) or any(not isinstance(port, str) for port in ports):
                    raise ValueError
                profile["ports"] = ports
                if kind == "bond":
                    mode = raw.get("mode", "active_backup")
                    if mode not in ("active_backup", "lacp"):
                        raise ValueError
                    profile["mode"] = "active-backup" if mode == "active_backup" else "802.3ad"
                else:
                    profile["stp"] = affirmative(raw, "stp", True)
            if kind == "vlan":
                parent, tag = raw.get("parent"), raw.get("vlan_id")
                if not isinstance(parent, str) or type(tag) is not int or not 1 <= tag <= 4094:
                    raise ValueError
                profile.update(parent=parent, vlan_id=tag)
        except (TypeError, ValueError):
            raise NetworkError(f"连接 {name} 的参数无效") from None
        profiles[name] = profile

    parents = set()
    controllers = {}
    tags = set()
    for name, profile in profiles.items():
        if profile["type"] == "vlan":
            parent = profile["parent"]
            tag = (parent, profile["vlan_id"])
            if profiles.get(parent, {}).get("type") not in {"ethernet", "bond", "bridge"} or tag in tags:
                raise NetworkError(f"连接 {name} 的 VLAN 父连接或标签无效")
            tags.add(tag)
            parents.add(parent)
        allowed_ports = {"ethernet"} if profile["type"] == "bond" else {"ethernet", "bond", "vlan"}
        for port in profile.get("ports", []):
            if port in controllers or profiles.get(port, {}).get("type") not in allowed_ports:
                raise NetworkError(f"连接 {name} 的控制器端口无效")
            controllers[port] = name
    if parents.intersection(controllers):
        raise NetworkError("VLAN 父连接同时是控制器端口")

    for name, profile in profiles.items():
        address_default = "disabled" if name in parents or name in controllers else "auto"
        for family in (4, 6):
            key = f"ipv{family}"
            try:
                if name in controllers and key in declarations[name]:
                    raise ValueError
                profile[key] = parse_family(declarations[name].get(key, {}), family, address_default)
            except (TypeError, ValueError):
                raise NetworkError(f"连接 {name} 的 IPv{family} 参数无效") from None

    # Graph edges include controller ports and VLAN parents. The sequential
    # traversal also rejects cycles across controllers and VLANs.
    ordered = {}
    remaining = profiles.copy()
    while remaining:
        ready = [
            name for name, profile in remaining.items()
            if all(port in ordered for port in profile.get("ports", []))
            and ("parent" not in profile or profile["parent"] in ordered)
        ]
        if not ready:
            raise NetworkError("连接拓扑存在循环")
        for name in ready:
            ordered[name] = remaining.pop(name)
    return ordered, controllers


def devices():
    output = run("ip", "-json", "-details", "link", "show").stdout
    links = {link["ifname"]: link for link in json.loads(output) if is_interface(link["ifname"])}
    wireless = run("iw", "dev", required=False)
    wifi = set()
    if wireless is not None and wireless.returncode == 0:
        wifi.update(re.findall(rb"^\s*Interface ([\w.-]+)\s*$", wireless.stdout, flags=re.M))
        wifi = {name.decode("ascii") for name in wifi if name.decode("ascii") in links}
    return links, wifi


def ethernet(links, wifi):
    return sorted(
        name for name, link in links.items()
        if name not in wifi and link.get("link_type") == "ether" and "master" not in link
        and link.get("linkinfo", {}).get("info_kind") in {None, "veth"}
    )


def interface_status(interface):
    output = run("networkctl", "--json=short", "status", interface).stdout
    status = json.loads(output)
    if "Interfaces" in status:
        status = status["Interfaces"][0]
    return status


def check_manager(interfaces):
    for service in (
        "NetworkManager.service", "dhcpcd.service", "connman.service", "netctl.service",
        *(f"{service}@{interface}.service"
          for interface in interfaces for service in ("dhcpcd", "netctl-auto", "netctl-ifplugd")),
    ):
        if service_running(service):
            raise NetworkError(f"{service} 正在运行，无法接管安装接口")
    if service_active_state("systemd-networkd.service") not in {b"active", b"reloading"}:
        raise NetworkError("LiveCD 的 systemd-networkd 未运行")


def network_file(profile, is_port=False):
    ipv4, ipv6 = (profile[f"ipv{family}"] for family in (4, 6))
    auto4 = ipv4["method"] == "auto"
    auto6 = ipv6["method"] == "auto"
    dhcp = {(False, False): "no", (True, False): "ipv4", (False, True): "ipv6", (True, True): "yes"}
    lines = [
        "[Match]", f"Name={profile['interface']}",
        "[Link]", "RequiredForOnline=no",
        "[Network]", f"DHCP={dhcp[auto4, auto6]}",
        f"IPv6AcceptRA={'yes' if auto6 else 'no'}",
        f"LinkLocalAddressing={'no' if ipv6['method'] == 'disabled' else 'ipv6'}",
        "KeepConfiguration=no",
    ]
    if is_port:
        lines.append("KeepMaster=yes")
    for family in (ipv4, ipv6):
        lines.extend(f"DNS={dns}" for dns in family.get("dns", []))
    for family in (ipv4, ipv6):
        for address in family.get("addresses", []):
            lines.extend(["[Address]", f"Address={address}"])
            if family["route_metric"] is not None:
                lines.append(f"RouteMetric={family['route_metric']}")
    for section, family in (("DHCPv4", ipv4), ("DHCPv6", ipv6), ("IPv6AcceptRA", ipv6)):
        if family["method"] != "auto":
            continue
        lines.extend([f"[{section}]", f"UseDNS={'no' if family['ignore_auto_dns'] else 'yes'}"])
        if section == "DHCPv4":
            lines.extend(["UseHostname=no", "UseMTU=no"])
        if section != "DHCPv6":
            if family["never_default"]:
                lines.append("UseGateway=no")
                # Ancillary routes from DHCPv4 or IPv6 RA can also carry a
                # default. Keep the explicit routes from the declaration.
                if section == "DHCPv4":
                    lines.append("UseRoutes=no")
                else:
                    lines.append("UseRoutePrefix=no")
            if family["route_metric"] is not None:
                lines.append(f"RouteMetric={family['route_metric']}")
    for family in (ipv4, ipv6):
        for destination, gateway, route_metric in family.get("routes", []):
            lines.extend(["[Route]", f"Destination={destination}"])
            if gateway:
                lines.append(f"Gateway={gateway}")
            if route_metric is None:
                route_metric = family["route_metric"]
            if route_metric is not None:
                lines.append(f"Metric={route_metric}")
    return "\n".join(lines) + "\n"


def check_private(path, directory=False):
    mode = path.lstat()
    expected = stat.S_ISDIR if directory else stat.S_ISREG
    if not expected(mode.st_mode) or mode.st_uid != os.geteuid() or mode.st_mode & 0o077:
        raise NetworkError("网络工作目录或凭据权限无效")


def check_tmpfs(path):
    # Inspect the visible filesystem even when mounts are stacked at this path.
    fs = run("stat", "-f", "-c", "%T", "--", str(path)).stdout.strip()
    if fs != b"tmpfs":
        raise NetworkError("Wi-Fi 凭据须使用 tmpfs")


def wifi_key(path):
    try:
        check_private(path.parent, directory=True)
        check_tmpfs(path.parent)
        with os.fdopen(os.open(path, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK), "rb") as secret:
            mode = os.fstat(secret.fileno())
            if not stat.S_ISREG(mode.st_mode) or mode.st_uid != os.geteuid() or mode.st_mode & 0o077:
                raise NetworkError("Wi-Fi 敏感项权限无效")
            # Read one byte past the longest key, then check the whole tail.
            # The target allows any number of trailing CR/LF bytes.
            key = secret.read(65).rstrip(b"\r\n")
            tail = iter(lambda: secret.read(4096), b"")
            if len(key) > 64 or any(chunk.strip(b"\r\n") for chunk in tail):
                raise NetworkError("Wi-Fi 密钥须为 8–63 字节的 ASCII 口令或 64 位十六进制密钥")
            return key
    except OSError:
        raise NetworkError("Wi-Fi 敏感项不可用") from None


def wifi_config(profile, key):
    ssid = profile["ssid"].encode("utf-8")
    config = [
        "update_config=0", "network={", f"ssid={ssid.hex()}",
        f"scan_ssid={int(profile['hidden'])}",
    ]
    if profile["security"] == "open":
        config.append("key_mgmt=NONE")
    else:
        if re.fullmatch(rb"[0-9a-fA-F]{64}", key):
            psk = key.decode("ascii").lower()
        elif re.fullmatch(rb"[ -~]{8,63}", key):
            psk = hashlib.pbkdf2_hmac("sha1", key, ssid, 4096, 32).hex()
        else:
            raise NetworkError("Wi-Fi 密钥须为 8–63 字节的 ASCII 口令或 64 位十六进制密钥")
        config.extend(["key_mgmt=WPA-PSK", "proto=RSN", f"psk={psk}"])
    return "\n".join([*config, "}", ""])


class Attempt:
    def __init__(self, work, state=None):
        self.file = work / "live-network.json"
        self.state = state if state is not None else {
            "id": uuid.uuid4().hex, "virtual": [], "physical": {}, "files": [],
            "wifi": [], "resume_iwd": False,
        }
        self.label = f"dotm-live-network-{self.state['id']}"
        self.runtime = RUNTIME / self.label

    def save(self):
        temporary = self.file.with_suffix(".tmp")
        temporary.unlink(missing_ok=True)
        with temporary.open("x", encoding="utf-8") as output:
            json.dump(self.state, output)
        temporary.replace(self.file)

    def remember_link(self, interface, link):
        status = interface_status(interface)
        network_file = status.get("NetworkFile")
        # Refuse to replace addresses set by an operator or another manager.
        addresses = status.get("Addresses", [])
        if any(
            address.get("ConfigSource") == "foreign"
            and address.get("Scope") not in {"link", "host", 253, 254}
            for address in addresses
        ):
            raise NetworkError(f"接口 {interface} 有外部配置的地址")
        if any(
            route.get("ConfigSource") == "foreign" and route.get("Protocol") != 2
            for route in status.get("Routes", [])
        ):
            raise NetworkError(f"接口 {interface} 有外部配置的路由")
        if not network_file:
            raw = run("ip", "-json", "address", "show", "dev", interface).stdout
            if any(
                address.get("scope") not in {"link", "host"}
                for link in json.loads(raw) for address in link.get("addr_info", [])
            ):
                raise NetworkError(f"接口 {interface} 有外部配置的地址")
        if "master" in link:
            raise NetworkError(f"接口 {interface} 已属于其他控制器")
        self.state["physical"][interface] = {
            "index": link["ifindex"], "up": "UP" in link.get("flags", []),
            "managed": bool(network_file),
            "address_generation": link.get("inet6_addr_gen_mode"),
        }

    def virtual_link(self, profile, profiles):
        interface, kind = profile["interface"], profile["type"]
        args = ["ip", "link", "add"]
        if kind == "vlan":
            args.extend(["link", profiles[profile["parent"]]["interface"]])
        args.extend(["name", interface, "type", kind])
        if kind == "bond":
            args.extend(["mode", profile["mode"], "miimon", "100"])
        elif kind == "bridge":
            args.extend(["stp_state", str(int(profile["stp"]))])
        else:
            args.extend(["id", str(profile["vlan_id"])])
        self.create_owned_link(interface, *args)

    def create_owned_link(self, interface, *args):
        self.state["virtual"].append(interface)
        self.save()
        # ip only sets the ownership alias on an existing device. Complete
        # both operations before handling interruption, then cleanup can
        # identify the link without relying on the interface name alone.
        blocked = signal.pthread_sigmask(signal.SIG_BLOCK, {signal.SIGINT, signal.SIGTERM, signal.SIGHUP})
        try:
            run(*args)
            try:
                run("ip", "link", "set", "dev", interface, "alias", self.label)
            except NetworkError:
                self.delete_link(interface)
                raise
        finally:
            signal.pthread_sigmask(signal.SIG_SETMASK, blocked)

    def delete_link(self, interface):
        if interface in self.state["wifi"]:
            run("iw", "dev", interface, "del")
        else:
            run("ip", "link", "delete", "dev", interface)

    def apply(self, profiles, controllers, links, wifi, keys):
        configs = {
            profile["interface"]: network_file(profile, name in controllers)
            for name, profile in profiles.items()
        }
        lookups = {profile["interface"]: profile for profile in profiles.values()}
        if len(lookups) != len(profiles):
            raise NetworkError("多个连接使用同一接口")
        check_manager(lookups)
        for interface, profile in lookups.items():
            kind = profile["type"]
            if kind in VIRTUAL_TYPES:
                if interface in links:
                    raise NetworkError(f"虚拟接口 {interface} 已存在")
                continue
            if interface not in links or (kind == "wifi") != (interface in wifi):
                raise NetworkError(f"缺少与声明匹配的接口 {interface}")
            if kind == "ethernet" and interface not in ethernet(links, wifi):
                raise NetworkError(f"接口 {interface} 不是可用的有线接口")
            self.remember_link(interface, links[interface])

        if not NETWORK_DIR.exists():
            NETWORK_DIR.mkdir()
            NETWORK_DIR.chmod(0o755)
        if any(NETWORK_DIR.glob("00-dotm-live-network-*.network")):
            raise NetworkError("另一轮 LiveCD 接入仍有临时配置")
        for profile in profiles.values():
            if profile["type"] in VIRTUAL_TYPES:
                self.virtual_link(profile, profiles)
            if profile["type"] == "wifi":
                self.start_wifi(profile, wifi, keys[profile["interface"]])
        for interface, config in configs.items():
            self.state["files"].append(interface)
            self.save()
            with self.network_path(interface).open("x", encoding="utf-8") as output:
                output.write(config)
                os.fchmod(output.fileno(), 0o644)
        run("networkctl", "reload")
        for interface in configs:
            if interface_status(interface).get("NetworkFile") != str(self.network_path(interface)):
                raise NetworkError(f"networkd 未接管接口 {interface}")
        for port, controller in controllers.items():
            interface = profiles[port]["interface"]
            master = profiles[controller]["interface"]
            if profiles[controller]["type"] == "bond":
                run("ip", "link", "set", "dev", interface, "down")
            run("ip", "link", "set", "dev", interface, "master", master)
            run("ip", "link", "set", "dev", interface, "up")
        run("networkctl", "reconfigure", *configs)

    def network_path(self, interface):
        return NETWORK_DIR / f"00-{self.label}-{interface}.network"

    def wifi_unit(self, interface):
        return f"{self.label}-{interface}.service"

    def start_wifi(self, profile, wifi, key):
        interface = profile["interface"]
        for tool in ("iw", "wpa_supplicant", "systemd-run"):
            if not shutil.which(tool):
                raise NetworkError(f"缺少 Wi-Fi 工具 {tool}")
        if service_running("wpa_supplicant.service") or service_running(
            f"wpa_supplicant@{interface}.service"
        ):
            raise NetworkError("已有 wpa_supplicant 服务")
        active_iwd = service_running("iwd.service")
        for adapter in sorted(wifi if active_iwd else {interface}):
            status = run("iw", "dev", adapter, "link").stdout
            if status.strip() != b"Not connected.":
                raise NetworkError(f"无线接口 {adapter} 已有关联或状态未知")
        config = wifi_config(profile, key)
        check_tmpfs(RUNTIME)
        phy = None
        if active_iwd:
            info = run("iw", "dev", interface, "info", required=False)
            if info is not None and info.returncode == 0:
                phy = re.search(rb"^\s*wiphy ([0-9]+)\s*$", info.stdout, flags=re.M)
        self.state["wifi"].append(interface)
        self.state["resume_iwd"] = active_iwd
        self.save()
        if active_iwd:
            stop_service("iwd.service")
            if not tool_ok("ip", "link", "show", "dev", interface):
                if not phy:
                    raise NetworkError(f"无法重新创建 iwd 接口 {interface}")
                radio = f"phy{phy[1].decode('ascii')}"
                self.create_owned_link(interface, "iw", "phy", radio, "interface", "add", interface, "type", "managed")
        self.runtime.mkdir(mode=0o700)
        path = self.runtime / f"{interface}.conf"
        with path.open("x", encoding="utf-8") as output:
            output.write(config)
        run(
            "systemd-run", "--quiet", f"--unit={self.wifi_unit(interface)}", "--property=Type=exec",
            "--property=StandardOutput=null", "--property=StandardError=null", "--",
            "wpa_supplicant", "-i", interface, "-c", str(path),
        )

    def cleanup(self):
        if not self.file.exists():
            return
        if not self.has_valid_state():
            raise CleanupError("网络清理记录无效")
        wifi_stopped = False
        try:
            try:
                self.stop_wifi()
                wifi_stopped = True
            finally:
                self.cleanup_links()
        finally:
            if wifi_stopped and self.state["resume_iwd"]:
                run("systemctl", "start", "iwd.service")
        self.file.unlink()

    def stop_wifi(self):
        try:
            for interface in self.state["wifi"]:
                unit = self.wifi_unit(interface)
                if service_running(unit):
                    stop_service(unit)
        finally:
            for interface in self.state["wifi"]:
                (self.runtime / f"{interface}.conf").unlink(missing_ok=True)
            if self.runtime.exists():
                self.runtime.rmdir()

    def cleanup_links(self):
        links, _ = devices() if self.state["files"] or self.state["virtual"] else ({}, set())
        physical = {
            interface: previous for interface, previous in self.state["physical"].items()
            if links.get(interface, {}).get("ifindex") == previous["index"]
            and interface in self.state["files"]
        }
        for interface in self.state["files"]:
            self.network_path(interface).unlink(missing_ok=True)
        for interface in reversed(self.state["virtual"]):
            if links.get(interface, {}).get("ifalias") == self.label:
                self.delete_link(interface)
        if self.state["files"]:
            run("networkctl", "reload")
            for interface, previous in physical.items():
                if not previous["managed"]:
                    # Prior to the attempt these unmanaged interfaces had no
                    # global addresses. Bring down the temporary networkd lease
                    # and remove its remaining static addresses and routes.
                    run("ip", "-4", "address", "flush", "dev", interface, "scope", "global")
                    run("ip", "-6", "address", "flush", "dev", interface, "scope", "global")
                    run("ip", "-4", "route", "flush", "dev", interface)
                    for protocol in ("dhcp", "ra", "static"):
                        run("ip", "-6", "route", "flush", "dev", interface, "proto", protocol)
                    generation = previous.get("address_generation")
                    if generation in {"eui64", "none", "stable_secret", "random"}:
                        run("ip", "link", "set", "dev", interface, "addrgenmode", generation)
                else:
                    run("networkctl", "reconfigure", interface)
                run("ip", "link", "set", "dev", interface, "up" if previous["up"] else "down")
    def has_valid_state(self):
        state = self.state
        if not re.fullmatch(r"[0-9a-f]{32}", state["id"]):
            return False
        if type(state["resume_iwd"]) is not bool:
            return False
        for key in ("virtual", "files", "wifi"):
            if not isinstance(state[key], list) or not all(map(is_interface, state[key])):
                return False
        return all(
            is_interface(interface) and type(properties["index"]) is int
            and type(properties["up"]) is bool and type(properties["managed"]) is bool
            for interface, properties in state["physical"].items()
        )


def apply_attempt(work, sources, profiles, controllers, links, wifi, keys=None, wait=10):
    attempt = Attempt(work)
    keep = False
    try:
        attempt.apply(profiles, controllers, links, wifi, keys or {})
        if any(profile.get("stp") for profile in profiles.values()):
            wait = max(wait, 45)
        keep = wait_for_sources(sources, wait)
        if not keep:
            message("临时连接未能访问安装源")
        return keep
    finally:
        if not keep:
            try:
                attempt.cleanup()
            except (NetworkError, OSError, ValueError):
                raise CleanupError("无法恢复临时网络配置，请先清理后重试") from None


def choose_interface(tty, candidates):
    if not candidates:
        raise NetworkError("没有可用的接口")
    tty.write("可用接口 " + " ".join(candidates) + "\n")
    interface = prompt(tty, "接口: ")
    if interface not in candidates:
        raise NetworkError("所选接口不可用")
    return interface


def prompt(tty, label, trim=True):
    tty.write(label)
    tty.flush()
    value = tty.readline()
    if not value:
        raise EOFError
    return value.strip() if trim else value.rstrip("\r\n")


def static_declaration(tty, interface, kind="ethernet"):
    result = {"type": kind, "interface": interface}
    for family in (4, 6):
        key = f"ipv{family}"
        address = prompt(tty, f"IPv{family} 地址/CIDR（回车跳过）: ")
        result[key] = {"method": "disabled"}
        if not address:
            continue
        result[key].update(method="manual", addresses=address)
        gateway = prompt(tty, f"IPv{family} 网关（可选）: ")
        dns = prompt(tty, f"IPv{family} DNS（空格分隔，可选）: ")
        if gateway:
            result[key]["gateway"] = gateway
        if dns:
            result[key]["dns"] = dns.split()
    if all(result[key]["method"] == "disabled" for key in ("ipv4", "ipv6")):
        raise NetworkError("至少输入一个静态地址")
    return result


def interactive_wifi(tty, wifi):
    interface = choose_interface(tty, sorted(wifi))
    if service_running("iwd.service"):
        run("iwctl", "--dont-ask", "station", interface, "scan")
        time.sleep(1)
        scan = run("iwctl", "--dont-ask", "station", interface, "get-networks").stdout
    else:
        scan = run("iw", "dev", interface, "scan").stdout
    # Remove terminal escape sequences and control characters from scan output.
    scan = re.sub(rb"\x1b\[[0-?]*[ -/]*[@-~]", b"", scan)
    tty.write("".join(char for char in scan.decode("utf-8", "replace") if char == "\n" or char.isprintable()))
    ssid = prompt(tty, "SSID: ", trim=False)
    security = prompt(tty, "安全类型 [open/wpa_psk]（默认 wpa_psk）: ") or "wpa_psk"
    hidden = prompt(tty, "隐藏网络 [y/N]: ").casefold() in ("y", "yes")
    profile = {
        "type": "wifi", "interface": interface, "ssid": ssid, "security": security, "hidden": hidden,
    }
    if security == "wpa_psk":
        # Shape validation requires a reference. The interactive secret never
        # receives a file or name and is read only through the terminal.
        profile["psk_secret"] = "interactive"
    profiles, controllers = plan_connections({"wifi": profile})
    key = b""
    if security == "wpa_psk":
        with warnings.catch_warnings():
            warnings.simplefilter("error", getpass.GetPassWarning)
            key = getpass.getpass("Wi-Fi 口令: ", stream=tty).encode("utf-8")
    return profiles, controllers, {interface: key}


def declared(work, source_dir, sources, declarations, links, wifi):
    profiles, controllers = plan_connections(declarations)
    if not profiles:
        raise NetworkError("没有声明可用于接入的连接")
    wired = {name: profile for name, profile in profiles.items() if profile["type"] != "wifi"}
    if wired:
        try:
            if apply_attempt(work, sources, wired, controllers, links, wifi):
                return True
        except CleanupError:
            raise
        except NetworkError as error:
            message(str(error))
    wireless = [profile for profile in profiles.values() if profile["type"] == "wifi"]
    for profile in sorted(wireless, key=lambda candidate: -candidate["priority"]):
        candidates = [profile["interface"]] if profile["interface"] else sorted(wifi)
        if not candidates:
            message("没有与声明匹配的无线接口")
        for interface in candidates:
            if interface not in wifi:
                message(f"缺少与声明匹配的无线接口 {interface}")
                continue
            try:
                key = wifi_key(source_dir / "secrets" / profile["secret"]) if profile["secret"] else b""
                if apply_attempt(
                    work, sources, {"wifi": {**profile, "interface": interface}}, {}, links, wifi,
                    {interface: key}, wait=20,
                ):
                    return True
            except CleanupError:
                raise
            except NetworkError as error:
                message(str(error))
    return False


def dhcp(work, sources, links, wifi, selected=None):
    candidates = ethernet(links, wifi)
    if selected is not None:
        candidates = [selected]
    else:
        candidates = [
            name for name in candidates
            if "LOWER_UP" in links[name].get("flags", []) or "UP" not in links[name].get("flags", [])
        ]
    for interface in candidates:
        profiles, controllers = plan_connections({"dhcp": {"type": "ethernet", "interface": interface}})
        try:
            message(f"尝试接口 {interface} 的 DHCP")
            if apply_attempt(work, sources, profiles, controllers, links, wifi):
                return True
        except CleanupError:
            raise
        except NetworkError as error:
            message(str(error))
    return False


def cleanup_pending(work):
    check_private(work, directory=True)
    path = work / "live-network.json"
    if path.exists() or path.is_symlink():
        check_private(path)
        state = read_json(path)
        if not isinstance(state, dict) or not isinstance(state.get("id"), str):
            raise CleanupError("网络清理记录无效")
        Attempt(work, state).cleanup()


@contextlib.contextmanager
def network_lock():
    fd = os.open(RUNTIME / "dotm-live-network.lock", os.O_RDWR | os.O_CREAT | os.O_NOFOLLOW, 0o600)
    with os.fdopen(fd, "rb+") as handle:
        try:
            fcntl.flock(handle, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except BlockingIOError:
            raise NetworkError("另一轮 LiveCD 接入正在运行") from None
        yield


def connect(source_dir, work):
    data = read_json(source_dir / "network.json")
    sources = effective_sources(parse_sources(data), data.get("arch_mirror"))
    if probe(sources):
        message("已可访问安装源")
        return 0
    with network_lock():
        return connect_interactively(source_dir, work, sources, data.get("connections", {}))


def connect_interactively(source_dir, work, sources, declarations):
    cleanup_pending(work)
    try:
        links, wifi = devices()
        if dhcp(work, sources, links, wifi):
            return 0
    except CleanupError:
        raise
    except NetworkError as error:
        message(str(error))

    try:
        tty = io.TextIOWrapper(open("/dev/tty", "r+b", buffering=0), encoding="utf-8", write_through=True)
    except OSError:
        raise NetworkError("安装源不可达且没有交互终端") from None
    with tty:
        while True:
            tty.write(MENU)
            choice = prompt(tty, "选择 [1-7]: ")
            if choice == "6":
                return 20
            if choice == "7":
                return 1
            try:
                if choice == "5":
                    subprocess.run(
                        ["bash", "--noprofile", "--norc", "-i"],
                        stdin=tty, stdout=tty, stderr=tty, check=False,
                        env={**os.environ, "PS1": "dotm-live# ", "HISTFILE": "/dev/null"},
                    )
                    if probe(sources):
                        return 0
                    continue
                if choice not in {"1", "2", "3", "4"}:
                    tty.write("请选择菜单中的编号\n")
                    continue
                links, wifi = devices()
                if choice == "1":
                    if declared(work, source_dir, sources, declarations, links, wifi):
                        return 0
                elif choice == "2":
                    interface = choose_interface(tty, ethernet(links, wifi))
                    if dhcp(work, sources, links, wifi, interface):
                        return 0
                elif choice == "3":
                    interface = choose_interface(tty, ethernet(links, wifi))
                    profiles, controllers = plan_connections({"static": static_declaration(tty, interface)})
                    if apply_attempt(work, sources, profiles, controllers, links, wifi):
                        return 0
                else:
                    profiles, controllers, keys = interactive_wifi(tty, wifi)
                    if apply_attempt(work, sources, profiles, controllers, links, wifi, keys, wait=20):
                        return 0
            except CleanupError:
                raise
            except (NetworkError, getpass.GetPassWarning) as error:
                message(str(error))


def interrupted(_signal_number, _frame):
    raise KeyboardInterrupt


def main():
    signal.signal(signal.SIGTERM, interrupted)
    signal.signal(signal.SIGHUP, interrupted)
    os.umask(0o077)
    try:
        if sys.argv[1] == "connect" and len(sys.argv) == 4:
            return connect(Path(sys.argv[2]), Path(sys.argv[3]))
        if sys.argv[1] == "cleanup" and len(sys.argv) == 3:
            work = Path(sys.argv[2])
            if (work / "live-network.json").exists():
                with network_lock():
                    cleanup_pending(work)
            return 0
        raise NetworkError("无效的 LiveCD 网络模块调用")
    except NetworkError as error:
        message(str(error))
    except (KeyboardInterrupt, EOFError):
        message("已退出 LiveCD 网络连接")
    except (OSError, ValueError, TypeError, KeyError, IndexError):
        message("LiveCD 网络模块无法读取配置或完成操作")
    return 1


if __name__ == "__main__":
    sys.exit(main())
