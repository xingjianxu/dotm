"""Synthetic login and loopback Responses server for the real Arch Codex CLI."""

import argparse
import base64
import json
import os
import socket
import subprocess
import tempfile
import threading
from datetime import datetime, timezone
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path


AGENT_MODELS = {"worker": "gpt-6.2-sol", "tester": "gpt-6.2-sol", "default": "gpt-6.2-sol",
                "reviewer": "gpt-6.3-astra", "explorer": "gpt-6-luna"}


def spawn_calls(body, roles):
    # The snapshot CLI advertises V1 for models outside its bundled catalog.
    # Newer clients can also advertise tools inside additional_tools items.
    tools = list(body.get("tools", []))
    for item in body["input"]:
        tools.extend(item.get("tools", []))
    namespace = next(t["name"] for t in tools if t.get("name") in ("collaboration", "multi_agent_v1"))
    for role in roles:
        args = {"message": f"Probe role {role}"}
        if namespace == "collaboration":
            args["task_name"] = role
        if role != "default":
            args["agent_type"] = role
        yield {"type": "response.output_item.done",
               "item": {"type": "function_call", "namespace": namespace, "name": "spawn_agent",
                        "arguments": json.dumps(args), "call_id": f"call_{role}",
                        "encrypted_function_args": []}}


def requested_role(body):
    # V1 sends the prompt as a user message; V2 wraps it in a task message.
    for item in reversed(body["input"]):
        if item.get("role") == "user" or item["type"] == "agent_message":
            for part in item["content"]:
                text = part.get("text", "").rpartition("Payload:\n")[2]
                if text.startswith("Probe role "):
                    return text.removeprefix("Probe role ")
    return "main"


def jwt(claims):
    def encode(value):
        return base64.urlsafe_b64encode(json.dumps(value).encode()).rstrip(b"=").decode()

    return f"{encode({'alg': 'none'})}.{encode(claims)}.fixture"


def tokens(version):
    return {
        "id_token": jwt({"email": "fixture@example.invalid",
                         "https://api.openai.com/auth": {"chatgpt_account_id": "e2e-account",
                                                         "chatgpt_plan_type": "plus"}}),
        "access_token": "fixture-codex-access-" + version,
        "refresh_token": "fixture-codex-refresh-" + version,
    }


def seed(version):
    return {"auth_mode": "chatgpt", "tokens": {**tokens(version), "account_id": "e2e-account"},
            "last_refresh": datetime.now(timezone.utc).isoformat()}


def check_settings(args):
    # Query Codex's merged view through the same stdio protocol used by clients.
    env = {"HOME": os.environ["HOME"], "PATH": "/usr/bin"}
    with tempfile.TemporaryDirectory() as work, subprocess.Popen(
        ["codex", "app-server"], cwd=work, env=env, text=True,
        stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL,
    ) as server:
        def rpc(number, method, params):
            server.stdin.write(json.dumps({"id": number, "method": method, "params": params}) + "\n")
            server.stdin.flush()
            for line in server.stdout:
                response = json.loads(line)
                if response.get("id") == number:
                    assert "result" in response, f"Codex rejected {method}"
                    return response["result"]
            raise RuntimeError(f"Codex exited before answering {method}")

        try:
            rpc(1, "initialize", {"clientInfo": {"name": "dotm-test", "version": "1"},
                                  "capabilities": {"experimentalApi": True}})
            server.stdin.write('{"method":"initialized"}\n')
            server.stdin.flush()
            config = rpc(2, "config/read", {"cwd": work})["config"]
            assert config["sandbox_mode"] == args.sandbox
            assert config["approval_policy"] == args.approval
            assert (config.get("model_provider") or "openai") == args.provider
        finally:
            server.terminate()
    print(f"{args.sandbox} / {args.approval} / {args.provider}")


def probe(args):
    expected = ("fixture-codex-api-" if args.identity == "api" else
                "fixture-codex-access-") + args.version
    if args.refresh:
        # Expire the fixture timestamp to trigger the native eight-day refresh.
        auth_file = Path.home() / ".codex/auth.json"
        active = json.loads(auth_file.read_bytes())
        active["last_refresh"] = "2001-01-01T00:00:00Z"
        auth_file.write_text(json.dumps(active))
    received = []
    refreshes = []
    requests = {}
    children_seen = threading.Event()
    failure_reported = threading.Event()
    roles = {"explorer": AGENT_MODELS["explorer"]} if args.unavailable == "explorer" else AGENT_MODELS

    class Handler(BaseHTTPRequestHandler):
        protocol_version = "HTTP/1.1"

        def log_message(self, *args):
            pass

        def reply(self, status, payload, content_type="application/json"):
            self.send_response(status)
            self.send_header("Content-Type", content_type)
            self.send_header("Content-Length", str(len(payload)))
            self.end_headers()
            self.wfile.write(payload)

        def do_GET(self):
            if self.path.endswith("/responses"):
                # Codex falls back to SSE when the endpoint declines WebSocket upgrades.
                self.reply(426, b"{}")
            elif self.path.split("?", 1)[0].endswith("/accounts/check"):
                account = {"id": "e2e-account", "workspace_backend_origin": "https://chatgpt.com",
                           "account_routing_override": "NO_CONSTRAINT"}
                self.reply(200, json.dumps({"accounts": [account]}).encode())
            else:
                self.reply(404, b"{}")

        def do_POST(self):
            request = self.rfile.read(int(self.headers.get("Content-Length", 0)))
            if self.path == "/oauth/token" and args.refresh:
                data = json.loads(request)
                refreshes.append(data.get("refresh_token") == "fixture-codex-refresh-one")
                self.reply(200, json.dumps(tokens(args.version)).encode())
            elif self.path.endswith("/responses"):
                authorized = self.headers.get("Authorization", "") == "Bearer " + expected
                received.append(authorized)
                if not authorized:
                    self.reply(401, b'{"error":{"message":"synthetic expired credential"}}')
                    return
                response_id = f"resp_{len(received)}"
                events = [{"type": "response.created", "response": {"id": response_id}}]
                if args.agents or args.unavailable:
                    body = json.loads(request)
                    role = requested_role(body)
                    first = not requests
                    requests.setdefault(role, set()).add((body["model"], body["reasoning"]["effort"]))
                    if roles.keys() <= requests.keys():
                        children_seen.set()
                    if args.unavailable == role:
                        self.reply(404, b'{"error":{"message":"model unavailable","code":"model_not_found"}}')
                        return
                    if first:
                        events.extend(spawn_calls(body, roles))
                    elif role == "main":
                        if b"model unavailable" in request:
                            failure_reported.set()
                        # A parent follow-up can arrive before the last child starts.
                        children_seen.wait(10)
                events.append({"type": "response.completed",
                               "response": {"id": response_id, "object": "response", "status": "completed",
                                            "output": []}})
                self.reply(200, "".join(f"data: {json.dumps(e)}\n\n" for e in events).encode(),
                           "text/event-stream")
            else:
                self.reply(404, b"{}")

    server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    endpoint = f"http://127.0.0.1:{server.server_port}"
    thread = threading.Thread(target=server.serve_forever, daemon=True)
    thread.start()
    env = {"HOME": os.environ["HOME"], "PATH": "/usr/bin",
           "OPENAI_BASE_URL": endpoint + "/v1",
           "CODEX_REFRESH_TOKEN_URL_OVERRIDE": endpoint + "/oauth/token"}
    command = ["codex", "exec", "--skip-git-repo-check", "--json",
               "-c", f'chatgpt_base_url="{endpoint}/backend-api/"',
               "-c", f'openai_base_url="{endpoint}/v1"']
    if args.identity == "api":
        command.extend(["-c", f'model_providers.dotm-api.base_url="{endpoint}/v1"'])
    if args.profile != "default":
        command.extend(["--profile", args.profile])
    command.append("Delegate to the requested agents." if args.agents or args.unavailable == "explorer"
                   else "Reply OK.")
    with tempfile.TemporaryDirectory() as work:
        completed = subprocess.run(command, cwd=work, env=env, capture_output=True, timeout=55)
    server.shutdown()
    server.server_close()
    if args.unavailable == "main":
        assert completed.returncode != 0 and received and all(received)
        assert requests == {"main": {("gpt-6.3-astra", "xhigh")}}
        print("Unavailable main model reported without substitution")
        return
    if completed.returncode != 0 or not received or not received[-1]:
        # Keep credentials, prompts and HTTP bodies out of diagnostics.
        raise RuntimeError(f"Codex exited {completed.returncode}. Authentication matched on "
                           f"{sum(received)}/{len(received)} Responses requests, "
                           f"{sum(refreshes)}/{len(refreshes)} OAuth refreshes.")
    if args.agents or args.unavailable == "explorer":
        assert all(received)
        expected_models = {"main": "gpt-6.3-astra", **roles}
        assert requests == {role: {(model, "xhigh")} for role, model in expected_models.items()}, requests
        if args.unavailable == "explorer":
            assert failure_reported.is_set(), "missing failure notification to parent"
        print("Verified xhigh Responses requests for", expected_models)
    if args.refresh:
        assert refreshes == [True]
        active = json.loads((Path.home() / ".codex/auth.json").read_bytes())
        assert active["tokens"]["refresh_token"] == tokens(args.version)["refresh_token"]
    print(f"{args.profile}: verified {args.identity} bearer on loopback")


parser = argparse.ArgumentParser()
commands = parser.add_subparsers(dest="command", required=True)
make_seed = commands.add_parser("seed")
make_seed.add_argument("version")
settings = commands.add_parser("settings")
settings.add_argument("sandbox")
settings.add_argument("approval")
settings.add_argument("provider")
request = commands.add_parser("request")
request.add_argument("profile", choices=["default", "dotm-chatgpt", "dotm-api"])
request.add_argument("identity", choices=["api", "chatgpt"])
request.add_argument("version")
request.add_argument("--refresh", action="store_true")
request.add_argument("--agents", action="store_true")
request.add_argument("--unavailable", choices=["main", "explorer"])
args = parser.parse_args()
if args.command == "seed":
    print(json.dumps(seed(args.version)))
else:
    assert {name for _, name in socket.if_nameindex()} == {"lo"}
    if args.command == "settings":
        check_settings(args)
    else:
        probe(args)
