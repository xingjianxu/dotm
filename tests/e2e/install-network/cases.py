from contextlib import contextmanager
import hashlib
from http.server import SimpleHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import shutil
import ssl
import subprocess
import sys
import tempfile
from threading import Thread

from pty_run import run


MODULE = Path(sys.argv[1]).resolve()
MENU = '选择 [1-7]: '.encode()


def command(*args):
    return subprocess.check_output(args, text=True)


@contextmanager
def https_source(work):
    class Handler(SimpleHTTPRequestHandler):
        def __init__(self, *args, **kwargs):
            super().__init__(*args, directory=work, **kwargs)

        def log_message(self, *_args):
            pass

    (work / "source").write_text("test install source\n")
    cert, key = work / "cert", work / "key"
    subprocess.run(["openssl", "req", "-x509", "-newkey", "rsa:2048", "-nodes", "-days", "1",
                    "-subj", "/CN=127.0.0.1", "-addext", "subjectAltName=IP:127.0.0.1",
                    "-keyout", key, "-out", cert], check=True, capture_output=True)
    server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    context.load_cert_chain(cert, key)
    server.socket = context.wrap_socket(server.socket, server_side=True)
    thread = Thread(target=server.serve_forever, daemon=True)
    thread.start()
    try:
        yield f"https://127.0.0.1:{server.server_port}/source", cert
    finally:
        server.shutdown()
        thread.join()
        server.server_close()


class Case:
    def __init__(self, root, name, sources, connections=None):
        self.root = root / name
        self.config = self.root / "input"
        self.work = self.root / "work"
        self.mocks = self.root / "bin"
        self.events = self.root / "events"
        for path in [self.config, self.work, self.mocks]:
            path.mkdir(mode=0o700, parents=True)
        (self.config / "network.json").write_text(json.dumps({
            "schema": 1, "sources": sources, "connections": connections or {}
        }))
        self.env = os.environ.copy()
        self.env.update(PATH=f"{self.mocks}:{self.env['PATH']}", DOTM_TEST_NET_CASE=str(self.root),
                        LC_ALL="C", NO_PROXY="*", no_proxy="*")
        for name in ("HTTP_PROXY", "HTTPS_PROXY", "ALL_PROXY", "http_proxy", "https_proxy", "all_proxy"):
            self.env.pop(name, None)

    def tool(self, name, script):
        path = self.mocks / name
        path.write_text("#!/usr/bin/env bash\nset -eu\n"
                        "root=$DOTM_TEST_NET_CASE\n"
                        f"printf '%s\\n' {name!r} >> \"$root/events\"\n" + script + "\n")
        path.chmod(0o700)

    def calls(self):
        return self.events.read_text().splitlines() if self.events.exists() else []

    def execute(self, code, *, status=0, conversation=(), secret=b""):
        try:
            actual, output = run(["bash", "-x", "-c", 'source "$1"\ncd "$DOTM_TEST_NET_CASE"\n' + code,
                                  "net-case", str(MODULE), str(self.config), str(self.work)],
                                 self.env, conversation, secret)
        except AssertionError as error:
            diagnostics = self.root / "ip-errors"
            if diagnostics.exists():
                raise AssertionError(f"{error}\n{diagnostics.read_text()}") from None
            raise
        assert actual == status, f"wanted {status}, got {actual}\n{output.decode(errors='replace')}"
        return output

    def mocked_network(self, reconfigure="true", reload="true"):
        self.tool("curl", '[[ -e "$root/reachable" ]] || exit 7; printf 200')
        self.tool("networkctl", '''
          if [[ "$1" == --json=short ]]; then
              shopt -s nullglob
              files=(/run/systemd/network/00-dotm-live-network-*-"$3".network)
              if (( ${#files[@]} == 1 )); then
                  printf '{"NetworkFile":"%s"}\\n' "${files[0]}"
              else
                  echo '{}'
              fi
          elif [[ "$1" == reload ]]; then
              ''' + reload + '''
          elif [[ "$1" == reconfigure ]]; then
              ''' + reconfigure + '''
          fi''')
        self.tool("resolvectl", "exit 0")
        self.tool("systemctl", '''
            if [[ $1 == show ]]; then
                if [[ ${*: -1} == systemd-networkd.service ]]; then echo active; else echo inactive; fi
            elif [[ $1 == is-active && ${*: -1} != systemd-networkd.service ]]; then
                exit 3
            fi
        ''')


def existing_source(root):
    subprocess.run(["ip", "link", "set", "lo", "up"], check=True)
    with https_source(root) as (source, cert):
        case = Case(root, "existing", [source])
        case.env["CURL_CA_BUNDLE"] = str(cert)
        for tool in ("networkctl", "resolvectl", "systemctl", "systemd-run", "iwctl"):
            case.tool(tool, "exit 98")
        before = command("ip", "-json", "-details", "link", "show")
        case.execute('live_network_connect "$2" "$3"')
        assert case.calls() == [], case.calls()
        assert command("ip", "-json", "-details", "link", "show") == before
        print("existing source: healthy HTTPS source reused without network rewrites")


def create_veth_pair():
    subprocess.run(["ip", "link", "add", "dotmtest0", "type", "veth", "peer", "name", "dotmtest1"], check=True)
    subprocess.run(["ip", "link", "set", "dotmtest1", "up"], check=True)
    subprocess.run(["ip", "link", "set", "dotmtest0", "up"], check=True)


def menu_cases(root):
    links = command("ip", "-json", "-details", "link", "show")
    for choice, expected, label in ((b"6", 20, "offline"), (b"7", 1, "exit")):
        case = Case(root, label, ["https://127.0.0.1:9/source"])
        case.mocked_network()
        case.execute('live_network_connect "$2" "$3"', status=expected,
                     conversation=[(MENU, choice)])
        assert case.calls().count("curl") >= 2, case.calls()
        assert "networkctl" in case.calls(), case.calls()
        assert list(Path("/run/systemd/network").iterdir()) == []
        assert command("ip", "-json", "-details", "link", "show") == links
        print(f"no DHCP response: menu selection {label} returned {expected} and recovered state")


def manual_shell(root):
    case = Case(root, "shell", ["https://127.0.0.1:9/source"])
    case.mocked_network()
    case.execute('live_network_connect "$2" "$3"', conversation=[
        (MENU, b"5"), (b"dotm-live# ", b'touch "$DOTM_TEST_NET_CASE/reachable"; exit')
    ])
    assert case.calls().count("curl") >= 2, case.calls()
    print("temporary shell: installation source was checked again after operator changes")


def verify_cleanup(case):
    assert not list(Path("/run/systemd/network").iterdir())
    assert not (case.work / "live-network.json").exists()


def static_case(root):
    case = Case(root, "static", ["https://127.0.0.1:9/source"])
    case.mocked_network('''
        shopt -s nullglob
        for file in /run/systemd/network/*-dotmtest0.network; do
            if grep -Fxq Address=192.0.2.11/24 "$file"; then
                grep -Fxq Gateway=192.0.2.1 "$file"
                grep -Fxq DNS=192.0.2.53 "$file"
                ip address add 192.0.2.11/24 dev dotmtest0
                touch "$root/reachable"
                exit 0
            fi
        done
        exit 1
    ''')
    case.execute('''
        set -e
        live_network_connect "$2" "$3"
        ip -4 address show dev dotmtest0 | grep -F 192.0.2.11/24
        live_network_cleanup "$3"
    ''', conversation=[
        (MENU, b"3"), ("接口: ".encode(), b"dotmtest0"),
        ("IPv4 地址/CIDR（回车跳过）: ".encode(), b"192.0.2.11/24"),
        ("IPv4 网关（可选）: ".encode(), b"192.0.2.1"),
        ("IPv4 DNS（空格分隔，可选）: ".encode(), b"192.0.2.53"),
        ("IPv6 地址/CIDR（回车跳过）: ".encode(), b""),
    ])
    assert "192.0.2.11" not in command("ip", "-4", "address", "show", "dev", "dotmtest0")
    verify_cleanup(case)
    print("static address: terminal input rendered IPv4 address, gateway and DNS, then cleaned up")


def topology_case(root, fail_reconfigure):
    name = "topology-rollback" if fail_reconfigure else "topology"
    case = Case(root, name, ["https://127.0.0.1:9/source"], {
        "bridge": {"type": "bridge", "interface": "dotmtestbr", "ports": ["tagged"], "stp": False},
        "tagged": {"type": "vlan", "interface": "dotmtestvlan", "parent": "bond", "vlan_id": 17},
        "bond": {"type": "bond", "interface": "dotmtestbond", "ports": ["wire"]},
        "wire": {"type": "ethernet", "interface": "dotmtest0"},
    })
    case.env["DOTM_TEST_REAL_IP"] = shutil.which("ip")
    case.tool("ip", '''
        err=$(mktemp "$root/ip-stderr.XXXXXX")
        if "$DOTM_TEST_REAL_IP" "$@" 2> "$err"; then
            rm "$err"
        else
            status=$?
            printf 'ip %s\\n' "$*" >> "$root/ip-errors"
            cat "$err" >> "$root/ip-errors"
            rm "$err"
            exit "$status"
        fi
    ''')
    case.mocked_network('''
        if [[ " $* " == *" dotmtestbr "* ]]; then
            ip -d link show dev dotmtest0 | grep -Fq ' master dotmtestbond '
            ip -d link show dev dotmtestvlan | grep -Fq ' master dotmtestbr '
            ip -d link show dev dotmtestvlan | grep -Fq ' id 17 '
            touch "$root/topology-present"
            ''' + ('exit 71' if fail_reconfigure else 'touch "$root/reachable"; exit 0') + '''
        fi
        exit 7
    ''', reload='''
        if ip link show dev dotmtestbond >/dev/null 2>&1; then
            ip link set dev dotmtestbond up
        fi
    ''')
    if fail_reconfigure:
        case.execute('live_network_connect "$2" "$3"', status=20,
                     conversation=[(MENU, b"1"), (MENU, b"6")])
    else:
        case.execute('''
            set -e
            live_network_connect "$2" "$3"
            test -f "$3/live-network.json"
            live_network_cleanup "$3"
            live_network_cleanup "$3"
        ''', conversation=[(MENU, b"1")])
    assert (case.root / "topology-present").exists(), case.calls()
    links = {item["ifname"]: item for item in json.loads(command("ip", "-json", "link", "show"))}
    assert not {"dotmtestbond", "dotmtestvlan", "dotmtestbr"} & links.keys()
    assert "master" not in links["dotmtest0"]
    verify_cleanup(case)
    print(f"{name}: real Bond → VLAN → bridge via veth and cleanup")


def wifi_cases(root, scenarios=("declared", "interactive", "cleanup-retry", "oversized-secret")):
    ssid = "$(touch injected)"
    key = b"Wi-Fi test only $() \"'\\"
    psk = hashlib.pbkdf2_hmac("sha1", key, ssid.encode(), 4096, 32).hex().encode()
    for scenario in scenarios:
        use_declaration = scenario != "interactive"
        declaration = {"wireless": {"type": "wifi", "interface": "dotmtest0", "ssid": ssid,
                                    "hidden": True, "psk_secret": "radio"}}
        case = Case(root, f"wifi-{scenario}",
                    ["https://127.0.0.1:9/source"], declaration if use_declaration else None)
        if use_declaration:
            secrets = case.config / "secrets"
            secrets.mkdir(mode=0o700)
            value = key if scenario != "oversized-secret" else key.ljust(4097, b"\n") + b"trailing-data"
            (secrets / "radio").write_bytes(value)
        case.mocked_network()
        case.tool("iw", '''
            if [[ $# == 1 ]]; then
                printf 'Interface dotmtest0\\nInterface dotmtest1\\n'
            elif [[ ${3:-} == link ]]; then
                echo 'Not connected.'
            else
                echo 'test Wi-Fi scan'
            fi
        ''')
        case.tool("wpa_supplicant", "exit 99")
        case.tool("systemctl", '''
            unit=${*: -1}
            case "$1" in
                show|is-active)
                    state=inactive
                    if [[ $unit == dotm-live-network-*.service && -e $root/query-unavailable ]]; then
                        exit 124
                    fi
                    if [[ $unit == systemd-networkd.service ||
                          ( $unit == iwd.service && -e $root/iwd-running ) ||
                          ( $unit == dotm-live-network-*.service && -e $root/wifi-running ) ]]; then
                        state=active
                    fi
                    if [[ $1 == show ]]; then
                        echo "$state"
                    elif [[ $state == inactive ]]; then
                        exit 3
                    fi
                    ;;
                stop)
                    if [[ $unit == iwd.service ]]; then rm "$root/iwd-running"; else rm "$root/wifi-running"; fi
                    ;;
                start) [[ $unit == iwd.service ]] && touch "$root/iwd-running" ;;
            esac
        ''')
        (case.root / "expected-key").write_bytes(key)
        (case.root / "expected.conf").write_bytes(
            f"ssid={ssid.encode().hex()}\nscan_ssid=1\n".encode() + b"psk=" + psk + b"\n"
        )
        case.tool("systemd-run", '''
            [[ ! -e $root/iwd-running ]]
            args=$(printf '%s\\n' "$@")
            grep -Fxq -- '--property=StandardOutput=null' <<< "$args"
            grep -Fxq -- '--property=StandardError=null' <<< "$args"
            if grep -Fq -- "$(cat "$root/expected-key")" <<< "$args"; then exit 99; fi
            if grep -Fq -- "$(sed -n 's/^psk=//p' "$root/expected.conf")" <<< "$args"; then exit 99; fi
            config=${*: -1}
            [[ $config == /run/dotm-live-network-*/dotmtest0.conf ]]
            [[ $(stat -c %a "$config") == 600 && $(stat -c %a "${config%/*}") == 700 ]]
            ! grep -Fq -- "$(cat "$root/expected-key")" "$config"
            while IFS= read -r setting; do grep -Fxq -- "$setting" "$config"; done < "$root/expected.conf"
            touch "$root/wifi-running" "$root/reachable"
        ''')
        conversation = [(MENU, b"1")] if use_declaration else [
            (MENU, b"4"), ("接口: ".encode(), b"dotmtest0"), (b"SSID: ", ssid.encode()),
            ("安全类型 [open/wpa_psk]（默认 wpa_psk）: ".encode(), b""),
            ("隐藏网络 [y/N]: ".encode(), b"y"), ("Wi-Fi 口令: ".encode(), key),
        ]
        if scenario == "oversized-secret":
            case.execute('live_network_connect "$2" "$3"', status=20,
                         conversation=[*conversation, (MENU, b"6")], secret=key)
            assert "systemd-run" not in case.calls()
            verify_cleanup(case)
            print("oversized Wi-Fi secret: data after 4097-byte valid-looking prefix rejected")
            continue
        script = '''
            set -e
            live_network_connect "$2" "$3"
            python3 - "$3/live-network.json" <<'PY'
import json
from pathlib import Path
import sys

state = Path(sys.argv[1]).read_text()
key = Path("expected-key").read_text()
digest = Path("expected.conf").read_text().split("psk=", 1)[1].strip()
assert key not in state and json.dumps(key)[1:-1] not in state and digest not in state
PY
        '''
        if scenario == "cleanup-retry":
            (case.root / "iwd-running").touch()
            script += '''
                touch query-unavailable
                if live_network_cleanup "$3"; then
                    echo 'Wi-Fi cleanup succeeded despite an unavailable unit query' >&2
                    exit 99
                fi
                test -f "$3/live-network.json"
                test -e wifi-running
                test ! -e iwd-running
                if compgen -G '/run/dotm-live-network-*/dotmtest0.conf' >/dev/null; then exit 99; fi
                rm query-unavailable
                live_network_cleanup "$3"
                test -e iwd-running
            '''
        else:
            script += 'live_network_cleanup "$3"'
        output = case.execute(script, conversation=conversation, secret=key)
        assert psk not in output, "derived Wi-Fi key appeared in PTY output or shell trace"
        assert case.calls().count("systemd-run") == 1 and "wpa_supplicant" not in case.calls()
        assert not (case.root / "injected").exists() and not (case.root / "wifi-running").exists()
        assert not list(Path("/run").glob("dotm-live-network-*"))
        verify_cleanup(case)
        if scenario == "cleanup-retry":
            print("Wi-Fi cleanup: failed unit query kept retry state, and iwd resumed only after retry succeeded")
        else:
            print(f"{scenario} Wi-Fi: hidden WPA2, literal SSID, private configuration and clean terminal trace")


if __name__ == "__main__":
    with tempfile.TemporaryDirectory(prefix="dotm-network-test-", dir="/run") as temp:
        root = Path(temp)
        existing_source(root)
        create_veth_pair()
        menu_cases(root)
        manual_shell(root)
        static_case(root)
        topology_case(root, fail_reconfigure=False)
        topology_case(root, fail_reconfigure=True)
        wifi_cases(root)
