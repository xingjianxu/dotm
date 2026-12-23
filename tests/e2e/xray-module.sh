#!/usr/bin/env bash
set -euo pipefail
umask 077

[[ $# == 1 && -f $1/current/ssh_config ]] || {
    echo 'Usage: xray-module.sh /data/dotm/runs/<fresh-dual-run>' >&2
    exit 2
}
run=$1
xray_package=${XRAY_PACKAGE:-xray-bin}
case $xray_package in
    xray|xray-bin) ;;
    *) echo 'XRAY_PACKAGE must be xray or xray-bin' >&2; exit 2 ;;
esac
config=$run/current/ssh_config
out=$(mktemp -d "$run/xray-module.XXXXXXXX")
printf 'Evidence directory %s\n' "$out"

remote() { timeout 8m ssh -T -F "$config" "$@"; }
source "$(dirname "$0")/age-fixture.sh"
workspace=$(remote a 'mktemp -d /var/tmp/dotm-xray.XXXXXXXX')
on_a() { remote a "cd '$workspace' && $1"; }
root_guest() {
    local guest=$1
    shift
    remote "admin-$guest" "sudo -n $*"
}
record_status() {
    local expected=$1 label=$2 code=0
    shift 2
    "$@" > "$out/$label.stdout" 2> "$out/$label.stderr" || code=$?
    printf '%s\t%s\t%s\n' "$label" "$expected" "$code" | tee -a "$out/status"
    if (( code != expected )); then
        cat "$out/$label.stderr" >&2
        return 1
    fi
}
record() { record_status 0 "$@"; }

tag=$(basename "$workspace")
sudoers="/etc/sudoers.d/${tag//./-}"
upload="/var/tmp/$tag.pkg.tar.zst"
probe_unit=
probe_ip=93.184.216.34
probe_addr_added=
cleanup() {
    if [[ -n $probe_unit ]]; then
        root_guest b "systemctl stop '$probe_unit'" || true
    fi
    if [[ -n $probe_addr_added ]]; then
        root_guest b "ip addr del '$probe_ip/32' dev lo" || true
    fi
    remote a "rm -rf -- '$workspace'" || true
    root_guest a "rm -f -- '$sudoers'" || true
    remote admin-b "rm -f -- '$upload'" || true
}
trap cleanup EXIT

target_only='! command -v ruby && ! command -v git && ! findmnt -rn -t 9p,virtiofs'
record a-version remote a 'sha256sum /usr/bin/dotm && pacman -Q dotm base-devel && paru --version && ruby --disable-gems -rerb -e "puts RUBY_VERSION"'
record b-version remote b "$target_only && sha256sum /usr/bin/dotm && pacman -Q dotm"
diff <(head -n 1 "$out/a-version.stdout") <(head -n 1 "$out/b-version.stdout")

printf '%s\n' 'runner ALL=(root) NOPASSWD: /usr/bin/pacman' |
    record a-build-permission root_guest a "install -m 0440 /dev/stdin '$sudoers' && sudo -n visudo -cf '$sudoers'"
record a-package-build on_a "set -e; timeout 2m paru -G '$xray_package'; cd '$xray_package'; export PKGDEST=\"\$PWD\"; timeout 5m makepkg --syncdeps --noconfirm --nosign"
record a-remove-build-permission root_guest a "rm -f -- '$sudoers'"
package=$(on_a "cd '$xray_package' && PKGDEST=\"\$PWD\" makepkg --packagelist | grep -E '/$xray_package-[0-9][^/]*\.pkg\.tar\.zst$'")
record a-package root_guest a "timeout 5m pacman -U --needed --noconfirm -- '$package'"
on_a "cat '$package'" | record b-package-upload remote admin-b "umask 077; cat > '$upload'"
record b-package root_guest b "timeout 5m pacman -U --needed --noconfirm -- '$upload'"
for guest in a b; do
    record "$guest-xray-version" remote "$guest" "pacman -Q '$xray_package' && xray version"
    record "$guest-vendor-attributes" root_guest "$guest" "bash -s -- '$xray_package'" <<'GUEST'
set -euo pipefail
if [[ -f /etc/xray/config.json ]]; then
    stat -c '%U:%G:%a' /etc/xray/config.json
else
    [[ $1 == xray ]]
    [[ $(systemctl show -P User xray.service) == xray ]]
    [[ $(systemctl show -P DynamicUser xray.service) == no ]]
    group=$(systemctl show -P Group xray.service)
    [[ -n $group ]] || group=$(id -gn xray)
    printf 'root:%s:640\n' "$group"
fi
GUEST
done
cmp "$out/a-xray-version.stdout" "$out/b-xray-version.stdout"

record a-preset root_guest a '/usr/bin/dotm config set host client'
record b-preset root_guest b '/usr/bin/dotm config set host lab'
record age-fixture seed_age_fixture "$workspace" a b

record declarations-and-plans on_a "bash -s -- '$xray_package'" <<'GUEST'
set -euo pipefail
umask 077
server=$(ssh -G lab | awk '$1 == "hostname" {print $2}')
[[ $server =~ ^[0-9]+\.[0-9]+\.[0-9]+\.[0-9]+$ ]]
uuid=$(xray uuid)
pair=$(xray x25519)
private_key=$(awk -F ': ' '$1 ~ /^Private ?[Kk]ey$/ {print $2}' <<< "$pair")
public_key=$(awk -F ': ' '$1 ~ /^(Public ?[Kk]ey|Password( \([Pp]ublic ?[Kk]ey\))?)$/ {print $2}' <<< "$pair")
[[ -n $uuid && -n $private_key && -n $public_key ]]

cat > hosts/lab.rb <<RUBY
use_module "network/xray", package: "$1", role: :server, uuid_secret: "@/secrets/xray.uuid.age", private_key_secret: "@/secrets/xray.private_key.age"
RUBY
cat > hosts/client.rb <<RUBY
use_module "network/xray", package: "$1", role: :client, server: "$server", uuid_secret: "@/secrets/xray.uuid.age", public_key_secret: "@/secrets/xray.public_key.age",
  log_level: :warning, extra_config: {stats: {}, log: {dnsLog: false}}
RUBY
printf '%s\n' "$private_key" | dotm secret encrypt secrets/xray.private_key.age
printf '%s\r\n' "$uuid" | dotm secret encrypt secrets/xray.uuid.age
printf '%s\n' "$public_key" | dotm secret encrypt secrets/xray.public_key.age

dotm build --json --host lab > lab.build
dotm build --json --host client > client.build
dotm plan --host lab --json > lab.plan 2> lab.plan.err
dotm plan --json > client.plan 2> client.plan.err
if printf '%s\n' "$uuid" "$private_key" "$public_key" |
    grep -Fq -f - -- lab.plan lab.plan.err client.plan client.plan.err; then
    echo 'Xray credential found in plan output' >&2
    exit 1
else
    [[ $? == 1 ]]
fi
GUEST
for host in lab client; do
    record "$host-build" on_a "cat '$host.build'"
    record "$host-plan" on_a "cat '$host.plan'"
    record "$host-plan-stderr" on_a "cat '$host.plan.err'"
done
python3 - "$out" <<'PY'
import json
import sys
from pathlib import Path

out = Path(sys.argv[1])
for name in ("lab", "client"):
    built = json.loads((out / f"{name}-build.stdout").read_text())["hosts"][0]
    plan, = json.loads((out / f"{name}-plan.stdout").read_text())["hosts"]
    assert plan["host"] == name and plan["exit_code"] == 0, plan
    assert plan["bundle_sha256"] == built["sha256"], plan
    config = next(change for change in plan["changes"] if change["path"] == "/etc/xray/config.json")
    content = next(diff for diff in config["diff"] if diff["attribute"] == "content")
    assert content["after"] == "redacted" and content["before"] in (None, "redacted"), content
PY

record lab-apply on_a 'dotm apply --host lab --json'
record client-apply on_a 'dotm apply --json'

for guest in a b; do
    record "$guest-config-attributes" root_guest "$guest" "stat -c '%U:%G:%a' /etc/xray/config.json"
    cmp "$out/$guest-vendor-attributes.stdout" "$out/$guest-config-attributes.stdout"
    record "$guest-service" root_guest "$guest" "bash -s -- '$guest' '$xray_package'" <<'GUEST'
set -euo pipefail
config=/etc/xray/config.json
dropin=/etc/systemd/system/xray.service.d/50-dotm-config.conf
test ! -e "$dropin"
! systemctl show -p DropInPaths --value xray.service | grep -F "$dropin"
systemctl is-enabled xray.service
listeners_ready() {
    if [[ $1 == a ]]; then
        ss -Hltnp 'sport = :6464 or sport = :6465' | grep -F "pid=$pid," |
            awk '{print $4}' | sort | cmp -s - <(printf '%s\n' '127.0.0.1:6464' '127.0.0.1:6465')
    else
        ss -Hltnp 'sport = :443' | grep -F "pid=$pid,"
    fi
}
for attempt in {1..20}; do
    if systemctl is-active --quiet xray.service &&
       pid=$(systemctl show -p MainPID --value xray.service) &&
       [[ $pid =~ ^[1-9][0-9]*$ ]] && listeners_ready "$1"; then
        break
    fi
    if (( attempt == 20 )); then
        echo 'Xray listeners did not become ready' >&2
        exit 1
    fi
    sleep 0.2
done
mapfile -d '' -t command < "/proc/$pid/cmdline"
case $2 in
    xray) [[ "${command[*]}" == "/usr/bin/xray run -confdir /etc/xray/" ]] ;;
    xray-bin) [[ "${command[*]}" == "/usr/bin/xray run -config $config" ]] ;;
esac
xray run -test -config "$config" >/dev/null 2>&1 || {
    echo 'xray configuration test failed (details redacted)' >&2
    exit 1
}
if [[ $1 == a ]]; then
    ruby --disable-gems -rjson -e '
        config = JSON.parse(File.read(ARGV.fetch(0)))
        abort "missing Xray extra_config" unless config["stats"] == {} &&
          config["log"] == {"dnsLog" => false, "loglevel" => "warning"}
    ' "$config"
    printf '%s\n' 'TCP 127.0.0.1:6464 127.0.0.1:6465'
fi
GUEST
done

client_state='bash -ec "systemctl is-active xray.service; systemctl show -p MainPID --value xray.service; stat -c %i /etc/xray/config.json; sha256sum /etc/xray/config.json"'
record a-before-invalid root_guest a "$client_state"
record_status 1 a-invalid-apply root_guest a "bash -s -- '$workspace'" <<'GUEST'
set -euo pipefail
cd "$1"
credentials=$(ruby --disable-gems -rjson -e '
    config = JSON.parse(File.read("/etc/xray/config.json"))
    outbound = config.fetch("outbounds").fetch(0)
    uuid = outbound.dig("settings", "vnext", 0, "users", 0, "id")
    public_key = outbound.dig("streamSettings", "realitySettings", "publicKey")
    abort "missing Xray credentials" unless [uuid, public_key].all? { |value| value.is_a?(String) && !value.empty? }
    puts uuid, public_key
')
status=0
runuser -u runner -- bash -s <<'RUNNER' || status=$?
set -euo pipefail
cp hosts/client.rb client.rb.valid
cat >> hosts/client.rb <<'RUBY'
use_module "network/xray", extra_config: {routing: {rules: "dotm-invalid"}}
RUBY
dotm apply --json > client.invalid 2> client.invalid.err
RUNNER
if grep -Fq -f <(printf '%s\n' "$credentials") -- client.invalid client.invalid.err; then
    echo 'Xray credential found in apply output' >&2
    exit 2
else
    [[ $? == 1 ]] || exit 2
fi
cat client.invalid.err >&2
cat client.invalid
exit "$status"
GUEST
python3 - "$out/a-invalid-apply.stdout" <<'PY'
import json
import sys
from pathlib import Path

host, = json.loads(Path(sys.argv[1]).read_text())["hosts"]
assert any(
    "file validation failed" in error["message"]
    and "(output redacted for sensitive file)" in error["message"]
    for error in host["errors"]
), host
PY
record a-after-invalid root_guest a "$client_state"
cmp "$out/a-before-invalid.stdout" "$out/a-after-invalid.stdout"
record a-restored-apply on_a 'mv client.rb.valid hosts/client.rb && dotm apply --json'
python3 - "$out/a-restored-apply.stdout" <<'PY'
import json
import sys
from pathlib import Path

host, = json.loads(Path(sys.argv[1]).read_text())["hosts"]
assert host["changes"] and all(change["change"] == "unchanged" for change in host["changes"]), host
PY

probe_unit="${tag//./-}-http.service"
probe_addr_added=1
record b-http-probe root_guest b "bash -s -- '$probe_unit' '$tag' '$probe_ip'" <<'GUEST'
set -euo pipefail
ip addr replace "$3/32" dev lo
systemd-run --quiet --collect --unit="$1" --property=RuntimeMaxSec=45s --expand-environment=no \
    /usr/bin/systemd-socket-activate --listen="$3:18096" --accept --inetd -- \
    /bin/sh -c '
        cr=$(printf "\r")
        while IFS= read -r line && [ "$line" != "$cr" ]; do :; done
        printf "HTTP/1.1 200 OK\r\nContent-Length: %s\r\nConnection: close\r\n\r\n%s" "${#1}" "$1"
    ' sh "$2"
for _ in {1..20}; do
    systemctl is-active --quiet "$1" || exit 1
    if ss -Hltn 'sport = :18096' | grep -F "$3:18096"; then
        exit 0
    fi
    sleep 0.1
done
exit 1
GUEST
record a-socks-probe on_a "curl -q --fail --silent --show-error --max-time 15 --noproxy '' --socks5-hostname 127.0.0.1:6464 http://$probe_ip:18096/"
printf '%s' "$tag" | cmp - "$out/a-socks-probe.stdout"
record b-http-stop root_guest b "bash -c 'systemctl stop \"$probe_unit\" && ip addr del \"$probe_ip/32\" dev lo'"
probe_unit=
probe_addr_added=

record a-tproxy-apply on_a 'echo '\''use_module "network/xray", tproxy_port: 5200, tproxy_network: :tcp_udp'\'' >> hosts/client.rb && dotm apply --json'
record a-tproxy-listeners root_guest a 'bash -s' <<'GUEST'
set -euo pipefail
ruby --disable-gems -rjson -e '
    config = JSON.parse(File.read("/etc/xray/config.json"))
    entry = config.fetch("inbounds").find { |item| item["tag"] == "all-in" }
    abort "invalid TPROXY inbound" unless entry &&
      entry.values_at("protocol", "listen", "port") == ["dokodemo-door", "0.0.0.0", 5200] &&
      entry["settings"] == {"network" => "tcp,udp", "followRedirect" => true} &&
      entry.dig("streamSettings", "sockopt", "tproxy") == "tproxy"
'
for attempt in {1..20}; do
    if systemctl is-active --quiet xray.service &&
       pid=$(systemctl show -p MainPID --value xray.service) &&
       [[ $pid =~ ^[1-9][0-9]*$ ]] &&
       tcp=$(ss -Hlnpt 'sport = :5200' | grep -F "pid=$pid,") &&
       udp=$(ss -Hlnpu 'sport = :5200' | grep -F "pid=$pid,"); then
        printf '%s\n' "$tcp" "$udp"
        exit 0
    fi
    (( attempt < 20 )) && sleep 0.2
done
echo 'Xray TPROXY listeners did not become ready' >&2
exit 1
GUEST
record b-target-only remote b "$target_only"
