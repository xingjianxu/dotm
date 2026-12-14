"""Run the rendered client and its validators against a local IMNU fixture."""

from contextlib import contextmanager
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import subprocess
import sys
from threading import Event, Thread
from urllib.parse import parse_qs, urlsplit


USERNAME = "fixture-operator"
PASSWORD = "fixture-paß! &+% \"'\\"
AUTHORIZATION = "fixture-authorization-value"
DYNAMIC_IP = "192.0.2.8"
QUERY = {
    "nasip": "192.0.2.1",
    "url": "http://127.0.0.1/query?value=a%20b&test=2",
    "wlanacname": "fixture wlan+name",
    "ssid": "fixture campus",
    "mac": "0123456789ab",
}
FORM = {field: f"opaque fixture {field}" for field in QUERY}
REFERER_URL = "http://127.0.0.1/referrer?fixture=1"


class PortalRequest(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def reply(self, status, body):
        self.send_response(status)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        try:
            self.wfile.write(body)
        except (BrokenPipeError, ConnectionResetError):
            # The timeout case deliberately closes the connection before the reply.
            pass

    def do_GET(self):
        self.server.requests.append(("GET", self.path, self.headers))
        if self.server.scenario == "missing":
            self.reply(200, b'{"data":{"authForm":{}}}')
        elif self.server.scenario == "malformed":
            self.reply(200, f"invalid JSON {AUTHORIZATION}".encode())
        elif self.server.scenario == "large":
            self.reply(200, b"x" * (256 * 1024 + 1))
        elif self.server.scenario == "timeout":
            self.server.finished.wait(5)
            self.reply(500, b"{}")
        else:
            self.reply(200, json.dumps({
                "data": {"authForm": {"wlanuserip": DYNAMIC_IP}},
            }).encode())

    def do_POST(self):
        payload = self.rfile.read(int(self.headers["Content-Length"]))
        self.server.requests.append(("POST", self.path, self.headers, json.loads(payload)))
        # Echo fake values in the response to exercise diagnostic redaction.
        message = f"{USERNAME} {PASSWORD} {AUTHORIZATION}"
        scenario = self.server.scenario
        if scenario == "redirect":
            self.send_response(307)
            self.send_header("Location", self.server.redirect)
            self.send_header("Content-Length", "0")
            self.end_headers()
        elif scenario == "http-auth":
            self.reply(403, json.dumps({"message": message}).encode())
        elif scenario == "http-error":
            self.reply(503, json.dumps({"message": message}).encode())
        else:
            code = {"denied": 1201, "string-code": "1200"}.get(scenario, 1200)
            self.reply(200, json.dumps({"code": code, "message": message}).encode())


@contextmanager
def portal():
    with ThreadingHTTPServer(("127.0.0.1", 0), PortalRequest) as server:
        server.requests = []
        server.finished = Event()
        server.scenario = "success"
        server.origin = f"http://127.0.0.1:{server.server_port}"
        thread = Thread(target=server.serve_forever, daemon=True)
        thread.start()
        try:
            yield server
        finally:
            server.finished.set()
            server.shutdown()
            thread.join()


def assert_result(result, expected):
    output = result.stdout + result.stderr
    assert result.returncode == expected, (expected, result.returncode, output)
    for secret in (USERNAME, PASSWORD, AUTHORIZATION, DYNAMIC_IP):
        assert secret not in output, "login diagnostics exposed a fixture value"
    assert "Traceback (most recent call last)" not in output


def exercise_validators(root, validators, site):
    staged = root / "staged"
    credentials = f"{USERNAME}\n{PASSWORD}\n"
    valid_site = json.dumps(site, ensure_ascii=False)
    for index, valid, invalid in [
        (0, credentials, [USERNAME, f"{USERNAME}\n\n", credentials + "extra\n"]),
        (1, valid_site, [
            valid_site.replace('"authorization":', '"unknown":'),
            json.dumps({**site, "authorization": f"{AUTHORIZATION}\r\nInjected: value"}),
            json.dumps({**site, "origin": f"{site['origin']}/extra-path"}),
        ]),
    ]:
        command = [sys.executable, *validators[index], str(staged)]
        staged.write_text(valid, encoding="utf-8")
        result = subprocess.run(command, capture_output=True, text=True, timeout=5)
        assert_result(result, 0)

        for value in invalid:
            staged.write_text(value, encoding="utf-8")
            result = subprocess.run(command, capture_output=True, text=True, timeout=5)
            assert_result(result, 78)


def exercise_login(root, server, redirect):
    def login(scenario, status, request_methods, timeout="2"):
        server.scenario = scenario
        server.requests.clear()
        result = subprocess.run(
            [sys.executable, "-I", str(root / "login.py"), "--timeout", timeout],
            env={**os.environ, "CREDENTIALS_DIRECTORY": str(root)},
            capture_output=True,
            text=True,
            timeout=8,
        )
        assert_result(result, status)
        assert [request[0] for request in server.requests] == request_methods

    both = ["GET", "POST"]
    login("success", 0, both)
    _, path, _ = server.requests[0]
    initial_request = urlsplit(path)
    assert initial_request.path == "/api/loginForWebVue"
    assert parse_qs(initial_request.query) == {
        key: [value]
        for key, value in {**QUERY, "t": "wireless-v2-plain", "wlanuserip": "127.0.0.1"}.items()
    }
    _, path, headers, payload = server.requests[1]
    assert path == "/api/loginVue/do"
    assert headers["Origin"] == server.origin
    assert headers["Authorization"] == AUTHORIZATION
    assert headers.get_content_type() == "application/json"
    referer = urlsplit(headers["Referer"])
    assert referer.path == "/portal/login"
    assert parse_qs(referer.query)["url"] == [REFERER_URL]
    assert payload == {
        **FORM,
        "wlanuserip": DYNAMIC_IP,
        "username": USERNAME,
        "pwd": PASSWORD,
        "t": "wireless-v2-plain",
        "snmpAgentIp": None,
        "serviceId": None,
        "validCode": None,
        "validCodeFlag": False,
        "iarmdst": None,
        "clientmac": None,
    }

    login("denied", 77, both)
    login("http-auth", 77, both)
    login("http-error", 75, both)
    login("string-code", 75, both)
    login("missing", 75, ["GET"])
    login("malformed", 75, ["GET"])
    login("large", 75, ["GET"])
    server.redirect = redirect.origin + "/unexpected-redirect"
    login("redirect", 75, both)
    assert not redirect.requests
    login("timeout", 75, ["GET"], timeout="1")
    server.finished.set()

    (root / "credentials").write_text(USERNAME, encoding="utf-8")
    login("config-error", 78, [])


if __name__ == "__main__":
    workspace = Path(sys.argv[1])
    validator_commands = json.loads(sys.argv[2])
    with portal() as mock, portal() as redirect_mock:
        site = {
            "origin": mock.origin,
            "authorization": AUTHORIZATION,
            "query": QUERY,
            "form": FORM,
            "referer_url": REFERER_URL,
        }
        (workspace / "credentials").write_text(f"{USERNAME}\n{PASSWORD}\n", encoding="utf-8")
        (workspace / "site.json").write_text(json.dumps(site), encoding="utf-8")
        exercise_validators(workspace, validator_commands, site)
        exercise_login(workspace, mock, redirect_mock)
