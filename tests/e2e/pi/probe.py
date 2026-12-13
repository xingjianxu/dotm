"""Run real Pi offline in the guest's isolated loopback network."""

import json
import subprocess
import sys
import threading
from http.server import BaseHTTPRequestHandler, HTTPServer
from pathlib import Path

phase = sys.argv[1]
model_id = "dotm-test"
config = Path.home() / ".pi" / "agent"
providers = json.loads((config / "models.json").read_bytes())["providers"]
expected = {"openai", "company"}
if phase != "withdraw-one":
    expected.add("anthropic")
assert providers.keys() == expected
for provider, entry in providers.items():
    version = "two" if provider == "company" and phase != "initial" else "one"
    assert entry["apiKey"] == f"fixture-pi-{provider}-{version}"

cli = ["pi", "--offline", "--no-session"]
listing = subprocess.check_output([*cli, "--list-models"], text=True)
available = {line.split()[0] for line in listing.splitlines() if line.strip()}
assert expected <= available and ("anthropic" in available) == ("anthropic" in expected)
print("Pi lists", *sorted(expected))

with subprocess.Popen([*cli, "--mode", "rpc"], stdin=subprocess.PIPE,
                      stdout=subprocess.PIPE, text=True) as rpc:
    try:
        rpc.stdin.write('{"type":"get_state"}\n')
        rpc.stdin.flush()
        for line in rpc.stdout:
            message = json.loads(line)
            if message.get("command") == "get_state":
                assert message["success"]
                state = message["data"]
                assert state["model"]["provider"] == "company"
                assert state["model"]["id"] == model_id
                assert state["thinkingLevel"] == "high"
                print("Pi starts with company/dotm-test and high thinking")
                break
        else:
            raise AssertionError("Pi exited before returning session state")
    finally:
        rpc.terminate()


class Endpoint(BaseHTTPRequestHandler):
    def do_POST(self):
        payload = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        if (self.path != "/v1/chat/completions" or payload["model"] != model_id
                or self.headers.get("Authorization") != "Bearer " + providers["company"]["apiKey"]):
            self.send_error(400)
            return
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.end_headers()
        for delta, finish in [({"role": "assistant", "content": "ok"}, None), ({}, "stop")]:
            chunk = {
                "id": "test", "object": "chat.completion.chunk", "model": model_id,
                "choices": [{"index": 0, "delta": delta, "finish_reason": finish}],
            }
            self.wfile.write(("data: " + json.dumps(chunk) + "\n\n").encode())
        self.wfile.write(b"data: [DONE]\n\n")


with HTTPServer(("127.0.0.1", 18324), Endpoint) as server:
    threading.Thread(target=server.serve_forever, daemon=True).start()
    try:
        result = subprocess.check_output([*cli, "--print", "--no-tools", "ping"], text=True, timeout=30)
        assert result.strip() == "ok"
        print("Local API accepted the configured key")
    finally:
        server.shutdown()
