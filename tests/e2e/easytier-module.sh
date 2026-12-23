#!/usr/bin/env bash
set -euo pipefail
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
trap 'on_a "rm -rf -- $workspace" || true' EXIT

target_only='! command -v ruby && ! command -v git && ! findmnt -rn -t 9p,virtiofs'
record 0 a-version remote a 'sha256sum /usr/bin/dotm && pacman -Q dotm && ruby --disable-gems -rerb -e "puts RUBY_VERSION"'
record 0 b-version remote b "$target_only && sha256sum /usr/bin/dotm && pacman -Q dotm"
diff <(head -n1 "$out/a-version.stdout") <(head -n1 "$out/b-version.stdout")

for guest in a b; do
    record 0 "$guest-clean" root_guest "$guest" \
        'bash -ec "! pacman -Q easytier-core && test ! -e /etc/easytier/config.toml && ! getent group easytier"'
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
record 0 b-plan-left-clean root_guest b \
    'bash -ec "! pacman -Q easytier-core && test ! -e /etc/easytier/config.toml && ! getent group easytier"'

record 0 a-vendor-install root_guest a 'pacman -S --needed --noconfirm easytier-core'
config=/etc/easytier/config.toml
record 0 a-vendor-config root_guest a "sha256sum '$config'"
record 0 a-vendor-attributes root_guest a "stat -c '%U:%G:%a' '$config'"
record 0 lab-apply on_a 'dotm apply --host lab --json'
record 0 client-apply on_a 'dotm apply --json'
for guest in a b; do
    record 0 "$guest-config-attributes" root_guest "$guest" "stat -c '%U:%G:%a' '$config'"
    cmp "$out/a-vendor-attributes.stdout" "$out/$guest-config-attributes.stdout"
done
record 0 a-package remote a 'pacman -Q easytier-core && easytier-core --version'
record 0 b-package remote b 'pacman -Q easytier-core && easytier-core --version'
cmp "$out/a-package.stdout" "$out/b-package.stdout"
record 0 b-install-probe-client root_guest b 'pacman -S --needed --noconfirm easytier-cli'

wait_address() {
    remote "$1" "for i in {1..25}; do ip -4 -o addr show | grep -Fq ' $2/24 ' && exit 0; sleep 1; done; ip -4 address; exit 1"
}
record 0 a-tun wait_address a 10.0.0.21
record 0 b-tun wait_address b 10.0.0.22
ping_mesh() { remote "$1" "ping -n -w 15 -c 2 '$2'"; }
record 0 a-to-b ping_mesh a 10.0.0.22
record 0 b-to-a ping_mesh b 10.0.0.21

for guest in a b; do
    record 0 "$guest-service" root_guest "$guest" "bash -s -- '$guest' '$lan_b'" <<'GUEST'
set -euo pipefail
config=/etc/easytier/config.toml
[[ ! -e /etc/systemd/system/easytier.service.d/50-dotm-config.conf ]]
[[ ! -e /run/credentials/easytier.service/easytier.toml ]]
grep -Fxq 'relay_network_whitelist = "dotm-lab"' "$config"
grep -Fxq 'rpc_portal = "127.0.0.1:0"' "$config"
grep -Fxq 'rpc_portal_whitelist = ["::1/128"]' "$config"
systemctl is-enabled easytier.service
systemctl is-active easytier.service
pid=$(systemctl show -P MainPID easytier.service)
[[ $(ps -p "$pid" -o user=) == easytier ]]
mapfile -t sockets < <(ss -Hltnp | awk -v pid="pid=$pid," 'index($0,pid) {sub(/%[^:]+:/, ":", $4); print $4}' | sort)
printf '%s\n' "${sockets[@]}"
printf '%s\n' "${sockets[@]}" | grep -Eq '^127\.0\.0\.1:[0-9]+$'
if [[ $1 == b ]]; then
    printf '%s\n' "${sockets[@]}" | grep -Fxq "$2:11040"
    [[ ${#sockets[@]} == 2 ]]
    ss -Hlunp 'sport = :11041' |
        awk -v pid="pid=$pid," 'index($0,pid) {sub(/%[^:]+:/, ":", $4); print $4}' |
        grep -Fx "$2:11041"
else
    [[ ${#sockets[@]} == 1 ]]
fi
GUEST
done

rpc=$(awk '/^127\.0\.0\.1:/{print; exit}' "$out/b-service.stdout")
record 1 b-rpc-denied remote b "timeout 15s easytier-cli --rpc-portal '$rpc' node"
record 0 b-encrypted-backup root_guest b 'grep -aFxq "age-encryption.org/v1" /etc/easytier/config.toml.bak'

snapshot='stat -c "%i %Y" /etc/easytier/config.toml && systemctl show -p MainPID easytier.service'
record 0 b-before-idempotent root_guest b "$snapshot"
record 0 idempotent-lab on_a 'dotm apply --host lab --json'
record 0 idempotent-client on_a 'dotm apply --json'
record 0 b-after-idempotent root_guest b "$snapshot"
cmp "$out/b-before-idempotent.stdout" "$out/b-after-idempotent.stdout"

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

write_lab true
record 0 updated-lab on_a 'dotm apply --host lab --json'
record 0 updated-flag root_guest b 'grep -Fx "latency_first = true" /etc/easytier/config.toml'
record 0 b-after-update root_guest b "$snapshot"
[[ $(tail -n1 "$out/b-after-update.stdout") != "$(tail -n1 "$out/b-after-idempotent.stdout")" ]]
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

python3 - "$out" <<'PYTHON'
import json
import sys
from pathlib import Path

out = Path(sys.argv[1])

def host(label):
    [result] = json.loads((out / f"{label}.stdout").read_text())["hosts"]
    return result

config = "/etc/easytier/config.toml"
change = next(change for change in host("lab-plan")["changes"] if change["path"] == config)
content = next(diff for diff in change["diff"] if diff["attribute"] == "content")
assert content["after"] == "redacted", content
assert host("lab-plan")["packages"]["official"] == ["easytier-core"], host("lab-plan")
assert change["package_config_attributes_deferred"] is True, change
for label in ("running-bad-apply", "empty-key-apply"):
    assert any(error.get("path") == config and "validation failed" in error["message"] and
               "redacted" in error["message"] for error in host(label)["errors"]), label
for label in ("idempotent-lab", "idempotent-client"):
    assert all(change["change"] == "unchanged" for change in host(label)["changes"]), label
    assert not host(label)["actions"], label
assert any(action["name"] == "try-restart easytier.service" and action["status"] == "succeeded"
           for action in host("updated-lab")["actions"])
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
python3 - "$out/withdrawal-plan.stdout" "$out/withdrawal.bundle" > "$out/withdrawal.frame" <<'PYTHON'
import hashlib
import json
import sys
from pathlib import Path

[host] = json.loads(Path(sys.argv[1]).read_text())["hosts"]
bundle = Path(sys.argv[2]).read_bytes()
digest = hashlib.sha256(bundle).hexdigest()
assert digest == host["bundle_sha256"]
candidates = host["delete_candidates"]
paths = {"/etc/easytier/config.toml"}
assert {candidate["path"] for candidate in candidates} == paths, candidates
header = dict(frame_version=1, expect_sha256=digest, bundle_size=len(bundle), delete_decisions=[
    dict(path=candidate["path"], action="delete", fingerprint=candidate["fingerprint"])
    for candidate in candidates
])
sys.stdout.buffer.write(json.dumps(header).encode() + b"\n" + bundle)
PYTHON
record 0 withdrawal-apply root_guest b 'dotm __target --mode apply --json' < "$out/withdrawal.frame"
record 0 b-restore root_guest b "bash -s -- '$vendor_owner' '$vendor_group' '$vendor_mode'" <<'GUEST'
set -euo pipefail
path=/etc/easytier/config.toml
[[ ! -e $path && ! -e /etc/systemd/system/easytier.service.d/50-dotm-config.conf ]]
[[ $(systemctl show -P UnitFileState easytier.service) == disabled ]]
[[ $(systemctl show -P ActiveState easytier.service) == inactive ]]
umask 077
dotm secret decrypt "$path.bak" -o "$path"
chown "$1:$2" "$path"
chmod "$3" "$path"
[[ $(stat -c '%U:%G:%a' "$path") == "$1:$2:$3" ]]
sha256sum "$path"
GUEST
cmp "$out/a-vendor-config.stdout" "$out/b-restore.stdout"

for guest in a b; do
    record 0 "$guest-journal" root_guest "$guest" 'journalctl -b --no-pager -u easytier.service'
    record 0 "$guest-state-redacted" root_guest "$guest" \
        "bash -c 'grep -aqF \"$marker\" /var/lib/dotm/state/state.db; [[ \$? == 1 ]]'"
done
if grep -aFq "$marker" "$out"/*.stdout "$out"/*.stderr; then
    echo 'Credential found in command or journal evidence' >&2
    exit 1
fi
record 0 b-target-only remote b "$target_only"
printf 'EasyTier module acceptance passed. Evidence directory %s\n' "$out"
