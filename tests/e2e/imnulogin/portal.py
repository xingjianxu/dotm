"""Loopback-only IMNU portal fixture for the disposable Arch target."""
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
from pathlib import Path
import time
from urllib.parse import parse_qs, urlsplit


SITE = {
    "origin": "http://127.0.0.1:18765",
    "authorization": "imnu-fixture-portal-authorization-initial",
    "query": {
        "wlanacname": "fixture NAS & LAN",
        "ssid": "fixture SSID / 校园",
        "nasip": "192.0.2.42",
        "mac": "020000000042",
        "url": "http://portal.example.invalid/?x=1&y=2",
    },
    "form": {key: f"fixture-encoded-{key}" for key in ("wlanacname", "ssid", "nasip", "mac", "url")},
    "referer_url": "http://portal.example.invalid/redirect?test=+",
}
USERNAME = "imnu-fixture-username"
PASSWORD = r'imnu-fixture-password-initial:"\雪!+$'
ROTATED_PASSWORD = r'imnu-fixture-password-rotated:"\雪!+$'
ROTATED_AUTHORIZATION = "imnu-fixture-portal-authorization-rotated"
DYNAMIC_TOKEN = 'fixture-token+/"'
PORTAL_TYPE = "wireless-v2-plain"
RESPONSE_MARKER = "imnu-fixture-response-must-stay-private"


def event(message):
    with Path("events").open("a", encoding="ascii") as log:
        print(message, file=log)


def mode():
    return Path("mode").read_text().strip()


class Portal(BaseHTTPRequestHandler):
    def log_message(self, *_args):
        pass

    def reply(self, body, status=200, headers=None):
        self.send_response(status)
        self.send_header("Content-Length", str(len(body)))
        for name, value in (headers or {}).items():
            self.send_header(name, value)
        self.end_headers()
        try:
            self.wfile.write(body)
        except (BrokenPipeError, ConnectionResetError):
            pass

    def reply_json(self, data, status=200):
        self.reply(json.dumps(data).encode(), status)

    def do_GET(self):
        path = urlsplit(self.path)
        if path.path == "/ready":
            self.reply(b"ready")
            return
        expected = {
            **SITE["query"],
            "wlanuserip": self.client_address[0],
            "t": PORTAL_TYPE,
        }
        if (path.path != "/api/loginForWebVue"
                or parse_qs(path.query) != {key: [value] for key, value in expected.items()}
                or self.headers.get("Authorization") is not None):
            event("unexpected-get")
            self.reply(b"", 400)
            return
        current = mode()
        event(f"get-{current}")
        if current == "retry-once":
            Path("mode").write_text("ok\n")
            self.reply_json({"message": RESPONSE_MARKER}, 503)
        elif current == "malformed":
            self.reply(RESPONSE_MARKER.encode())
        elif current == "missing-token":
            self.reply_json({"data": {"authForm": {}}, "message": RESPONSE_MARKER})
        elif current == "oversize":
            self.reply(RESPONSE_MARKER.encode() * 10_000)
        elif current == "redirect":
            self.reply(b"", 302, {"Location": "/unexpected-redirect"})
        elif current == "timeout":
            time.sleep(6)
            self.reply_json({})
        else:
            self.reply_json({"data": {"authForm": {"wlanuserip": DYNAMIC_TOKEN}}})

    def do_POST(self):
        current = mode()
        expected = {
            **SITE["form"],
            "username": USERNAME,
            "pwd": ROTATED_PASSWORD if current == "rotated" else PASSWORD,
            "wlanuserip": DYNAMIC_TOKEN,
            "t": PORTAL_TYPE,
            "snmpAgentIp": None,
            "serviceId": None,
            "validCode": None,
            "validCodeFlag": False,
            "iarmdst": None,
            "clientmac": None,
        }
        try:
            submitted = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
            referer = urlsplit(self.headers["Referer"])
        except (ValueError, TypeError):
            event("invalid-post")
            self.reply(b"", 400)
            return
        expected_query = {
            **SITE["query"],
            "url": SITE["referer_url"],
            "wlanuserip": self.client_address[0],
            "t": PORTAL_TYPE,
        }
        if (self.path != "/api/loginVue/do"
                or self.headers.get("Authorization") != (
                    ROTATED_AUTHORIZATION if current == "rotated" else SITE["authorization"]
                )
                or self.headers.get("Origin") != SITE["origin"]
                or self.headers.get("Cookie") != "failCounter=0"
                or self.headers.get("Content-Type") != "application/json"
                or f"{referer.scheme}://{referer.netloc}" != SITE["origin"]
                or referer.path != "/portal/login"
                or parse_qs(referer.query) != {key: [value] for key, value in expected_query.items()}
                or submitted != expected
                or submitted["validCodeFlag"] is not False):
            event("unexpected-post")
            self.reply_json({"code": 1399, "message": RESPONSE_MARKER})
            return
        event(f"post-{current}")
        if current == "hold":
            time.sleep(2)
        code = {"reject": 1300, "invalid-code": "1200"}.get(current, 1200)
        self.reply_json({"code": code, "message": RESPONSE_MARKER})


if __name__ == "__main__":
    import sys

    if len(sys.argv) == 2 and sys.argv[1] == "site":
        print(json.dumps(SITE))
    elif len(sys.argv) == 2 and sys.argv[1] == "rotated-site":
        print(json.dumps({**SITE, "authorization": ROTATED_AUTHORIZATION}))
    elif len(sys.argv) == 2 and sys.argv[1] in {"credentials", "rotated-credentials"}:
        print(USERNAME)
        print(PASSWORD if sys.argv[1] == "credentials" else ROTATED_PASSWORD)
    elif len(sys.argv) == 1:
        ThreadingHTTPServer(("127.0.0.1", 18765), Portal).serve_forever()
    else:
        sys.exit("Unknown fixture command")
