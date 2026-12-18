#!/usr/bin/env bash
set -Eeuo pipefail
umask 077

if [[ $# != 1 || ! -f $1/current/ssh_config ]]; then
    printf '%s\n' 'Usage: dae-module.sh /data/dotm/runs/<fresh-dual-run>' >&2
    exit 2
fi
ssh_config=$1/current/ssh_config
out=$(mktemp -d "$1/dae-module.XXXXXXXX")
prefix=dae-e2e-private-
tag=${out##*.}
password=$prefix$tag
probe_ip=198.51.100.35
http_port=18086
socks_port=18087
probe_unit=dotm-dae-$tag.service
config=/etc/dae/config.dae
vendor=/usr/lib/systemd/system/dae.service
dropin=/etc/systemd/system/dae.service.d/50-dotm-config.conf
geo_state=/var/lib/loyalsoldier-v2ray-rules-dat
geo_seed=/usr/share/dotm/geo/loyalsoldier-v2ray-rules-dat
geo_updater=/usr/local/lib/dotm/dae-geo-update.py
geo_service=loyalsoldier-v2ray-rules-dat-update.service
geo_timer=loyalsoldier-v2ray-rules-dat-update.timer
target_only='! command -v ruby && ! command -v git && ! findmnt -rn -t 9p,virtiofs'

printf 'Evidence directory %s\n' "$out"
trap 'printf "dae acceptance failed at line %s. Evidence %s\n" "$LINENO" "$out" >&2' ERR

remote() { timeout 8m ssh -T -o BatchMode=yes -o ConnectTimeout=5 -F "$ssh_config" "$@"; }
root_guest() {
    local role=$1
    shift
    remote "admin-$role" "sudo -n $*"
}
on_a() { remote a "cd '$workspace' && $1"; }

record() {
    local expected=$1 label=$2 actual=0 leaked=0 stream artifact
    shift 2
    { printf '%s' "$label"; printf '\t%q' "$@"; printf '\n'; } >> "$out/commands"
    "$@" > "$out/$label.stdout" 2> "$out/$label.stderr" || actual=$?
    printf '%s\t%s\t%s\n' "$label" "$expected" "$actual" | tee -a "$out/status"
    for stream in stdout stderr; do
        artifact=$out/$label.$stream
        if LC_ALL=C grep -aFq "$prefix" "$artifact"; then
            sed -i "/$prefix/c\\[credential diagnostic removed]" "$artifact"
            printf 'Credential disclosed by %s (%s)\n' "$label" "$stream" >&2
            leaked=1
        fi
    done
    if (( leaked )); then return 1; fi
    if (( actual != expected )); then
        cat "$out/$label.stdout" "$out/$label.stderr" >&2
        return 1
    fi
}

record 0 a-version remote a 'systemd-detect-virt --vm && uname -r && sha256sum /usr/bin/dotm &&
    pacman -Q dotm && ruby --disable-gems -rerb -e "puts RUBY_VERSION" && python --version'
record 0 b-version remote b "systemd-detect-virt --vm && uname -r && sha256sum /usr/bin/dotm &&
    pacman -Q dotm systemd python && $target_only"
grep -Fx 'kvm' "$out/a-version.stdout" "$out/b-version.stdout"
grep -Eq '^3\.4\.[0-9]+$' "$out/a-version.stdout"
diff -u <(sed -n '3p' "$out/a-version.stdout") <(sed -n '3p' "$out/b-version.stdout")
record 0 b-clean root_guest b 'bash -s' <<'GUEST'
set -euo pipefail
test -r /sys/kernel/btf/vmlinux
test ! -e /etc/dotm/age/keys.txt
test ! -e /etc/dae/config.dae
if pacman -Q dae; then exit 1; fi
curl --version
ip -Version
LC_ALL=C pacman -Si dae | grep -E '^(Repository|Name|Version) '
GUEST
grep -Eq '^Repository +: extra$' "$out/b-clean.stdout"

a_ip=$(remote b "ssh -G dotm-control 2>/dev/null | awk '\$1 == \"hostname\" {print \$2}'")
b_ip=$(remote a "ssh -G lab 2>/dev/null | awk '\$1 == \"hostname\" {print \$2}'")
[[ $a_ip =~ ^[0-9]+(\.[0-9]+){3}$ && $b_ip =~ ^[0-9]+(\.[0-9]+){3}$ ]]
wan=$(remote b "ip -4 -o route get '$a_ip' | awk '{for (i=1; i<NF; ++i) if (\$i == \"dev\") print \$(i+1)}'")
[[ $wan =~ ^[a-zA-Z0-9_.-]+$ ]]
record 0 b-isolated-link remote b "ip -4 route get '$a_ip' && ip -4 route get '$b_ip'"

workspace=$(remote a 'mktemp -d /var/tmp/dotm-dae.XXXXXXXX')
probe_route=
probe_address=
cleanup() {
    if [[ -n $probe_route ]]; then
        root_guest b "ip route del '$probe_ip/32' via '$a_ip' dev '$wan'" || true
    fi
    root_guest a "systemctl stop '$probe_unit'" || true
    if [[ -n $probe_address ]]; then
        root_guest a "ip address del '$probe_ip/32' dev lo" || true
    fi
    remote a "rm -rf -- '$workspace'" || true
}
trap cleanup EXIT

# shellcheck source=age-fixture.sh
source "$(dirname "$0")/age-fixture.sh"
record 0 age-fixture seed_age_fixture "$workspace" b
record 0 b-host root_guest b 'dotm config set host lab'
record 0 workspace on_a "bash -s -- '$wan'" <<'WORKSPACE'
set -euo pipefail
cat > hosts/lab.rb <<RUBY
use_module "network/dae", node_secrets: "dae.node", wan_interface: "$1",
  policy: :fixed, fallback: :direct, extra_config: "check_interval: 45s"
RUBY
cp hosts/lab.rb initial.rb
WORKSPACE
printf 'socks5://dotm:%s@%s:%s' "$password" "$a_ip" "$socks_port" |
    record 0 secret on_a 'dotm secret set dae.node'

record 0 fixture-script on_a 'cat > probe.py' <<'PY'
import socket
import socketserver
import sys
import threading

private, public, http_port, socks_port = sys.argv[1:]
with open("probe-password", "rb") as password_file:
    password = password_file.read()

def response(reader, writer, body):
    request = reader.readline()
    while reader.readline() not in (b"", b"\r\n"):
        pass
    if request.startswith(b"GET /probe "):
        status = b"200 OK"
    else:
        status = b"404 Not Found"
    writer.write(b"HTTP/1.1 " + status + b"\r\nContent-Length: " + str(len(body)).encode()
                 + b"\r\nConnection: close\r\n\r\n" + body)

class Direct(socketserver.StreamRequestHandler):
    def handle(self):
        self.request.settimeout(8)
        response(self.rfile, self.wfile, b"direct")

class Socks(socketserver.StreamRequestHandler):
    def handle(self):
        self.request.settimeout(8)
        stream = self.rfile
        send = self.wfile.write
        greeting = stream.read(2)
        if len(greeting) != 2 or greeting[0] != 5 or 2 not in stream.read(greeting[1]):
            return
        send(b"\x05\x02")
        auth = stream.read(2)
        if len(auth) != 2 or auth[0] != 1:
            return
        user = stream.read(auth[1])
        length = stream.read(1)
        if not length or user != b"dotm" or stream.read(length[0]) != password:
            send(b"\x01\x01")
            return
        send(b"\x01\x00")
        header = stream.read(4)
        if header != b"\x05\x01\x00\x01":
            return
        encoded = stream.read(6)
        if encoded != socket.inet_aton(public) + int(http_port).to_bytes(2, "big"):
            send(b"\x05\x02\x00\x01" + bytes(6))
            return
        send(b"\x05\x00\x00\x01" + bytes(6))
        response(self.rfile, self.wfile, b"proxy")

class Server(socketserver.ThreadingTCPServer):
    allow_reuse_address = True
    daemon_threads = True

for address, port, handler in (
    (private, http_port, Direct), (public, http_port, Direct), (private, socks_port, Socks)
):
    server = Server((address, int(port)), handler)
    threading.Thread(target=server.serve_forever, daemon=True).start()
threading.Event().wait()
PY
printf %s "$password" | record 0 fixture-password on_a 'umask 077; cat > probe-password'
record 0 a-fixture-address root_guest a "ip address add '$probe_ip/32' dev lo"
probe_address=1
record 0 b-fixture-route root_guest b "ip route add '$probe_ip/32' via '$a_ip' dev '$wan'"
probe_route=1
record 0 fixture-services root_guest a "systemd-run --quiet --collect --unit='$probe_unit' \
    --uid=runner --property=WorkingDirectory='$workspace' --property=RuntimeMaxSec=15min \
    /usr/bin/python probe.py '$a_ip' '$probe_ip' '$http_port' '$socks_port'"
probe() {
    remote b "curl -q --noproxy '*' --retry 5 --retry-connrefused --retry-delay 1         --fail --silent --show-error --max-time 5 'http://$1:$http_port/probe'"
}
record 0 baseline-direct probe "$probe_ip"
printf direct | cmp - "$out/baseline-direct.stdout"
printf 'proxy = "socks5://dotm:%s@%s:%s"\n' "$password" "$a_ip" "$socks_port" |
    record 0 baseline-socks remote b "curl -q --config - --noproxy '' --retry 5 --retry-connrefused \
        --retry-delay 1 --fail --silent --show-error --max-time 5 'http://$probe_ip:$http_port/probe'"
printf proxy | cmp - "$out/baseline-socks.stdout"

record 0 first-build on_a 'dotm build --host lab'
record 0 clean-plan on_a 'dotm plan --host lab --sudo --json'
record 1 package-apply on_a 'dotm apply --host lab --sudo --json'
grep -Fq 'an unplanned ordinary file would require a backup' "$out/package-apply.stdout"
record 0 b-package root_guest b "bash -ec 'pacman -Q dae; pacman -Qo \"$vendor\" \"$config\";
    dae --version; stat -c \"%U:%G %a\" \"$config\";
    test ! -e \"$config.bak\" && test ! -e \"$dropin\";
    sha256sum \"$config\" \"$vendor\"'"
original_mode=$(awk '$1 == "root:root" {print $2}' "$out/b-package.stdout")
[[ $original_mode =~ ^[0-7]{3}$ ]]
record 0 takeover-plan on_a 'dotm plan --host lab --sudo --json'
record 0 first-apply on_a 'dotm apply --host lab --sudo --json'

python3 - "$out" "$config" <<'PY'
import json
import sys
from pathlib import Path

out, config = Path(sys.argv[1]), sys.argv[2]
built = json.loads((out / "first-build.stdout").read_text())
for label in ("clean-plan", "takeover-plan", "first-apply"):
    report, = json.loads((out / f"{label}.stdout").read_text())["hosts"]
    assert report["host"] == "lab" and report["bundle_sha256"] == built["sha256"], report
    change, = [change for change in report["changes"] if change["path"] == config]
    diff, = [item for item in change["diff"] if item["attribute"] == "content"]
    assert diff["after"] == "redacted", diff
    if label == "clean-plan":
        assert report["packages"]["official"] == ["dae"], report
        assert report["packages"]["aur"] == [], report
    else:
        assert diff["before"] == "redacted" and change["encrypted_backup"], change
        assert change["backup_path"] == config + ".bak", change
PY

service() {
    root_guest b "bash -s -- '$config' '$dropin' '$vendor' '$1' '${2:-}'" <<'GUEST'
set -euo pipefail
config=$1 dropin=$2 vendor=$3 check_interval=$4 geo_dir=$5
stat -c '%U:%G %a' "$config" | grep -Fx 'root:root 600'
head -n1 "$config" | grep -Fx '# Managed by dotm (builtin/network/dae)'
systemctl is-enabled dae.service
test "$(systemctl show -P FragmentPath dae.service)" = "$vendor"
systemctl show -P DropInPaths dae.service | grep -Fx "$dropin"
test "$(systemctl show -P StandardOutput dae.service)" = null
test "$(systemctl show -P StandardError dae.service)" = null
test "$(systemctl show -P LimitCORE dae.service)" = 0
grep -Eq '^[[:space:]]*tproxy_port_protect:[[:space:]]*true$' "$config"
grep -Eq "^[[:space:]]*check_interval:[[:space:]]*$check_interval$" "$config"
DAE_LOCATION_ASSET="$geo_dir" dae validate -c "$config" >/dev/null 2>&1 || {
    printf '%s\n' 'Native dae validation failed (details redacted)' >&2
    exit 1
}
for _ in {1..30}; do
    pid=$(systemctl show -P MainPID dae.service)
    if systemctl is-active --quiet dae.service && [[ $pid != 0 ]] &&
        ip netns exec daens ss -Hlnpt 'sport = :12345' 2>/dev/null | grep -q "pid=$pid,"; then
        printf 'MainPID=%s\n' "$pid"
        exit 0
    fi
    sleep 0.3
done
systemctl show -p ActiveState -p SubState -p Result -p ExecMainStatus dae.service >&2
exit 1
GUEST
}
record 0 running-initial service 45s
record 0 initial-direct probe "$probe_ip"
printf direct | cmp - "$out/initial-direct.stdout"
record 0 b-backup root_guest b "bash -ec 'head -n1 \"$config.bak\" | grep -Fx age-encryption.org/v1;
    dotm decrypt \"$config.bak\" | sha256sum; stat -c \"%a\" \"$config.bak\" | grep -Fx 600'"
[[ $(awk -v config="$config" '$2 == config {print $1}' "$out/b-package.stdout") == \
    "$(awk '$2 == "-" {print $1}' "$out/b-backup.stdout")" ]]

record 0 update-declaration on_a 'sed -e "/use_module/s/node_secrets/package: nil, node_secrets/" -e "s/fallback: :direct/fallback: :proxy/" -e "s/45s/50s/" initial.rb > hosts/lab.rb'
record 0 updated-apply on_a 'dotm apply --host lab --sudo --json'
record 0 running-updated service 50s
if cmp -s "$out/running-initial.stdout" "$out/running-updated.stdout"; then
    printf '%s\n' 'Configuration update did not restart dae' >&2
    exit 1
fi
record 0 updated-proxy probe "$probe_ip"
printf proxy | cmp - "$out/updated-proxy.stdout"
record 0 updated-private-direct probe "$a_ip"
printf direct | cmp - "$out/updated-private-direct.stdout"
record 0 ssh-direct on_a 'ssh -T lab true'
record 0 idempotent on_a 'dotm apply --host lab --sudo --json'
record 0 running-idempotent service 50s
cmp "$out/running-updated.stdout" "$out/running-idempotent.stdout"
python3 - "$out" <<'PY'
import json
import sys
from pathlib import Path

out = Path(sys.argv[1])
updated, = json.loads((out / "updated-apply.stdout").read_text())["hosts"]
assert not updated.get("packages"), updated
assert any(a["name"] == "restart-dae" and a["status"] == "succeeded" for a in updated["actions"]), updated
repeated, = json.loads((out / "idempotent.stdout").read_text())["hosts"]
assert repeated["changes"] and all(c["change"] == "unchanged" for c in repeated["changes"]), repeated
assert not repeated["actions"], repeated
PY

target_snapshot() {
    root_guest b "bash -ec 'systemctl show -P MainPID dae.service
      stat -c \"%i %a %U %G\" \"$config\"
      sha256sum \"$config\" \"$config\".bak* \"$vendor\"'"
}
record 0 before-invalid target_snapshot
verify_rejected() {
    local label=$1 baseline=${2:-before-invalid}
    record 1 "$label" on_a 'dotm apply --host lab --sudo --json'
    grep -Fq 'output redacted for sensitive file' "$out/$label.stdout"
    record 0 "after-$label" target_snapshot
    cmp "$out/$baseline.stdout" "$out/after-$label.stdout"
}
printf 'socks5://dotm:%s@%s:%s\nsecond-line' "$password" "$a_ip" "$socks_port" |
    record 0 bad-node-secret on_a 'dotm secret set dae.node'
verify_rejected invalid-multiline-node
printf %s 'vmess://x' | record 0 bad-vmess-secret on_a 'dotm secret set dae.node'
verify_rejected invalid-vmess-node
printf %s 'vless://127.0.0.1:443' | record 0 bad-vless-secret on_a 'dotm secret set dae.node'
verify_rejected invalid-vless-node
printf 'socks5://dotm:%s@%s:%s' "$password" "$a_ip" "$socks_port" |
    record 0 fixed-node-secret on_a 'dotm secret set dae.node'
printf 'http://%s/%s' "$a_ip" "$password" |
    record 0 bad-subscription-secret on_a 'dotm secret set dae.subscription'
record 0 bad-subscription-declaration on_a 'cp hosts/lab.rb updated.rb; sed -i "s/policy: :fixed/subscription_secrets: \"dae.subscription\", policy: :fixed/" hosts/lab.rb'
verify_rejected invalid-http-subscription
printf 'https://[:]/%s' "$password" |
    record 0 invalid-ipv6-subscription-secret on_a 'dotm secret set dae.subscription'
verify_rejected invalid-ipv6-subscription
record 0 still-proxy probe "$probe_ip"
printf proxy | cmp - "$out/still-proxy.stdout"
record 0 fix-declaration on_a 'cp updated.rb hosts/lab.rb'

archive_path() {
    python3 -c 'import json, sys; print(json.load(sys.stdin)["path"])' < "$out/$1-build.stdout"
}
copy_bundle() { on_a "cat -- $(printf '%q' "$(archive_path "$1")")"; }

# Run the production installer helper with read-only binaries from VM-B.
# Bind the target root in a private mount namespace, with entirely separate
# configuration, state and systemd enablement directories.
record 0 install-build on_a 'dotm build --host lab'
copy_bundle install > "$out/install.bundle"
tar -cf "$out/install-helper.tar" -C "$(dirname "$0")/../.." src/install_cli/apply.sh
tar -rf "$out/install-helper.tar" -C "$out" install.bundle
install_check=$(cat <<'GUEST'
    work=$(mktemp -d /var/tmp/dotm-dae-install.XXXXXXXX)
    cleanup_install() {
        umount "$work/root/usr" 2>/dev/null || true
        umount "$work/root" 2>/dev/null || true
        rm -rf -- "$work"
    }
    trap cleanup_install EXIT
    tar -xf - -C "$work"
    source "$work/src/install_cli/apply.sh"
    root=$work/root
    mkdir -p "$root"/{proc,sys,dev,run,etc,var/lib/dotm,root,usr}
    ln -s usr/bin "$root/bin"
    ln -s usr/lib "$root/lib"
    ln -s usr/lib "$root/lib64"
    cp /etc/{os-release,passwd,group,nsswitch.conf} "$root/etc/"
    install -D -m 0600 /etc/dotm/age/keys.txt "$root/etc/dotm/age/keys.txt"
    mount --bind "$root" "$root"
    mount --bind /usr "$root/usr"
    mount -o remount,bind,ro "$root/usr"
    read -r digest _ < <(sha256sum "$work/install.bundle")
    install_apply "$root" 37dade00000000000000000000000235 "$work/install.bundle" "$digest"
    test -L "$root/etc/systemd/system/multi-user.target.wants/dae.service"
    test "$(stat -c %a "$root/etc/dae/config.dae")" = 600
GUEST
)
record 0 install-apply root_guest b "unshare --mount --propagation private -- bash -ec $(printf '%q' "$install_check")" < "$out/install-helper.tar"
rm -- "$out/install-helper.tar" "$out/install.bundle"
python3 - "$out/install-apply.stdout" <<'PY'
import json
import sys

with open(sys.argv[1]) as report:
    installed = json.load(report)
assert installed["command"] == "install-apply", installed
host, = installed["hosts"]
assert any(a["name"] == "restart-dae" and a["status"] == "skipped_install" for a in host["actions"]), host
unit, = [u for u in host["systemd_units"] if u["name"] == "dae.service"]
assert unit["enablement_status"] == "on_boot" and unit["running_status"] == "skipped_install", unit
PY
record 0 after-install target_snapshot
cmp "$out/before-invalid.stdout" "$out/after-install.stdout"

# Keep the timer disabled while checking the package's offline first boot data.
record 0 builtin-geo-declaration on_a "bash -s -- '$a_ip'" <<'WORKSPACE'
set -euo pipefail
cp updated.rb hosts/lab.rb
cat >> hosts/lab.rb <<RUBY
use_module "network/dae",
  geo_update: false,
  dns: { request: { rules: "qname(geosite:cn) -> asis" } },
  routing_rules: <<~RULES
    pname(NetworkManager, ssh, sshd, sshd-session, sshd-auth) -> direct
    l4proto(tcp) && sport(22) -> direct
    l4proto(tcp) && dport(22) -> direct
    dip($1) -> direct
    dip(geoip:cn) -> direct
  RULES
RUBY
WORKSPACE
record 0 packaged-geo-before root_guest b "bash -s -- '$geo_seed' '$geo_state'" <<'GUEST'
set -euo pipefail
test ! -e "$2"
for path in "$1"/geoip.dat "$1"/geosite.dat; do
    pacman -Qo "$path" >&2
    test "$(stat -c '%U:%G %a' "$path")" = 'root:root 644'
    sha256sum "$path"
done
GUEST
record 0 builtin-geo-first-apply on_a 'dotm apply --host lab --sudo --json'
record 0 builtin-geo-dae service 50s "$geo_state"
record 0 builtin-geo-first-state root_guest b "bash -s -- '$geo_seed' '$geo_state' '$geo_timer'" <<'GUEST'
set -euo pipefail
seed=$1 state=$2 timer=$3
test "$(stat -c '%U:%G %a' "$state")" = 'root:root 755'
test "$(systemctl show -P UnitFileState "$timer")" = disabled
systemctl show -P Environment dae.service | grep -F "DAE_LOCATION_ASSET=$state"
for name in geoip.dat geosite.dat; do
    test -f "$state/$name" && test ! -L "$state/$name"
    test "$(stat -c '%U:%G %a' "$state/$name")" = 'root:root 644'
    cmp -- "$seed/$name" "$state/$name"
done
GUEST

# Replace GeoIP with a valid CN category containing the probe IP. The fixture
# represents the output of a successful one-file update with the timer off.
printf '\012\016\012\002CN\022\010\012\004\306\063\144\043\020\040' |
    record 0 builtin-geo-fixture root_guest b "tee '$geo_state/geoip.dat' >/dev/null"
record 0 builtin-geo-reload root_guest b 'systemctl reload dae.service'
record 0 builtin-geo-reloaded-probe probe "$probe_ip"
printf direct | cmp - "$out/builtin-geo-reloaded-probe.stdout"

geo_state_snapshot() {
    root_guest b "bash -s -- '$geo_state' '$geo_seed'" <<'GUEST'
set -euo pipefail
test "$(find "$1" -mindepth 1 -maxdepth 1 -printf '%f\n' | LC_ALL=C sort)" = $'geoip.dat\ngeosite.dat'
sha256sum "$1/geoip.dat" "$1/geosite.dat" "$2/geoip.dat" "$2/geosite.dat"
GUEST
}
record 0 builtin-geo-updated-state geo_state_snapshot
record 0 builtin-geo-idempotent on_a 'dotm apply --host lab --sudo --json'
record 0 builtin-geo-dae-idempotent service 50s "$geo_state"
cmp "$out/builtin-geo-dae.stdout" "$out/builtin-geo-dae-idempotent.stdout"
record 0 builtin-geo-idempotent-state geo_state_snapshot
cmp "$out/builtin-geo-updated-state.stdout" "$out/builtin-geo-idempotent-state.stdout"

record 0 builtin-geo-enable-timer on_a "sed -i '/^  geo_update: false,$/d' hosts/lab.rb"
record 0 builtin-geo-apply-timer on_a 'dotm apply --host lab --sudo --json'
record 0 builtin-geo-timer root_guest b "bash -s -- '$geo_timer' '$geo_service'" <<'GUEST'
set -euo pipefail
systemctl is-enabled "$1"
systemctl is-active "$1"
test "$(systemctl show -P Unit "$1")" = "$2"
test "$(systemctl show -P Persistent "$1")" = yes
test "$(systemctl show -P RandomizedDelayUSec "$1")" = 15min
test "$(systemctl show -P StateDirectory "$2")" = loyalsoldier-v2ray-rules-dat
GUEST

geoip_fixture() {
    # V2Ray GeoIP list with a single TEST entry and 198.51.100.<octal>/32.
    printf '%b' "\012\020\012\004TEST\022\010\012\004\306\063\144\\$1\020\040"
}
geosite_fixture() {
    # V2Ray GeoSite list with a single TEST entry for test.invalid.
    printf '\012\030\012\004TEST\022\020\010\002\022\014test.invalid'
}
record 0 geo-declaration on_a "bash -s -- '$a_ip'" <<'WORKSPACE'
set -euo pipefail
cp updated.rb hosts/lab.rb
mkdir geo
cat >> hosts/lab.rb <<RUBY
use_module "network/dae",
  geo_data: "geo",
  dns: { request: { rules: "qname(geosite:test) -> asis" } },
  routing_rules: <<~RULES
    pname(NetworkManager, ssh, sshd, sshd-session, sshd-auth) -> direct
    l4proto(tcp) && sport(22) -> direct
    l4proto(tcp) && dport(22) -> direct
    dip($1) -> direct
    dip(geoip:test) -> direct
    domain(geosite:test) -> direct
  RULES
RUBY
cp hosts/lab.rb geo-valid.rb
WORKSPACE
geoip_fixture 043 | record 0 geoip-first on_a 'cat > geo/geoip.dat'
geosite_fixture | record 0 geosite on_a 'cat > geo/geosite.dat'
read -r geoip_first_sha _ < <(geoip_fixture 043 | sha256sum)
read -r geoip_update_sha _ < <(geoip_fixture 044 | sha256sum)
read -r geosite_sha _ < <(geosite_fixture | sha256sum)
geoip_first=/etc/dae/assets/geoip-$geoip_first_sha.dat
geoip_update=/etc/dae/assets/geoip-$geoip_update_sha.dat
geosite=/etc/dae/assets/geosite-$geosite_sha.dat

record 0 geo-first-apply on_a 'dotm apply --host lab --sudo --json'
record 0 running-geo-first service 50s
record 0 geo-source-switch root_guest b "bash -s -- '$geo_timer'" <<'GUEST'
set -euo pipefail
test "$(systemctl show -P UnitFileState "$1")" = disabled
test "$(systemctl show -P ActiveState "$1")" = inactive
! systemctl show -P Environment dae.service | grep -q 'DAE_LOCATION_ASSET='
GUEST
record 0 geo-direct probe "$probe_ip"
printf direct | cmp - "$out/geo-direct.stdout"
geoip_fixture 044 | record 0 geoip-update on_a 'cat > geo/geoip.dat'
record 0 geo-update-apply on_a 'dotm apply --host lab --sudo --json'
record 0 running-geo-update service 50s
if cmp -s "$out/running-geo-first.stdout" "$out/running-geo-update.stdout"; then
    printf '%s\n' 'GeoIP-only update did not restart dae' >&2
    exit 1
fi
record 0 geo-update-proxy probe "$probe_ip"
printf proxy | cmp - "$out/geo-update-proxy.stdout"

check_geo_files() {
    root_guest b "bash -s -- '$geoip_first' '$geoip_update' '$geosite'" <<'GUEST'
set -euo pipefail
for path in "$@"; do
    name=${path%.dat}
    printf '%s  %s\n' "${name##*-}" "$path" | sha256sum --check
    stat -c '%U:%G %a' "$path" | grep -Fx 'root:root 644'
done
GUEST
}
record 0 geo-files-before-rejection check_geo_files
record 0 before-invalid-geo target_snapshot
record 0 geo-missing-category on_a 'sed "s/geoip:test/geoip:missing/" geo-valid.rb > hosts/lab.rb'
verify_rejected invalid-geo-rule before-invalid-geo
record 0 geo-valid-declaration on_a 'cp geo-valid.rb hosts/lab.rb'
printf '%s' 'not a V2Ray GeoIP file' | record 0 geo-corrupt-source on_a 'cat > geo/geoip.dat'
verify_rejected invalid-geodata before-invalid-geo
record 0 geo-files-after-rejection check_geo_files
cmp "$out/geo-files-before-rejection.stdout" "$out/geo-files-after-rejection.stdout"
record 0 geo-rejected-still-proxy probe "$probe_ip"
printf proxy | cmp - "$out/geo-rejected-still-proxy.stdout"

record 0 disable-declaration on_a "printf '%s\n' 'systemd.disable \"dae.service\", \"$geo_timer\", scope: :system' > hosts/lab.rb"
record 0 disable-service on_a 'dotm apply --host lab --sudo --json'
record 0 withdraw-plan on_a 'dotm plan --host lab --sudo --json'
record 0 withdraw-build on_a 'dotm build --host lab'
copy_bundle withdraw > "$out/withdraw.bundle"
python3 - "$out" "$config" "$dropin" "$geoip_first" "$geoip_update" "$geosite" \
    "$geo_updater" "/etc/systemd/system/$geo_timer" "/etc/systemd/system/$geo_service" \
    > "$out/withdraw.frame" <<'PY'
import hashlib
import json
import re
import sys
from pathlib import Path

out = Path(sys.argv[1])
bundle = (out / "withdraw.bundle").read_bytes()
digest = hashlib.sha256(bundle).hexdigest()
host, = json.loads((out / "withdraw-plan.stdout").read_text())["hosts"]
assert digest == host["bundle_sha256"], host
candidates = host["delete_candidates"]
paths = {c["path"] for c in candidates}
expected = set(sys.argv[2:])
assert expected <= paths, candidates
# A candidate data file can have been published before main configuration validation failed.
assert all(re.fullmatch(r"/etc/dae/assets/geo(?:ip|site)-[0-9a-f]{64}\.dat", path)
           for path in paths - expected), candidates
header = dict(
    frame_version=1, expect_sha256=digest, bundle_size=len(bundle),
    delete_decisions=[
        dict(path=c["path"], action="delete", fingerprint=c["fingerprint"]) for c in candidates
    ],
)
sys.stdout.buffer.write(json.dumps(header).encode() + b"\n" + bundle)
PY
record 0 withdraw root_guest b 'dotm apply --bundle - --json' < "$out/withdraw.frame"
rm -- "$out/withdraw.frame" "$out/withdraw.bundle"
record 0 restore root_guest b "bash -ec '
    test ! -e \"$config\" && test ! -e \"$dropin\"
    test ! -e \"$geoip_first\" && test ! -e \"$geoip_update\" && test ! -e \"$geosite\"
    test ! -e \"$geo_updater\" && test ! -e /etc/systemd/system/$geo_timer && test ! -e /etc/systemd/system/$geo_service
    test -f \"$geo_state/geoip.dat\" && test -f \"$geo_state/geosite.dat\"
    test \"\$(systemctl show -P ActiveState dae.service)\" = inactive
    test \"\$(systemctl show -P UnitFileState dae.service)\" = disabled
    dotm decrypt \"$config.bak\" -o \"$config\"
    chmod \"$original_mode\" \"$config\"
    test \"\$(stat -c \"%U:%G %a\" \"$config\")\" = \"root:root $original_mode\"
    sha256sum \"$config\" \"$vendor\"
'"
cmp <(tail -n2 "$out/b-package.stdout") "$out/restore.stdout"
record 0 withdrawn-direct probe "$probe_ip"
printf direct | cmp - "$out/withdrawn-direct.stdout"
record 0 journal root_guest b "journalctl -b --no-pager -u dae.service -u '$geo_service'"
record 0 state-redacted root_guest b "bash -c 'grep -aqF \"$prefix\" /var/lib/dotm/state.db*; [[ \$? == 1 ]]'"
record 0 b-target-only remote b "$target_only"
printf 'dae module acceptance passed. Evidence directory %s\n' "$out"
