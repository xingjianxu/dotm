#!/usr/bin/env bash
set -euo pipefail
source "$(dirname "$0")/original-fixture.sh"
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
xray_archive=${XRAY_PACKAGE_FILE:-}
xray_sha=${XRAY_PACKAGE_SHA256:-}
xray_version=${XRAY_PACKAGE_VERSION:-}
xray_aur=${XRAY_PACKAGE_AUR_COMMIT:-}
baseline_archive=${DOTM_BASELINE_PACKAGE_FILE:-}
baseline_sha=${DOTM_BASELINE_PACKAGE_SHA256:-}
candidate_archive=${DOTM_CANDIDATE_PACKAGE_FILE:-}
candidate_sha=${DOTM_CANDIDATE_PACKAGE_SHA256:-}
if [[ -n $xray_archive$xray_sha$xray_version$xray_aur ]]; then
    [[ -r $xray_archive && $xray_sha =~ ^[0-9a-f]{64}$ &&
        $xray_version =~ ^[0-9][[:alnum:]._:~+-]*$ &&
        $xray_aur =~ ^[0-9a-f]{40}$ ]] || {
        echo 'Fixed Xray requires XRAY_PACKAGE_FILE, XRAY_PACKAGE_SHA256, XRAY_PACKAGE_VERSION and XRAY_PACKAGE_AUR_COMMIT' >&2
        exit 2
    }
fi
if [[ -n $baseline_archive$baseline_sha ]]; then
    [[ -r $baseline_archive && $baseline_sha =~ ^[0-9a-f]{64}$ && -n $xray_archive &&
        $xray_package == xray && -n $candidate_archive ]] || {
        echo 'Migration requires fixed xray and both baseline and candidate dotm package inputs' >&2
        exit 2
    }
fi
if [[ -n $candidate_archive$candidate_sha ]]; then
    [[ -r $candidate_archive && $candidate_sha =~ ^[0-9a-f]{64}$ ]] || {
        echo 'Candidate dotm requires DOTM_CANDIDATE_PACKAGE_FILE and DOTM_CANDIDATE_PACKAGE_SHA256' >&2
        exit 2
    }
fi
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
probe_direct_blocked=
cover_name=www.iqiyi.com
cover_port=443
probe_addr_added=
cleanup() {
    if [[ -n $probe_unit ]]; then
        root_guest b "systemctl stop '$probe_unit'" || true
    fi
    if [[ -n $probe_addr_added ]]; then
        root_guest b "ip addr del '$probe_ip/32' dev lo" || true
    fi
    if [[ -n $probe_direct_blocked ]]; then
        root_guest a "ip route del unreachable '$probe_ip/32'" || true
    fi
    remote a "rm -rf -- '$workspace'" || true
    root_guest a "rm -f -- '$sudoers'" || true
    for guest in a b; do
        remote "admin-$guest" "rm -f -- '$upload'" || true
    done
}
trap cleanup EXIT

target_only='! command -v git && ! findmnt -rn -t 9p,virtiofs && test -z "$(find /home /var/tmp \( -name .git -o -name hosts \) -print)"'
install_archive() {
    local label=$1 name=$2 sha=$3 version=$4 archive=$5 guest
    if [[ -n $archive ]]; then
        printf '%s  %s\n' "$sha" "$archive" | sha256sum --check --status
    fi
    for guest in a b; do
        if [[ -n $archive ]]; then
            record "$guest-$label-upload" remote "admin-$guest" "umask 077; cat > '$upload'" < "$archive"
        fi
        record "$guest-$label-archive" remote "admin-$guest" "bash -s -- '$upload' '$name' '$sha' '$version'" <<'GUEST'
set -euo pipefail
actual_sha=$(sha256sum "$1")
[[ ${actual_sha%% *} == "$3" ]]
info=$(bsdtar -xOf "$1" .PKGINFO)
grep -Fx "pkgname = $2" <<< "$info"
if [[ -n $4 ]]; then
    grep -Fx "pkgver = $4" <<< "$info"
else
    grep '^pkgver = ' <<< "$info"
fi
printf 'sha256 = %s\n' "$3"
GUEST
    done
    for guest in a b; do
        record "$guest-$label" root_guest "$guest" "timeout 5m pacman -U --needed --noconfirm -- '$upload'"
        remote "admin-$guest" "rm -f -- '$upload'"
    done
}

if [[ -n $baseline_archive ]]; then
    install_archive dotm-baseline dotm "$baseline_sha" '' "$baseline_archive"
elif [[ -n $candidate_archive ]]; then
    install_archive dotm-candidate dotm "$candidate_sha" '' "$candidate_archive"
fi
record a-version remote a 'sha256sum /usr/bin/dotm && pacman -Q dotm base-devel && ruby --disable-gems -rerb -e "abort RUBY_VERSION unless RUBY_VERSION.start_with?(%q(3.4.)); puts RUBY_VERSION"'
record b-version root_guest b "bash -ec '$target_only' && sha256sum /usr/bin/dotm && pacman -Q dotm"
diff <(head -n 1 "$out/a-version.stdout") <(head -n 1 "$out/b-version.stdout")

if [[ -n $xray_archive ]]; then
    printf '%s\t%s\t%s\t%s\n' "$xray_package" "$xray_version" "$xray_aur" "$xray_sha" > "$out/xray-aur-source.tsv"
    install_archive package "$xray_package" "$xray_sha" "$xray_version" "$xray_archive"
else
    printf '%s\n' 'runner ALL=(root) NOPASSWD: /usr/bin/pacman' |
        record a-build-permission root_guest a "install -m 0440 /dev/stdin '$sudoers' && sudo -n visudo -cf '$sudoers'"
    record a-package-build on_a "set -e; paru --version; timeout 2m paru -G '$xray_package'; cd '$xray_package'; git rev-parse HEAD; export PKGDEST=\"\$PWD\"; timeout 5m makepkg --syncdeps --noconfirm --nosign"
    record a-remove-build-permission root_guest a "rm -f -- '$sudoers'"
    package=$(on_a "cd '$xray_package' && PKGDEST=\"\$PWD\" makepkg --packagelist | grep -E '/$xray_package-[0-9][^/]*\.pkg\.tar\.zst$'")
    xray_sha=$(on_a "sha256sum '$package' | cut -d' ' -f1")
    for guest in a b; do
        on_a "cat '$package'" | record "$guest-package-upload" remote "admin-$guest" "umask 077; cat > '$upload'"
    done
    install_archive package "$xray_package" "$xray_sha" '' ''
fi

if [[ $xray_package == xray-bin && -n $xray_archive ]]; then
    record_status 23 a-core-rejects-legacy remote a 'xray run -test -format json -c stdin:' <<'JSON'
{"outbounds":[{"protocol":"vless","tag":"proxy","settings":{"vnext":[{"address":"example.test","port":443,"users":[{"id":"7adb67cb-a3fd-4d65-b1da-edec2664f680","encryption":"none","flow":"xtls-rprx-vision"}]}]}}]}
JSON
    cat "$out/a-core-rejects-legacy."{stdout,stderr} | grep -F 'settings.vnext'
fi

for guest in a b; do
    record "$guest-arch" remote "$guest" "uname -rm && grep '^Server = ' /etc/pacman.d/mirrorlist"
    record "$guest-xray-version" remote "$guest" "pacman -Q '$xray_package' && xray version && sha256sum /usr/bin/xray"
    record "$guest-vendor-attributes" root_guest "$guest" "bash -s -- '$xray_package'" <<'GUEST'
set -euo pipefail
if [[ -f /etc/xray/config.json ]]; then
    [[ $1 == xray-bin ]]
    stat -c '%u:%g:%U:%G:%a' /etc/xray/config.json
else
    [[ $1 == xray ]]
    [[ $(systemctl show -P User xray.service) == xray ]]
    [[ $(systemctl show -P DynamicUser xray.service) == no ]]
    group=$(systemctl show -P Group xray.service)
    [[ -n $group ]] || group=$(id -gn xray)
    printf '0:%s:root:%s:640\n' "$(getent group "$group" | cut -d: -f3)" "$group"
fi
GUEST
done
cmp "$out/a-xray-version.stdout" "$out/b-xray-version.stdout"
if [[ -n $xray_version ]]; then
    grep -Fx "$xray_package $xray_version" "$out/a-xray-version.stdout"
fi

record b-cover-tls remote b "bash -s -- '$cover_name' '$cover_port'" <<'GUEST'
set -euo pipefail
printf 'Reality SNI %s, decoy %s:%s\n' "$1" "$1" "$2"
getent ahostsv4 "$1"
handshake=$(timeout 15 openssl s_client -connect "$1:$2" -servername "$1" -verify_hostname "$1" \
    -verify_return_error -alpn h2 -tls1_3 -brief </dev/null 2>&1)
grep -F 'Protocol version: TLSv1.3' <<< "$handshake"
grep -F 'Verification: OK' <<< "$handshake"
GUEST

record a-preset root_guest a '/usr/bin/dotm config set host client'
record b-preset root_guest b '/usr/bin/dotm config set host lab'
record age-fixture seed_age_fixture "$workspace" a b

record declarations on_a "bash -s -- '$xray_package' '$cover_name' '$cover_port'" <<'GUEST'
set -euo pipefail
umask 077
server=$(ssh -G lab | awk '$1 == "hostname" {print $2}')
[[ $server =~ ^[0-9]+\.[0-9]+\.[0-9]+\.[0-9]+$ ]]
uuid=$(xray uuid)
pair=$(xray x25519)
private_key=$(awk -F ': ' '$1 ~ /^Private ?[Kk]ey$/ {print $2}' <<< "$pair")
public_key=$(awk -F ': ' '$1 ~ /^(Public ?[Kk]ey|Password( \([Pp]ublic ?[Kk]ey\))?)$/ {print $2}' <<< "$pair")
[[ -n $uuid && -n $private_key && -n $public_key ]]
printf '%s\n' "$uuid" "$public_key" "$private_key" > credentials
printf '%s\n' "$server"

cat > hosts/lab.rb <<RUBY
use_module "network/xray", package: "$1", role: :server, server_name: "$2", dest: "$2:$3",
  uuid_secret: "@/secrets/xray.uuid.age", private_key_secret: "@/secrets/xray.private_key.age"
RUBY
cat > hosts/client.rb <<RUBY
use_module "network/xray", package: "$1", role: :client, server: "$server", server_name: "$2",
  uuid_secret: "@/secrets/xray.uuid.age", public_key_secret: "@/secrets/xray.public_key.age",
  log_level: :warning, extra_config: {stats: {}, log: {dnsLog: false}}
RUBY
printf '%s\n' "$private_key" | dotm secret encrypt secrets/xray.private_key.age
printf '%s\r\n' "$uuid" | dotm secret encrypt secrets/xray.uuid.age
printf '%s\n' "$public_key" | dotm secret encrypt secrets/xray.public_key.age
GUEST

verified_dotm() {
    local label=$1 command
    shift
    printf -v command '%q ' "$label" "$@"
    on_a "bash -s -- $command" <<'GUEST'
set -euo pipefail
label=$1
shift
code=0
dotm "$@" > "$label.json" 2> "$label.err" || code=$?
if grep -Fq -f credentials -- "$label.json" "$label.err"; then
    echo 'Xray credential found in dotm evidence' >&2
    exit 2
else
    [[ $? == 1 ]]
fi
cat "$label.err" >&2
cat "$label.json"
exit "$code"
GUEST
}

file_state() {
    root_guest "$1" 'bash -s' <<'GUEST'
set -euo pipefail
systemctl show -p ActiveState -p UnitFileState -p MainPID xray.service
shopt -s nullglob
for path in /etc/xray/config.json /etc/xray/config.json.bak*; do
    if [[ -e $path ]]; then
        stat -c '%n %i %u:%g:%U:%G:%a' "$path"
        sha256sum "$path"
    fi
done
GUEST
}

for guest in a b; do
    record "$guest-before-plan" file_state "$guest"
done
record lab-build verified_dotm lab-build build --host lab --json
record client-build verified_dotm client-build build --host client --json
record lab-plan verified_dotm lab-plan plan --host lab --json
record client-plan verified_dotm client-plan plan --json
for guest in a b; do
    record "$guest-after-plan" file_state "$guest"
    cmp "$out/$guest-before-plan.stdout" "$out/$guest-after-plan.stdout"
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

record lab-apply verified_dotm lab-apply apply --host lab --json
record client-apply verified_dotm client-apply apply --json

verify_service() {
    root_guest "$1" "bash -s -- '$1' '$xray_package'" <<'GUEST'
set -euo pipefail
config=/etc/xray/config.json
fragment=/usr/lib/systemd/system/xray.service
printf 'enabled: '
systemctl is-enabled xray.service
printf 'active: '
systemctl is-active xray.service
systemctl show -p FragmentPath -p ExecStart -p MainPID -p User -p Group -p DropInPaths xray.service
[[ $(systemctl show -P FragmentPath xray.service) == "$fragment" ]]
[[ $(pacman -Qoq "$fragment") == "$2" ]]
[[ -z $(systemctl show -P DropInPaths xray.service) ]]
case $2 in
    xray) expected='/usr/bin/xray run -confdir /etc/xray/'
          [[ $(find /etc/xray -maxdepth 1 -iname '*.json' -print) == "$config" ]] ;;
    xray-bin) expected="/usr/bin/xray run -config $config" ;;
esac
exec_start=$(systemctl show -P ExecStart xray.service)
[[ $exec_start == *"argv[]=$expected ;"* ]]
for attempt in {1..30}; do
    pid=$(systemctl show -P MainPID xray.service)
    if [[ $pid =~ ^[1-9][0-9]*$ ]]; then
        if [[ $1 == a ]]; then
            listeners=$(ss -Hltnp 'sport = :6464 or sport = :6465' | awk -v pid="$pid" 'index($0, "pid=" pid ",") {print $4}' | sort)
            if [[ $listeners == $'127.0.0.1:6464\n127.0.0.1:6465' ]]; then
                break
            fi
        else
            listeners=$(ss -Hltnp 'sport = :443' | awk -v pid="$pid" 'index($0, "pid=" pid ",") {print $4}')
            if [[ -n $listeners ]]; then
                break
            fi
        fi
    fi
    if (( attempt == 30 )); then
        echo 'Xray listeners did not become ready' >&2
        exit 1
    fi
    sleep 0.2
done
printf 'TCP listeners (PID %s): %s\n' "$pid" "$listeners"
mapfile -d '' -t command < "/proc/$pid/cmdline"
printf 'argv: %s\n' "${command[*]}"
[[ ${command[*]} == "$expected" ]]
[[ $(readlink "/proc/$pid/exe") == /usr/bin/xray ]]
user=$(systemctl show -P User xray.service)
effective_uid=$(awk '/^Uid:/ {print $3}' "/proc/$pid/status")
effective_gid=$(awk '/^Gid:/ {print $3}' "/proc/$pid/status")
group=$(systemctl show -P Group xray.service)
if [[ -n $group ]]; then
    group_id=$(getent group "$group" | cut -d: -f3)
else
    group_id=$(id -g "${user:-root}")
fi
printf 'process UID:GID %s:%s\n' "$effective_uid" "$effective_gid"
[[ $effective_uid == "$(id -u "${user:-root}")" && $effective_gid == "$group_id" ]]
stat -c '%u:%g:%U:%G:%a' "$config"
GUEST
}

verify_client_config() {
    root_guest a "bash -s -- '$workspace' '$(cat "$out/declarations.stdout")' '$cover_name' '$1'" <<'GUEST'
set -euo pipefail
ruby --disable-gems -rjson -rdigest - "$@" <<'RUBY'
workspace, server, cover, form = ARGV
uuid, public_key = File.readlines(File.join(workspace, "credentials"), chomp: true)
config = JSON.parse(File.read("/etc/xray/config.json"))
outbound = config.fetch("outbounds").fetch(0)
expected = {"address" => server, "port" => 443, "id" => uuid,
            "encryption" => "none", "flow" => "xtls-rprx-vision"}
settings = outbound.fetch("settings")
if form == "legacy"
  endpoint = expected.slice("address", "port")
  endpoint["users"] = [expected.slice("id", "encryption", "flow")]
  abort "invalid legacy VLESS outbound" unless settings == {"vnext" => [endpoint]}
else
  abort "invalid flat VLESS outbound" unless settings == expected
end
outbound["settings"] = expected
abort "invalid Xray extra_config" unless config["stats"] == {} &&
  config["log"] == {"dnsLog" => false, "loglevel" => "warning"}
abort "invalid proxy name, network or credentials" unless
  outbound.values_at("tag", "protocol") == ["proxy", "vless"] &&
  outbound["streamSettings"].values_at("network", "security") == ["tcp", "reality"] &&
  outbound.dig("streamSettings", "realitySettings") ==
    {"serverName" => cover, "fingerprint" => "chrome", "publicKey" => public_key, "shortId" => ""}
if form == "tproxy"
  inbound, extra = config.fetch("inbounds")
  abort "invalid TPROXY inbound" unless inbound && !extra &&
    inbound.values_at("tag", "protocol", "listen", "port") == ["all-in", "dokodemo-door", "0.0.0.0", 5200] &&
    inbound["settings"] == {"network" => "tcp,udp", "followRedirect" => true} &&
    inbound.dig("streamSettings", "sockopt", "tproxy") == "tproxy"
end
puts Digest::SHA256.hexdigest(JSON.generate(config))
RUBY
GUEST
}

record a-config root_guest a "stat -c '%u:%g:%U:%G:%a' /etc/xray/config.json"
record b-config root_guest b "stat -c '%u:%g:%U:%G:%a' /etc/xray/config.json"
for guest in a b; do
    cmp "$out/$guest-vendor-attributes.stdout" "$out/$guest-config.stdout"
    record "$guest-service" verify_service "$guest"
    record "$guest-baseline" root_guest "$guest" "sqlite3 -json /var/lib/dotm/state/state.db 'SELECT * FROM package_config_baselines'"
    report=$out/client-apply.stdout
    [[ $guest == a ]] || report=$out/lab-apply.stdout
    payload=
    if [[ $xray_package == xray-bin ]]; then
        payload=$(fixture_original_payload "$report" /etc/xray/config.json)
    fi
    record "$guest-backup" root_guest "$guest" "bash -s -- '$xray_package' '$payload'" <<'GUEST'
set -euo pipefail
shopt -s nullglob
backups=(/etc/xray/config.json.bak*)
if [[ $1 == xray-bin ]]; then
    [[ -f $2 && ${#backups[@]} == 0 ]]
    head -n 1 "$2" | grep -Fxq 'age-encryption.org/v1'
    dotm secret decrypt "$2" | sha256sum | cut -d' ' -f1
else
    [[ ${#backups[@]} == 0 ]]
fi
GUEST
    if [[ $xray_package == xray-bin ]]; then
        awk '/  \/etc\/xray\/config.json$/ {print $1}' "$out/$guest-before-plan.stdout" |
            cmp - "$out/$guest-backup.stdout"
    fi
done

python3 - "$out" "$xray_package" <<'PY'
import json
import sys
from pathlib import Path

out, package = Path(sys.argv[1]), sys.argv[2]
for guest in ("a", "b"):
    baseline, = json.loads((out / f"{guest}-baseline.stdout").read_text())
    attributes = (out / f"{guest}-config.stdout").read_text().strip().split(":")
    assert baseline["package"] == package and baseline["service"] == "xray.service", baseline
    assert baseline["source"] == ("file" if package == "xray-bin" else "service"), baseline
    assert [str(baseline["uid"]), str(baseline["gid"]), baseline["owner_name"],
            baseline["group_name"], oct(baseline["mode"])[2:]] == attributes, baseline
PY

record a-server-credentials-digests on_a "sed -n '1p;3p' credentials | ruby --disable-gems -rdigest -ne 'puts Digest::SHA256.hexdigest(\$_.chomp)'"
record b-server-config root_guest b "bash -s -- '$cover_name' '$cover_port'" <<'GUEST'
set -euo pipefail
python3 - "$@" <<'PY'
import hashlib
import json
import sys
from pathlib import Path

cover, port = sys.argv[1:]
config = json.loads(Path("/etc/xray/config.json").read_text())
inbound, = config["inbounds"]
client, = inbound["settings"]["clients"]
reality = inbound["streamSettings"]["realitySettings"]
assert (inbound["protocol"], inbound["listen"], inbound["port"]) == ("vless", "0.0.0.0", 443), "invalid VLESS inbound"
assert inbound["settings"]["decryption"] == "none" and client["flow"] == "xtls-rprx-vision", "invalid VLESS client"
assert (reality["serverNames"], reality["dest"], reality["shortIds"]) == ([cover], f"{cover}:{port}", [""]), "invalid Reality input"
assert config["outbounds"] == [{"protocol": "freedom", "settings": {}, "tag": "direct"}], "invalid direct outbound"
for credential in (client["id"], reality["privateKey"]):
    print(hashlib.sha256(credential.encode()).hexdigest())
PY
GUEST
cmp "$out/a-server-credentials-digests.stdout" "$out/b-server-config.stdout"
if [[ -n $baseline_archive ]]; then
    record a-client-before-migration verify_client_config legacy
else
    record a-client-config verify_client_config flat
fi

probe_unit="${tag//./-}-http.service"
probe_addr_added=1
record b-http-probe root_guest b "bash -s -- '$probe_unit' '$tag' '$probe_ip'" <<'GUEST'
set -euo pipefail
ip addr replace "$3/32" dev lo
systemd-run --quiet --collect --unit="$1" --property=RuntimeMaxSec=10min --expand-environment=no \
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
record b-probe-loopback remote b "curl -q --fail --silent --show-error --max-time 3 --noproxy '*' http://$probe_ip:18096/"
printf '%s' "$tag" | cmp - "$out/b-probe-loopback.stdout"

probe_proxy() {
    local label=$1
    record "$label-socks" on_a "curl -q --fail --silent --show-error --max-time 15 --noproxy '' --socks5-hostname 127.0.0.1:6464 http://$probe_ip:18096/"
    record "$label-http" on_a "curl -q --fail --silent --show-error --max-time 15 --noproxy '' --proxy http://127.0.0.1:6465 http://$probe_ip:18096/"
    for protocol in socks http; do
        printf '%s' "$tag" | cmp - "$out/$label-$protocol.stdout"
    done
}

# Keep the direct-access check local to this overlay. Xray dials the probe from B.
record a-probe-direct-block root_guest a "ip route add unreachable '$probe_ip/32'"
probe_direct_blocked=1
record a-probe-direct on_a "code=0; curl -q --silent --show-error --max-time 3 --noproxy '*' http://$probe_ip:18096/ || code=\$?; printf 'direct curl exit %s\n' "\$code" >&2"
if printf '%s' "$tag" | cmp -s - "$out/a-probe-direct.stdout"; then
    echo 'Direct access unexpectedly returned the probe token' >&2
    exit 1
fi
probe_proxy a-probe

assert_unchanged() {
    python3 - "$1" <<'PY'
import json
import sys
from pathlib import Path

host, = json.loads(Path(sys.argv[1]).read_text())["hosts"]
assert host["exit_code"] == 0 and host["changes"], host
assert all(change["change"] == "unchanged" for change in host["changes"]), host
assert all(not change.get("actual_backup_path") for change in host["changes"]), host
PY
}

if [[ -n $baseline_archive ]]; then
    record a-before-migration file_state a
    record b-before-migration file_state b
    record a-migration-journal-cursor root_guest a 'bash -s' <<'GUEST'
set -euo pipefail
journalctl -u xray.service -n 1 -o cat --no-pager --show-cursor | sed -n 's/^-- cursor: //p'
GUEST
    record a-declaration-before-upgrade on_a 'sha256sum hosts/client.rb'
    install_archive dotm-candidate dotm "$candidate_sha" '' "$candidate_archive"
    for guest in a b; do
        record "$guest-dotm-upgraded" remote "$guest" 'sha256sum /usr/bin/dotm && pacman -Q dotm'
    done
    cmp "$out/a-dotm-upgraded.stdout" "$out/b-dotm-upgraded.stdout"
    record a-migration-plan verified_dotm a-migration-plan plan --json
    record a-after-migration-plan file_state a
    cmp "$out/a-before-migration.stdout" "$out/a-after-migration-plan.stdout"
    record a-migration-apply verified_dotm a-migration-apply apply --json
    record a-service-after-migration verify_service a
    record a-after-migration file_state a
    record b-after-migration file_state b
    cmp "$out/b-before-migration.stdout" "$out/b-after-migration.stdout"
    record a-declaration-after-upgrade on_a 'sha256sum hosts/client.rb'
    cmp "$out/a-declaration-before-upgrade.stdout" "$out/a-declaration-after-upgrade.stdout"
    record a-client-after-migration verify_client_config flat
    cmp "$out/a-client-before-migration.stdout" "$out/a-client-after-migration.stdout"
    python3 - "$out" <<'PY'
import json
import sys
from pathlib import Path

out = Path(sys.argv[1])
path = "/etc/xray/config.json"
for phase in ("plan", "apply"):
    host, = json.loads((out / f"a-migration-{phase}.stdout").read_text())["hosts"]
    assert host["exit_code"] == 0, host
    changes = [item for item in host["changes"] if item["change"] != "unchanged"]
    config, = [item for item in changes if item["path"] == path]
    content, = config["diff"]
    assert content["attribute"] == "content" and content["before"] == content["after"] == "redacted", config
    assert not config.get("backup_path") and not config.get("actual_backup_path"), config
    assert all(item["path"] in (path, "xray.service") for item in changes), changes

before = (out / "a-before-migration.stdout").read_text().splitlines()
after = (out / "a-after-migration.stdout").read_text().splitlines()
assert len(before) == len(after) == 5, (before, after)
previous_unit = dict(line.split("=", 1) for line in before[:3])
current_unit = dict(line.split("=", 1) for line in after[:3])
assert previous_unit.pop("MainPID") != current_unit.pop("MainPID"), (before, after)
assert previous_unit == current_unit, (before, after)
assert before[3].split()[-1] == after[3].split()[-1] and before[4] != after[4], (before, after)
PY
    probe_proxy a-migrated-probe
    record a-migration-repeat verified_dotm a-migration-repeat apply --json
    assert_unchanged "$out/a-migration-repeat.stdout"
    record a-after-migration-repeat file_state a
    cmp "$out/a-after-migration.stdout" "$out/a-after-migration-repeat.stdout"
    cursor=$(cat "$out/a-migration-journal-cursor.stdout")
    [[ $cursor =~ ^[[:alnum:]=\;]+$ ]]
    record a-migration-service-starts root_guest a "bash -s -- '$cursor'" <<'GUEST'
set -euo pipefail
starts=$(journalctl -u xray.service --after-cursor "$1" -o cat --no-pager _PID=1 | grep -Fc 'Started Xray Service.')
printf '%s\n' "$starts"
[[ $starts == 1 ]]
GUEST
    record b-target-only root_guest b "bash -ec '$target_only'"
    exit 0
fi

record a-before-invalid file_state a
record a-invalid-declaration on_a "bash -s" <<'GUEST'
set -euo pipefail
cp hosts/client.rb client.rb.valid
cat >> hosts/client.rb <<'RUBY'
use_module "network/xray", extra_config: {routing: {rules: "dotm-invalid"}}
RUBY
GUEST
record_status 1 a-invalid-apply verified_dotm a-invalid-apply apply --json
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
record a-after-invalid file_state a
cmp "$out/a-before-invalid.stdout" "$out/a-after-invalid.stdout"
probe_proxy a-after-invalid-probe
record a-restore-declaration on_a 'mv client.rb.valid hosts/client.rb'
for attempt in restored repeat; do
    record "a-$attempt-apply" verified_dotm "a-$attempt-apply" apply --json
    assert_unchanged "$out/a-$attempt-apply.stdout"
    record "a-after-$attempt" file_state a
    cmp "$out/a-before-invalid.stdout" "$out/a-after-$attempt.stdout"
done

record a-tproxy-declaration on_a 'echo '\''use_module "network/xray", socks_port: nil, http_port: nil, tproxy_port: 5200, tproxy_network: :tcp_udp'\'' >> hosts/client.rb'
record a-tproxy-plan verified_dotm a-tproxy-plan plan --json
record a-tproxy-apply verified_dotm a-tproxy-apply apply --json
record a-tproxy-config verify_client_config tproxy
record a-tproxy-listeners root_guest a 'bash -s' <<'GUEST'
set -euo pipefail
for attempt in {1..30}; do
    if systemctl is-active --quiet xray.service &&
       pid=$(systemctl show -P MainPID xray.service) &&
       [[ $pid =~ ^[1-9][0-9]*$ ]] &&
       tcp=$(ss -Hlnpt 'sport = :5200' | grep -F "pid=$pid,") &&
       udp=$(ss -Hlnpu 'sport = :5200' | grep -F "pid=$pid,"); then
        [[ -z $(ss -Hltn 'sport = :6464 or sport = :6465') ]]
        printf '%s\n' "$tcp" "$udp"
        exit 0
    fi
    sleep 0.2
done
echo 'Xray TPROXY listeners did not become ready' >&2
exit 1
GUEST
record b-target-only root_guest b "bash -ec '$target_only'"
