#!/usr/bin/env bash
set -euo pipefail
source "$(dirname "$0")/original-fixture.sh"
umask 077

[[ $# == 1 && -f $1/current/ssh_config ]] || {
    echo 'Usage: easytier-module.sh /data/dotm/runs/<fresh-dual-run>' >&2
    exit 2
}

ssh_config=$1/current/ssh_config
out=$(mktemp -d "$1/easytier-module.XXXXXXXX")
printf 'Evidence directory %s\n' "$out"
remote() { timeout 5m ssh -T -F "$ssh_config" "$@"; }
source "$(dirname "$0")/age-fixture.sh"
root_guest() {
    local guest=$1
    shift
    remote "admin-$guest" "sudo -n $*"
}
workspace=$(remote a 'mktemp -d /var/tmp/dotm-easytier.XXXXXXXX')
on_a() { remote a "cd '$workspace' && $1"; }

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
proxy_fixture_created=0
cleanup() {
    if (( proxy_fixture_created )); then
        root_guest b 'ip netns del dotm-et-proxy' || true
    fi
    on_a "rm -rf -- $workspace" || true
}
trap cleanup EXIT

target_only='! command -v git && ! findmnt -rn -t 9p,virtiofs'
record 0 a-version remote a 'sha256sum /usr/bin/dotm && pacman -Q dotm && ruby --disable-gems -rerb -e "puts RUBY_VERSION"'
record 0 b-version remote b "$target_only && sha256sum /usr/bin/dotm && pacman -Q dotm"
diff <(head -n1 "$out/a-version.stdout") <(head -n1 "$out/b-version.stdout")

clean_easytier='bash -ec "! pacman -Q easytier-core && ! pacman -Q easytier-cli && test ! -e /etc/easytier/config.toml && ! getent group easytier"'
for guest in a b; do
    record 0 "$guest-clean" root_guest "$guest" "$clean_easytier"
    record 0 "$guest-snapshot" root_guest "$guest" 'pacman -Sy --noconfirm'
done

lan_b=$(remote a 'ssh -G lab 2>/dev/null' | awk '$1 == "hostname" {print $2}')
[[ $lan_b =~ ^[0-9]+\.[0-9]+\.[0-9]+\.[0-9]+$ ]]
record 0 a-host root_guest a 'dotm config set host client'
record 0 b-host root_guest b 'dotm config set host lab'
record 0 age-fixture seed_age_fixture "$workspace" a b

on_a 'cat > hosts/client.rb' <<RUBY
use_module "network/easytier", network_name: "dotm-lab",
  network_key_secret: "@/secrets/easytier.lab.age", ipv4: "10.0.0.21/24",
  peers: "tcp://$lan_b:11040"
RUBY
on_a 'cat > lab-good.rb' <<RUBY
use_module "network/easytier", network_name: "dotm-lab",
  network_key_secret: "@/secrets/easytier.lab.age", ipv4: "10.0.0.22/24",
  listeners: ["tcp://$lan_b:11040", "udp://$lan_b:11041"], extra_config: "latency_first = FLAGS_VALUE"
RUBY
write_lab() { on_a "sed s/FLAGS_VALUE/$1/ lab-good.rb > hosts/lab.rb"; }

write_lab false
marker=private-easytier-acceptance-key
key="$marker "'" ${ET_UNUSED} \backslash'
printf '%s\r\n' "$key" | record 0 shared-secret on_a 'dotm secret encrypt secrets/easytier.lab.age'

record 0 lab-build on_a 'dotm build --host lab'
record 0 lab-plan on_a 'dotm plan --host lab --json'
record 0 b-plan-left-clean root_guest b "$clean_easytier"

config=/etc/easytier/config.toml
dropin=/etc/systemd/system/easytier.service.d/50-dotm-config.conf
record 0 a-vendor-sample root_guest a "bash -s -- '$config'" <<'GUEST'
set -euo pipefail
sample=$(mktemp -d)
trap 'rm -rf -- "$sample"' EXIT
chmod 755 "$sample"
mkdir "$sample/packages"
pacman -Sw --noconfirm --cachedir "$sample/packages" easytier-core >&2
package=("$sample"/packages/easytier-core-*.pkg.tar.zst)
[[ ${#package[@]} == 1 ]]
bsdtar -xpf "${package[0]}" -C "$sample" "${1#/}"
checksum=$(sha256sum "$sample$1")
printf '%s  %s\n' "${checksum%% *}" "$1"
stat -c '%U:%G:%a' "$sample$1"
GUEST
sed -n '1p' "$out/a-vendor-sample.stdout" > "$out/a-vendor-config.stdout"
sed -n '2p' "$out/a-vendor-sample.stdout" > "$out/a-vendor-attributes.stdout"
record 0 a-sample-left-clean root_guest a "$clean_easytier"
record 0 lab-apply on_a 'dotm apply --host lab --json'
record 0 client-apply on_a 'dotm apply --json'
for guest in a b; do
    record 0 "$guest-config-attributes" root_guest "$guest" "stat -c '%U:%G:%a' '$config'"
    cmp "$out/a-vendor-attributes.stdout" "$out/$guest-config-attributes.stdout"
    record 0 "$guest-package" remote "$guest" 'pacman -Q easytier-core && easytier-core --version'
    record 0 "$guest-cli-package" remote "$guest" 'pacman -Q easytier-cli && easytier-cli --version'
    report=$out/client-apply.stdout
    [[ $guest == a ]] || report=$out/lab-apply.stdout
    payload=$(fixture_original_payload "$report" "$config")
    record 0 "$guest-encrypted-backup" root_guest "$guest" "grep -aFxq 'age-encryption.org/v1' '$payload'"
done
cmp "$out/a-package.stdout" "$out/b-package.stdout"
cmp "$out/a-cli-package.stdout" "$out/b-cli-package.stdout"

wait_address() {
    remote "$1" "for i in {1..25}; do ip -4 -o addr show | grep -Fq ' $2/24 ' && exit 0; sleep 1; done; ip -4 address; exit 1"
}
record 0 a-tun wait_address a 10.0.0.21
record 0 b-tun wait_address b 10.0.0.22
ping_mesh() { remote "$1" "ping -n -w 15 -c 2 '$2'"; }
record 0 a-to-b ping_mesh a 10.0.0.22
record 0 b-to-a ping_mesh b 10.0.0.21

check_service() {
    local guest=$1 label=$2
    record 0 "$label" root_guest "$guest" "bash -s -- '$guest' '$lan_b' '$config' '$dropin'" <<'GUEST'
set -euo pipefail
config=$3
dropin=$4
[[ $(stat -c '%U:%G:%a' "$dropin") == root:root:644 ]]
cmp -- "$dropin" <(printf '%s\n' '[Service]' \
    'Environment=ET_RPC_PORTAL=127.0.0.1:0' 'Environment=ET_RPC_PORTAL_WHITELIST=::1/128')
dropin_paths=$(systemctl show -P DropInPaths easytier.service)
[[ " $dropin_paths " == *" $dropin "* ]]
exec_start=$(systemctl show -P ExecStart easytier.service)
[[ $exec_start == *"argv[]=/usr/bin/easytier-core -c $config ;"* ]]
[[ ! -e /run/credentials/easytier.service/easytier.toml ]]
grep -Fxq 'relay_network_whitelist = "dotm-lab"' "$config"
if grep -Eq '^[[:space:]]*rpc_portal(_whitelist)?[[:space:]]*=' "$config"; then
    echo 'Found an RPC setting in the EasyTier TOML file' >&2
    exit 1
else
    [[ $? == 1 ]]
fi
systemctl is-enabled easytier.service
systemctl is-active easytier.service
pid=$(systemctl show -P MainPID easytier.service)
invocation=$(systemctl show -P InvocationID easytier.service)
[[ $pid =~ ^[1-9][0-9]*$ ]]
[[ $invocation =~ ^[0-9a-f]{32}$ && $invocation != 00000000000000000000000000000000 ]]
printf 'MainPID=%s\nInvocationID=%s\n' "$pid" "$invocation"
[[ $(ps -p "$pid" -o user=) == easytier ]]
rpc_environment=$(grep -zE '^ET_RPC_PORTAL(_WHITELIST)?=' "/proc/$pid/environ" | tr '\0' '\n' | LC_ALL=C sort)
expected_environment=$(printf '%s\n' 'ET_RPC_PORTAL=127.0.0.1:0' 'ET_RPC_PORTAL_WHITELIST=::1/128')
if [[ $rpc_environment != "$expected_environment" ]]; then
    echo 'EasyTier process did not receive the expected RPC environment' >&2
    exit 1
fi
printf '%s\n' "$rpc_environment"
sockets=$(ss -Hltnp | awk -v pid="pid=$pid," 'index($0,pid) {sub(/%[^:]+:/, ":", $4); print $4}' | sort)
printf '%s\n' "$sockets"
grep -Eq '^127\.0\.0\.1:158(8[89]|9[0-9])$' <<< "$sockets"
if grep -Eq '^(0\.0\.0\.0|\*|\[::\]):158(8[89]|9[0-9])$' <<< "$sockets"; then
    echo 'Found a wildcard EasyTier RPC listener' >&2
    exit 1
else
    [[ $? == 1 ]]
fi
mapfile -t tcp_listeners <<< "$sockets"
if [[ $1 == b ]]; then
    grep -Fxq "$2:11040" <<< "$sockets"
    [[ ${#tcp_listeners[@]} == 2 ]]
    udp_listener=$(ss -Hlunp 'sport = :11041' |
        awk -v pid="pid=$pid," 'index($0,pid) {sub(/%[^:]+:/, ":", $4); print $4}')
    printf '%s\n' "$udp_listener"
    [[ $udp_listener == "$2:11041" ]]
else
    [[ ${#tcp_listeners[@]} == 1 ]]
fi
GUEST
}

check_rpc_denied() {
    local guest=$1 label=$2 rpc=$3
    [[ -n $rpc ]]
    record 1 "$label" remote "$guest" "timeout 15s easytier-cli --rpc-portal '$rpc' node"
}

rpc_address() {
    awk '/^127\.0\.0\.1:158(8[89]|9[0-9])$/{print; exit}' "$out/$1.stdout"
}

for guest in a b; do
    check_service "$guest" "$guest-service"
    check_rpc_denied "$guest" "$guest-rpc-denied" "$(rpc_address "$guest-service")"
done

rpc_b=$(rpc_address b-service)
record 1 a-to-b-rpc-unreachable remote a "timeout 5s easytier-cli --rpc-portal '$lan_b:${rpc_b##*:}' node"

snapshot='stat -c "%i %Y" /etc/easytier/config.toml && systemctl show -p MainPID easytier.service'
for guest in a b; do
    record 0 "$guest-before-idempotent" root_guest "$guest" "$snapshot"
done
record 0 idempotent-lab on_a 'dotm apply --host lab --json'
record 0 idempotent-client on_a 'dotm apply --json'
for guest in a b; do
    record 0 "$guest-after-idempotent" root_guest "$guest" "$snapshot"
    cmp "$out/$guest-before-idempotent.stdout" "$out/$guest-after-idempotent.stdout"
done

# Attribute changes must preserve the active inode and avoid a restart.
on_a 'cp hosts/lab.rb lab.without-overrides.rb'
on_a 'printf "%s\n" "file \"/etc/easytier/config.toml\", owner: \"easytier\", group: \"root\", mode: 0o600" >> hosts/lab.rb'
record 0 b-overrides on_a 'dotm apply --host lab --json'
record 0 b-overridden-attributes root_guest b "stat -c '%U:%G:%a' '$config'"
grep -Fx easytier:root:600 "$out/b-overridden-attributes.stdout"
on_a 'cp lab.without-overrides.rb hosts/lab.rb; printf "%s\n" "file \"/etc/easytier/config.toml\", group: \"root\"" >> hosts/lab.rb'
record 0 b-withdraw-owner-mode on_a 'dotm apply --host lab --json'
IFS=: read -r vendor_owner vendor_group vendor_mode < "$out/a-vendor-attributes.stdout"
record 0 b-group-override-only root_guest b "stat -c '%U:%G:%a' '$config'"
grep -Fx "$vendor_owner:root:$vendor_mode" "$out/b-group-override-only.stdout"
on_a 'cp lab.without-overrides.rb hosts/lab.rb'
record 0 b-withdraw-group on_a 'dotm apply --host lab --json'
record 0 b-withdrawn-attributes root_guest b "stat -c '%U:%G:%a' '$config'"
cmp "$out/a-vendor-attributes.stdout" "$out/b-withdrawn-attributes.stdout"
record 0 b-after-attribute-changes root_guest b "$snapshot"
cmp "$out/b-before-idempotent.stdout" "$out/b-after-attribute-changes.stdout"

record 0 b-dropin-drift root_guest b "tee '$dropin'" <<'GUEST'
[Service]
Environment=ET_RPC_PORTAL=0.0.0.0:15888
GUEST
record 0 dropin-drift-plan on_a 'dotm plan --host lab --json'
record 0 dropin-drift-heal on_a 'dotm apply --host lab --json'
record 0 b-after-dropin-heal root_guest b "$snapshot"
[[ $(tail -n1 "$out/b-after-dropin-heal.stdout") != "$(tail -n1 "$out/b-after-attribute-changes.stdout")" ]]
record 0 a-to-b-after-dropin-heal ping_mesh a 10.0.0.22
check_service b b-service-after-dropin-heal
[[ $(sed -n 's/^InvocationID=//p' "$out/b-service-after-dropin-heal.stdout") != \
    "$(sed -n 's/^InvocationID=//p' "$out/b-service.stdout")" ]]
check_rpc_denied b b-rpc-denied-after-dropin-heal "$(rpc_address b-service-after-dropin-heal)"

write_lab true
record 0 updated-lab on_a 'dotm apply --host lab --json'
record 0 updated-flag root_guest b 'grep -Fx "latency_first = true" /etc/easytier/config.toml'
record 0 b-after-update root_guest b "$snapshot"
[[ $(tail -n1 "$out/b-after-update.stdout") != "$(tail -n1 "$out/b-after-dropin-heal.stdout")" ]]
record 0 a-to-b-after-restart ping_mesh a 10.0.0.22

write_lab 1
record 1 running-bad-apply on_a 'dotm apply --host lab --json'
record 0 b-failed-update-preserved root_guest b "$snapshot && test ! -e /etc/easytier/config.toml.bak.1"
cmp "$out/b-after-update.stdout" "$out/b-failed-update-preserved.stdout"
record 0 a-to-b-after-rejection ping_mesh a 10.0.0.22

write_lab true
printf '\r\n' | record 0 lab-empty-secret on_a 'dotm secret encrypt secrets/easytier.lab.age'
record 1 empty-key-apply on_a 'dotm apply --host lab --json'
record 0 b-empty-key-preserved root_guest b "$snapshot"
cmp "$out/b-after-update.stdout" "$out/b-empty-key-preserved.stdout"
printf '%s\r\n' "$key" | record 0 lab-reset-secret on_a 'dotm secret encrypt secrets/easytier.lab.age'

# Only B can reach the namespace behind this isolated link.
proxy_network=198.18.40.0/24
proxy_host=198.18.40.2
record 0 proxy-netns root_guest b 'ip netns add dotm-et-proxy'
proxy_fixture_created=1
record 0 proxy-link root_guest b "bash -s -- '$proxy_host'" <<'GUEST'
set -euo pipefail
ip link add dotm-et-lan type veth peer name dotm-et-host netns dotm-et-proxy
ip addr add 198.18.40.1/24 dev dotm-et-lan
ip link set dotm-et-lan up
ip -n dotm-et-proxy addr add "$1/24" dev dotm-et-host
ip -n dotm-et-proxy link set dotm-et-host up
ping -n -w 3 -c 1 "$1"
GUEST
record 0 a-no-proxy-route remote a "test -z \"\$(ip -4 route show exact '$proxy_network')\""
on_a "sed -i 's|extra_config:|proxy_networks: \"$proxy_network\", extra_config:|' hosts/lab.rb"
record 0 proxy-build on_a 'dotm build --host lab --json'
record 0 proxy-apply on_a 'dotm apply --host lab --json'
record 0 b-proxy-config root_guest b "grep -Fxq '[[proxy_network]]' '$config' && grep -Fxq 'cidr = \"$proxy_network\"' '$config'"
record 0 a-proxy-route-and-ping remote a "bash -s -- '$proxy_network' '$proxy_host'" <<'GUEST'
set -euo pipefail
for attempt in {1..45}; do
    route=$(ip -4 route show exact "$1")
    if [[ -n $route ]] && ping -n -c 1 -W 1 "$2"; then
        printf '%s\n' "$route"
        exit 0
    fi
    sleep 1
done
exit 1
GUEST
record 0 b-before-proxy-idempotent root_guest b "$snapshot"
record 0 proxy-idempotent on_a 'dotm apply --host lab --json'
record 0 b-after-proxy-idempotent root_guest b "$snapshot"
cmp "$out/b-before-proxy-idempotent.stdout" "$out/b-after-proxy-idempotent.stdout"
on_a "sed -i 's|proxy_networks: \"$proxy_network\"|proxy_networks: nil|' hosts/lab.rb"
record 0 proxy-withdraw on_a 'dotm apply --host lab --json'
record 0 b-no-proxy-config root_guest b "test \"\$(grep -Fxc '[[proxy_network]]' '$config')\" = 0"
record 0 a-proxy-route-withdrawn remote a "bash -s -- '$proxy_network'" <<'GUEST'
set -euo pipefail
for attempt in {1..45}; do
    route=$(ip -4 route show exact "$1")
    [[ -n $route ]] || exit 0
    sleep 1
done
printf '%s\n' "$route"
exit 1
GUEST
record 0 a-to-b-after-proxy-withdraw ping_mesh a 10.0.0.22
record 0 proxy-netns-cleanup root_guest b 'ip netns del dotm-et-proxy'
proxy_fixture_created=0

on_a "sed -i 's/ipv4: \"10.0.0.21\/24\",/dhcp: true,/' hosts/client.rb"
record 0 client-dhcp-apply on_a 'dotm apply --json'
record 0 a-dhcp-address remote a 'bash -s' <<'GUEST'
set -euo pipefail
for i in {1..45}; do
    address=$(ip -4 -o addr show | awk '$4 ~ /^10\.0\.0\.[0-9]+\/24$/ && $4 !~ /^10\.0\.0\.(21|22)\// { split($4, a, "/"); print a[1]; exit }')
    if [[ -n $address ]] && ping -n -I "$address" -c 1 -W 1 10.0.0.22 >/dev/null; then
        printf '%s\n' "$address"
        exit 0
    fi
    sleep 1
done
exit 1
GUEST
record 0 b-to-dhcp-client ping_mesh b "$(cat "$out/a-dhcp-address.stdout")"

python3 - "$out" "$config" "$dropin" <<'PYTHON'
import json
import sys
from pathlib import Path

out = Path(sys.argv[1])

def host(label):
    [result] = json.loads((out / f"{label}.stdout").read_text())["hosts"]
    return result

config, dropin = sys.argv[2:]
change = next(change for change in host("lab-plan")["changes"] if change["path"] == config)
content = next(diff for diff in change["diff"] if diff["attribute"] == "content")
assert content["after"] == "redacted", content
assert host("lab-plan")["packages"]["official"] == ["easytier-cli", "easytier-core"], host("lab-plan")
assert change["package_config_attributes_deferred"] is True, change
for label in ("running-bad-apply", "empty-key-apply"):
    assert any(error.get("path") == config and "validation failed" in error["message"] and
               "redacted" in error["message"] for error in host(label)["errors"]), label
for label in ("idempotent-lab", "idempotent-client", "proxy-idempotent"):
    assert all(change["change"] == "unchanged" for change in host(label)["changes"]), label
    assert not host(label)["actions"], label
assert any(action["name"] == "try-restart easytier.service" and action["status"] == "succeeded"
           for action in host("updated-lab")["actions"])
for label in ("dropin-drift-plan", "dropin-drift-heal"):
    report = host(label)
    assert {change["path"] for change in report["changes"] if change["change"] != "unchanged"} == {dropin}, report
actions = host("dropin-drift-heal")["actions"]
for name in ("daemon-reload", "try-restart easytier.service"):
    assert any(action["name"] == name and action["status"] == "succeeded" for action in actions), actions
PYTHON

on_a "sed -i 's|tcp://$lan_b:11040|tcp://0.0.0.0:11040|' hosts/lab.rb"
record 0 wildcard-apply on_a 'dotm apply --host lab --json'
record 0 b-wildcard-listeners root_guest b 'bash -s' <<'GUEST'
set -euo pipefail
pid=$(systemctl show -P MainPID easytier.service)
for attempt in {1..20}; do
    ipv4=$(ss -4 -Hltnp 'sport = :11040')
    ipv6=$(ss -6 -Hltnp 'sport = :11040')
    if [[ $ipv4 == *"pid=$pid,"* && $ipv6 == *"pid=$pid,"* ]]; then
        printf '%s\n' "$ipv4" "$ipv6"
        exit 0
    fi
    sleep 0.5
done
exit 1
GUEST

on_a 'cat > hosts/lab.rb' <<'RUBY'
systemd.disable "easytier.service", scope: :system
RUBY
record 0 withdrawal-stop on_a 'dotm apply --host lab --json'
record 0 withdrawal-plan on_a 'dotm plan --host lab --json'
record 0 withdrawal-build on_a 'dotm build --json --host lab'
archive=$(python3 -c 'import json, sys; print(json.load(sys.stdin)["hosts"][0]["path"])' < "$out/withdrawal-build.stdout")
on_a "cat -- $(printf '%q' "$archive")" > "$out/withdrawal.bundle"
python3 - "$out/withdrawal-plan.stdout" "$out/withdrawal.bundle" "$config" "$dropin" > "$out/withdrawal.frame" <<'PYTHON'
import hashlib
import json
import sys
from pathlib import Path

[host] = json.loads(Path(sys.argv[1]).read_text())["hosts"]
bundle = Path(sys.argv[2]).read_bytes()
digest = hashlib.sha256(bundle).hexdigest()
assert digest == host["bundle_sha256"]
candidates = host["delete_candidates"]
paths = set(sys.argv[3:])
assert {candidate["path"] for candidate in candidates} == paths, candidates
header = dict(frame_version=1, expect_sha256=digest, bundle_size=len(bundle), delete_decisions=[
    dict(path=candidate["path"], action="delete", fingerprint=candidate["fingerprint"])
    for candidate in candidates
])
sys.stdout.buffer.write(json.dumps(header).encode() + b"\n" + bundle)
PYTHON
record 0 withdrawal-apply root_guest b 'dotm __target --mode apply --json' < "$out/withdrawal.frame"
payload=$(fixture_original_payload "$out/lab-apply.stdout" "$config")
record 0 b-restore root_guest b "bash -s -- '$vendor_owner' '$vendor_group' '$vendor_mode' '$config' '$dropin' '$payload'" <<'GUEST'
set -euo pipefail
path=$4
[[ ! -e $path && ! -e $5 ]]
dropin_paths=$(systemctl show -P DropInPaths easytier.service)
[[ " $dropin_paths " != *" $5 "* ]]
[[ $(systemctl show -P UnitFileState easytier.service) == disabled ]]
[[ $(systemctl show -P ActiveState easytier.service) == inactive ]]
umask 077
dotm secret decrypt "$6" -o "$path"
chown "$1:$2" "$path"
chmod "$3" "$path"
[[ $(stat -c '%U:%G:%a' "$path") == "$1:$2:$3" ]]
sha256sum "$path"
GUEST
cmp "$out/a-vendor-config.stdout" "$out/b-restore.stdout"

for guest in a b; do
    record 0 "$guest-state-redacted" root_guest "$guest" \
        "bash -c 'grep -aqF \"$marker\" /var/lib/dotm/state/state.db; [[ \$? == 1 ]]'"
done
record 0 b-target-only remote b "$target_only"
if grep -aFq "$marker" "$out"/*; then
    echo 'Credential found in command evidence' >&2
    exit 1
else
    [[ $? == 1 ]]
fi
for guest in a b; do
    record 0 "$guest-journal" root_guest "$guest" 'journalctl -b --no-pager -u easytier.service'
done
printf 'EasyTier module acceptance passed. Evidence directory %s\n' "$out"
