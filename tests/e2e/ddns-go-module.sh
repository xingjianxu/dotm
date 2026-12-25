#!/usr/bin/env bash
set -euo pipefail
source "$(dirname "$0")/original-fixture.sh"
umask 077

[[ $# == 1 && -f $1/current/ssh_config ]] || {
    echo 'Usage: ddns-go-module.sh /data/dotm/runs/<fresh-dual-run>' >&2
    exit 2
}

ssh_config=$1/current/ssh_config
out=$(mktemp -d "$1/ddns-go-module.XXXXXXXX")
printf 'Evidence directory %s\n' "$out"
remote() { timeout 10m ssh -T -F "$ssh_config" "$@"; }
source "$(dirname "$0")/age-fixture.sh"
root_guest() { local guest=$1; shift; remote "admin-$guest" "sudo -n $*"; }
workspace=$(remote a 'mktemp -d /var/tmp/dotm-ddns-go.XXXXXXXX')
on_a() { remote a "cd '$workspace' && $1"; }
tag=$(basename "$workspace")
sudoers="/etc/sudoers.d/${tag//./-}"

record() {
    local expected=$1 label=$2 actual=0
    shift 2
    "$@" > "$out/$label.stdout" 2> "$out/$label.stderr" || actual=$?
    printf '%s\t%s\t%s\n' "$label" "$expected" "$actual" | tee -a "$out/status"
    if (( actual != expected )); then
        cat "$out/$label.stdout" "$out/$label.stderr" >&2
        return 1
    fi
}
cleanup() {
    remote a "rm -rf -- '$workspace'" || true
    root_guest a "rm -f -- '$sudoers'" || true
}
trap cleanup EXIT

target_only='! command -v git && ! findmnt -rn -t 9p,virtiofs'
record 0 a-version remote a 'sha256sum /usr/bin/dotm && pacman -Q dotm && ruby --disable-gems -rerb -e "puts RUBY_VERSION" && paru --version'
record 0 b-version remote b "$target_only && sha256sum /usr/bin/dotm && pacman -Q dotm"
diff <(head -n1 "$out/a-version.stdout") <(head -n1 "$out/b-version.stdout")

token=dotm-ddns-fixture-bearer

for guest in a b; do
    record 0 "$guest-clean" remote "$guest" '! pacman -Q ddns-go && test ! -e /etc/ddns-go/config.yml'
    record 0 "$guest-mock" root_guest "$guest" "bash -s -- '$guest'" <<'GUEST'
set -euo pipefail
umask 077
fixture=/var/tmp/ddns-go-fixture
install -d -m 0755 "$fixture"
cd "$fixture"
cat > mock.py <<'PYTHON'
import json
import socket
import ssl
import sys
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from urllib.parse import parse_qs, urlsplit

records = {}
lock = threading.Lock()
primary_available = sys.argv[3] == "a"

class Handler(BaseHTTPRequestHandler):
    def log_message(self, *_args):
        pass

    def reply(self, payload, status=200):
        self.send_response(status)
        self.send_header("Content-Length", str(len(payload)))
        self.end_headers()
        self.wfile.write(payload)

    def json_reply(self, result):
        self.reply(json.dumps({"success": True, "result": result}).encode())

    def authenticate(self):
        if self.headers.get("Authorization") == "Bearer dotm-ddns-fixture-bearer":
            return True
        self.reply(b'Unauthorized', 403)
        return False

    def do_GET(self):
        url = urlsplit(self.path)
        host = self.headers["Host"]
        if host == "ip.3322.net":
            if primary_available:
                self.reply(b"192.0.2.41")
            else:
                self.reply(b"No IP address available", 503)
        elif host == "myip.ipip.net":
            self.reply("当前 IP：192.0.2.43  来自于：测试网络".encode())
        elif host == "api.ipify.org":
            if url.path == "/changed":
                self.reply(b"192.0.2.42")
            else:
                self.reply(b"No IP address available", 503)
        elif host == "api6.ipify.org":
            self.reply(b"2001:db8::41")
        elif host != "api.cloudflare.com" or not self.authenticate():
            return
        elif url.path == "/client/v4/zones" and parse_qs(url.query).get("name") == ["example.net"]:
            self.json_reply([{"id": "fixture-zone", "name": "example.net", "status": "active"}])
        elif url.path == "/client/v4/zones/fixture-zone/dns_records":
            query = parse_qs(url.query)
            key = (query["name"][0], query["type"][0])
            with lock:
                record = records.get(key)
            self.json_reply([record] if record else [])
        else:
            self.reply(b'Unexpected path', 404)

    def save(self):
        if not self.authenticate():
            return
        if not self.path.startswith("/client/v4/zones/fixture-zone/dns_records"):
            self.reply(b'Unexpected path', 404)
            return
        record = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        key = (record["name"], record["type"])
        with lock:
            expected = "PUT" if key in records else "POST"
            if self.command != expected:
                self.reply(b'Unexpected method', 409)
                return
            record["id"] = record["type"]
            records[key] = record
            with open("updates.jsonl", "a", encoding="ascii") as log:
                log.write(json.dumps({"method": self.command, **record}) + "\n")
        self.json_reply(record)

    do_POST = do_PUT = save

class Server6(ThreadingHTTPServer):
    address_family = socket.AF_INET6

context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
context.load_cert_chain(sys.argv[1], sys.argv[2])
ipv4 = ThreadingHTTPServer(("127.0.0.1", 443), Handler)
ipv6 = Server6(("::1", 443), Handler)
for server in (ipv4, ipv6):
    server.socket = context.wrap_socket(server.socket, server_side=True)
threading.Thread(target=ipv6.serve_forever, daemon=True).start()
ipv4.serve_forever()
PYTHON
openssl req -x509 -nodes -newkey rsa:2048 -days 2 -subj '/CN=dotm DDNS fixture' \
  -addext 'subjectAltName=DNS:api.cloudflare.com,DNS:ip.3322.net,DNS:myip.ipip.net,DNS:api.ipify.org,DNS:api6.ipify.org' \
  -keyout fixture.key -out fixture.pem >/dev/null 2>&1
chmod 0644 fixture.pem
cat >> /etc/hosts <<'HOSTS'
127.0.0.1 api.cloudflare.com ip.3322.net myip.ipip.net api.ipify.org alidns.aliyuncs.com
::1 api6.ipify.org
HOSTS
install -d -m 0755 /etc/systemd/system/ddns-go.service.d
cat > /etc/systemd/system/ddns-go.service.d/99-acceptance-ca.conf <<SYSTEMD
[Service]
Environment=SSL_CERT_FILE=$fixture/fixture.pem
SYSTEMD
systemd-run --unit ddns-go-fixture --property=WorkingDirectory="$fixture" \
  /usr/bin/python mock.py fixture.pem fixture.key "$1"
for i in {1..25}; do
    if curl --noproxy '*' -fsS --cacert fixture.pem https://myip.ipip.net/ >/dev/null; then
        exit 0
    fi
    sleep 1
done
exit 1
GUEST
done

printf '%s\n' 'runner ALL=(root) NOPASSWD: /usr/bin/pacman' |
    record 0 a-build-permission root_guest a "install -m 0440 /dev/stdin '$sudoers' && sudo -n visudo -cf '$sudoers'"
record 0 a-aur-user root_guest a 'dotm config set aur_user runner'
record 0 a-host root_guest a 'dotm config set host client'
record 0 b-host root_guest b 'dotm config set host lab'
record 0 age-fixture seed_age_fixture "$workspace" a b

on_a 'cat > client-good.rb' <<'RUBY'
use_module "network/ddns-go", extra_config: {lang: "en"}
networks do
  ddns :fixture, token_secret: "@/secrets/cloudflare.token.age", ttl: 120,
    ipv4: {domains: "fixture.example.net"}, ipv6: {domains: "fixture.example.net"}
end
RUBY
on_a 'cp client-good.rb hosts/client.rb; sed -e "s/extra_config:/package: nil, extra_config:/" -e "s/cloudflare.token/cloudflare.lab-token/g" client-good.rb > hosts/lab.rb'
printf '%s\r\n' "$token" | record 0 a-token on_a 'dotm secret encrypt secrets/cloudflare.token.age'
printf '\n' | record 0 b-empty-token on_a 'dotm secret encrypt secrets/cloudflare.lab-token.age'
record 0 a-networks on_a 'dotm networks --host client --json'
jq -e '.hosts[0].networks.ddns == [{
    name: "fixture", site: "hosts/client.rb:3",
    ipv4: {source: "url"}, ipv6: {source: "url"}}]' "$out/a-networks.stdout" >/dev/null
if grep -E 'cloudflare\.token\.age|token_secret' "$out"/a-networks.*; then
    exit 1
fi
record 0 a-build on_a 'dotm build'
record 0 a-plan on_a 'dotm plan --json'
jq -e '.hosts[0] |
    .packages.aur == ["ddns-go"] and
    any(.changes[]; .path == "/etc/ddns-go/config.yml" and .package_config_attributes_deferred)' \
    "$out/a-plan.stdout" >/dev/null
record 0 a-install on_a 'dotm apply --json'

package=$(remote a 'find "$HOME/.cache/paru/clone/ddns-go" -maxdepth 1 -type f -name "ddns-go-[0-9]*-x86_64.pkg.tar.zst"')
[[ $package =~ ^/home/runner/.cache/paru/clone/ddns-go/ddns-go-[0-9][^[:space:]]*\.pkg\.tar\.zst$ ]]
remote a "cat '$package'" | record 0 b-upload remote admin-b 'umask 077; cat > /var/tmp/dotm-ddns-go.pkg.tar.zst'
record 0 b-package root_guest b 'pacman -U --needed --noconfirm /var/tmp/dotm-ddns-go.pkg.tar.zst'
for guest in a b; do
    record 0 "$guest-ddns-version" remote "$guest" 'pacman -Q ddns-go jq && ddns-go -v'
    record 0 "$guest-package-config" remote "$guest" 'sha256sum /etc/ddns-go/ddns-go.env /usr/lib/systemd/system/ddns-go.service'
done
cmp "$out/a-ddns-version.stdout" "$out/b-ddns-version.stdout"
record 0 b-tmpfiles-attributes root_guest b 'bash -s' <<'GUEST'
set -euo pipefail
config=/etc/ddns-go/config.yml
! pacman -Ql ddns-go | grep -F " $config"
systemd-tmpfiles --cat-config | grep -F " $config "
stat -c '%U:%G:%a' "$config"
GUEST
tail -n 1 "$out/b-tmpfiles-attributes.stdout" > "$out/vendor-attributes"


record 0 b-existing root_guest b 'bash -s' <<'GUEST'
set -euo pipefail
printf '{"previous":true}\n' > /etc/ddns-go/config.yml
sha256sum /etc/ddns-go/config.yml
GUEST
record 0 b-build on_a 'dotm build --host lab'
record 0 b-plan on_a 'dotm plan --host lab --json'
jq -e '.hosts[0].packages == null' "$out/b-plan.stdout" >/dev/null
record 1 b-blocked-first on_a 'dotm apply --host lab --json'
record 0 b-existing-retained root_guest b 'bash -ec "test ! -e /etc/ddns-go/config.yml.bak && sha256sum /etc/ddns-go/config.yml"'
cmp "$out/b-existing.stdout" "$out/b-existing-retained.stdout"
printf '%s\r\n' "$token" | record 0 b-token on_a 'dotm secret encrypt secrets/cloudflare.lab-token.age'
record 0 b-install on_a 'dotm apply --host lab --json'
payload=$(fixture_original_payload "$out/b-install.stdout" /etc/ddns-go/config.yml)
for guest in a b; do
    record 0 "$guest-config-attributes" root_guest "$guest" "stat -c '%U:%G:%a' /etc/ddns-go/config.yml"
    cmp "$out/vendor-attributes" "$out/$guest-config-attributes.stdout"
done

await_writes() {
    local guest=$1 method=$2 v4=$3 v6=$4
    root_guest "$guest" "bash -s -- '$method' '$v4' '$v6'" <<'GUEST'
set -euo pipefail
journal=/var/tmp/ddns-go-fixture/updates.jsonl
for i in {1..35}; do
    if [[ -f $journal ]] && jq -es --arg method "$1" --arg v4 "$2" --arg v6 "$3" '
      any(.[]; .method == $method and .name == "fixture.example.net" and .type == "A" and .content == $v4 and .ttl == 120)
      and any(.[]; .method == $method and .name == "fixture.example.net" and .type == "AAAA" and .content == $v6 and .ttl == 120)
    ' "$journal" >/dev/null; then
        cat "$journal"
        exit 0
    fi
    sleep 1
done
systemctl status --no-pager ddns-go.service >&2
test ! -e "$journal" || cat "$journal" >&2
exit 1
GUEST
}

running() {
    root_guest "$1" 'bash -s' <<'GUEST'
set -euo pipefail
test ! -e /etc/systemd/system/ddns-go.service.d/50-dotm-config.conf
test ! -e /run/credentials/ddns-go.service/ddns-go.json
systemctl is-enabled --quiet ddns-go.service
systemctl is-active --quiet ddns-go.service
pid=$(systemctl show -P MainPID ddns-go.service)
test "$(ps -o user= -p "$pid")" = ddns-go
test "$(jq -r .lang /etc/ddns-go/config.yml)" = en
test "$(jq -r .notallowwanaccess /etc/ddns-go/config.yml)" = true
printf '%s\n' "$pid"
GUEST
}

for guest in a b; do
    record 0 "$guest-running" running "$guest"
done
record 0 a-create-records await_writes a POST 192.0.2.41 2001:db8::41
record 0 b-create-records await_writes b POST 192.0.2.43 2001:db8::41
record 0 a-idempotent on_a 'dotm apply --json'
record 0 b-idempotent on_a 'dotm apply --host lab --json'
for guest in a b; do
    record 0 "$guest-still-running" running "$guest"
    cmp "$out/$guest-running.stdout" "$out/$guest-still-running.stdout"
done

record 0 b-interface root_guest b 'bash -ec "ip link add ddns-fixture type dummy && ip link set ddns-fixture up && ip -6 addr add 2001:db8::42/128 dev ddns-fixture nodad"'
on_a 'cat > hosts/lab.rb' <<'RUBY'
use_module "network/ddns-go", package: nil, extra_config: {lang: "en"}
networks do
  ddns :fixture, token_secret: "@/secrets/cloudflare.lab-token.age", ttl: 120,
    ipv4: {domains: "fixture.example.net", urls: ["https://api.ipify.org/unavailable", "https://api.ipify.org/changed"]},
    ipv6: {domains: "fixture.example.net", interface: "ddns-fixture"}
end
RUBY
record 0 b-changed on_a 'dotm apply --host lab --json'
record 0 b-restarted running b
if cmp -s "$out/b-running.stdout" "$out/b-restarted.stdout"; then
    echo 'ddns-go did not restart after the configuration changed' >&2
    exit 1
fi
record 0 b-update-records await_writes b PUT 192.0.2.42 2001:db8::42
record 0 b-config root_guest b "sha256sum /etc/ddns-go/config.yml '$payload'"
printf 'invalid-%s\nsecond-line\n' "$token" |
    record 0 b-invalid-token on_a 'dotm secret encrypt secrets/cloudflare.lab-token.age'
record 1 b-blocked-update on_a 'dotm apply --host lab --json'
head -c 1048576 /dev/zero | tr '\000' 'x' |
    record 0 b-oversized-token on_a 'dotm secret encrypt secrets/cloudflare.lab-token.age'
record 1 b-blocked-oversize on_a 'dotm apply --host lab --json'
record 0 b-retained-running running b
record 0 b-retained-config root_guest b "sha256sum /etc/ddns-go/config.yml '$payload'"
cmp "$out/b-restarted.stdout" "$out/b-retained-running.stdout"
cmp "$out/b-config.stdout" "$out/b-retained-config.stdout"

on_a 'cat > hosts/lab.rb' <<'RUBY'
systemd.disable "ddns-go.service", scope: :system
RUBY
record 0 b-disable on_a 'dotm apply --host lab --json'
record 0 b-withdrawal-plan on_a 'dotm plan --host lab --json'
record 0 b-withdrawal-build on_a 'dotm build --json --host lab'
archive=$(jq -er '.hosts[0].path' "$out/b-withdrawal-build.stdout")
on_a "cat -- $(printf '%q' "$archive")" > "$out/withdrawal.bundle"
python3 - "$out/b-withdrawal-plan.stdout" "$out/withdrawal.bundle" > "$out/withdrawal.frame" <<'PYTHON'
import hashlib
import json
import sys
from pathlib import Path

[host] = json.loads(Path(sys.argv[1]).read_text())["hosts"]
bundle = Path(sys.argv[2]).read_bytes()
digest = hashlib.sha256(bundle).hexdigest()
assert digest == host["bundle_sha256"]
candidates = host["delete_candidates"]
assert {c["path"] for c in candidates} == {
    "/etc/ddns-go/config.yml",
}
header = dict(frame_version=1, expect_sha256=digest, bundle_size=len(bundle), delete_decisions=[
    dict(path=c["path"], action="delete", fingerprint=c["fingerprint"]) for c in candidates
])
sys.stdout.buffer.write(json.dumps(header).encode() + b"\n" + bundle)
PYTHON
record 0 b-withdraw root_guest b 'dotm __target --mode apply --json' < "$out/withdrawal.frame"
record 0 b-restore root_guest b "bash -s -- '$payload'" <<'GUEST'
set -euo pipefail
path=/etc/ddns-go/config.yml
test ! -e "$path"
test ! -e /etc/systemd/system/ddns-go.service.d/50-dotm-config.conf
test "$(systemctl show -P UnitFileState ddns-go.service)" = disabled
test "$(systemctl show -P ActiveState ddns-go.service)" = inactive
umask 077
dotm secret decrypt "$1" -o "$path"
sha256sum "$path"
GUEST
cmp "$out/b-existing.stdout" "$out/b-restore.stdout"

for guest in a b; do
    record 0 "$guest-journal" root_guest "$guest" 'journalctl -b --no-pager -u ddns-go.service'
    record 0 "$guest-state-redacted" root_guest "$guest" \
        "bash -c 'grep -aqF \"$token\" /var/lib/dotm/state/state.db; [[ \$? == 1 ]]'"
    record 0 "$guest-package-unchanged" remote "$guest" 'sha256sum /etc/ddns-go/ddns-go.env /usr/lib/systemd/system/ddns-go.service'
    cmp "$out/$guest-package-config.stdout" "$out/$guest-package-unchanged.stdout"
done
if grep -aFq "$token" "$out"/*.stdout "$out"/*.stderr; then
    echo 'Credential found in command or journal evidence' >&2
    exit 1
fi
record 0 b-target-only remote b "$target_only"
printf 'ddns-go module acceptance passed. Evidence directory %s\n' "$out"
