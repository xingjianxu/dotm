#!/usr/bin/env bash
set -euo pipefail
umask 077

[[ $# == 1 && -f $1/current/ssh_config ]] || {
    echo 'Usage: networkmanager-module.sh /data/dotm/runs/<fresh-dual-run>' >&2
    exit 2
}

config=$1/current/ssh_config
out=$(mktemp -d "$1/networkmanager-module.XXXXXXXX")
guest_fixture=$(dirname "$0")/networkmanager/guest.sh
fixture=/run/dotm-e2e-networkmanager
keyfiles=/etc/NetworkManager/system-connections
spare=$keyfiles/50-dotm-spare.nmconnection
wifi=$keyfiles/50-dotm-radio.nmconnection
service=NetworkManager.service
printf 'Evidence directory %s\n' "$out"

remote() { timeout 5m ssh -T -o BatchMode=yes -o ConnectTimeout=5 -F "$config" "$@"; }
source "$(dirname "$0")/age-fixture.sh"
root_b() { remote admin-b "sudo -n $1"; }
workspace=$(remote a 'mktemp -d /var/tmp/dotm-networkmanager.XXXXXXXX')
on_a() { remote a "cd '$workspace' && $1"; }
trap 'on_a "rm -rf -- $workspace" || true' EXIT

record() {
    local expected=$1 label=$2 actual=0
    shift 2
    "$@" > "$out/$label.stdout" 2> "$out/$label.stderr" || actual=$?
    printf '%s\t%s\t%s\n' "$label" "$expected" "$actual" | tee -a "$out/status"
    if (( actual != expected )); then
        printf 'Unexpected result in %s. See %s\n' "$label" "$out" >&2
        return 1
    fi
}

write_config() {
    local active=$1 port_metered=$2 spare_entry=$3 retry_entry=$4
    on_a 'cat > hosts/lab.rb' <<RUBY
use_module "network/networkmanager", extra_config: "autoconnect-retries=2", connections: {
  first: {type: :ethernet, interface: "dnma", autoconnect: false, extra_config: "metered=$port_metered"},
  second: {type: :ethernet, interface: "dnmb", autoconnect: false},
  uplink: {type: :bond, interface: "dnmbond", ports: [:first, :second], mode: :active_backup, autoconnect: false},
  tagged: {type: :vlan, interface: "dnmvlan", parent: :uplink, vlan_id: 17, autoconnect: false},
  lan: {
    type: :bridge, interface: "dnmbr", ports: :tagged, stp: false,
    autoconnect: false, activate: $active,
    ipv4: {method: :manual, addresses: ["10.201.17.2/24", "10.201.17.3/24"], dns: "10.201.17.1",
           never_default: true, route_metric: 180,
           routes: {to: "198.51.100.17/32", via: "10.201.17.1", metric: 175}},
    ipv6: {method: :manual, addresses: "fd00:201:17::2/64", dns: "fd00:201:17::1",
           never_default: true, routes: {to: "2001:db8:201::17/128", via: "fd00:201:17::1", metric: 176}}
  },
  dhcp: {type: :ethernet, interface: "dnmdhcp", ipv4: {method: :auto, never_default: true},
         ipv6: {method: :disabled}},
  radio: {
    type: :wifi, interface: "dnmwifi", ssid: "dotm-arch-wifi", psk_secret: "@/secrets/arch-wifi.age",
    autoconnect: false, activate: $active,
    ipv4: {method: :manual, addresses: "10.201.60.2/24", never_default: true},
    ipv6: {method: :disabled}
  },
  spare: $spare_entry,
  retry: $retry_entry
}
RUBY
}

apply() { record "$1" "$2" on_a 'dotm apply --host lab --json'; }
plan() { record "$1" "$2" on_a 'dotm plan --host lab --json'; }

delete_profiles() {
    local label=$1
    shift
    local archive
    plan 0 "$label-plan"
    record 0 "$label-build" on_a 'dotm build --json --host lab'
    archive=$(python3 -c 'import json, sys; print(json.load(sys.stdin)["hosts"][0]["path"])' < "$out/$label-build.stdout")
    on_a "cat -- $(printf '%q' "$archive")" > "$out/$label.bundle"
    python3 - "$out/$label-plan.stdout" "$out/$label.bundle" "$@" > "$out/$label.frame" <<'PY'
import hashlib
import json
import sys
from pathlib import Path

host, = json.loads(Path(sys.argv[1]).read_text())["hosts"]
bundle = Path(sys.argv[2]).read_bytes()
digest = hashlib.sha256(bundle).hexdigest()
assert host["bundle_sha256"] == digest
candidates = host["delete_candidates"]
assert {Path(item["path"]).name for item in candidates} == {
    f"50-dotm-{name}.nmconnection" for name in sys.argv[3:]
}, candidates
header = dict(frame_version=1, expect_sha256=digest, bundle_size=len(bundle), delete_decisions=[
    dict(path=item["path"], fingerprint=item["fingerprint"], action="delete")
    for item in candidates
])
sys.stdout.buffer.write(json.dumps(header).encode() + b"\n" + bundle)
PY
    record 0 "$label-apply" root_b 'dotm __target --mode apply --json' < "$out/$label.frame"
}

check_active() {
    root_b "nmcli --get-values NAME connection show --active" | grep -Fx "$1"
}

activation_action() {
    python3 - "$out/$1.stdout" "$2" "$3" "$keyfiles" <<'PY'
import json
import sys
from pathlib import Path

host, = json.loads(Path(sys.argv[1]).read_text())["hosts"]
name, changed, path = sys.argv[2:]
action, = [
    item for item in host["actions"]
    if item["name"].startswith("networkmanager-10-activate-") and item["name"].endswith(f"-{name}")
]
assert action["status"] == "succeeded", action
assert f"{path}/50-dotm-{changed}.nmconnection" in action["paths"], action
PY
}

target_only='! command -v git && ! findmnt -rn -t 9p,virtiofs'
record 0 a-version remote a \
    'sha256sum /usr/bin/dotm && pacman -Q dotm && ruby --disable-gems -rerb -e "puts RUBY_VERSION"'
record 0 b-version remote b "$target_only && sha256sum /usr/bin/dotm && pacman -Q dotm && uname -r"
cmp <(head -n 1 "$out/a-version.stdout") <(head -n 1 "$out/b-version.stdout")
grep -Eq '^3\.4\.[0-9]+$' "$out/a-version.stdout"

record 0 b-setup root_b 'bash -s -- setup' < "$guest_fixture"
record 0 age-fixture seed_age_fixture "$workspace" b
record 0 b-management-before root_b 'bash -s -- management' < "$guest_fixture"

on_a 'cat > hosts/lab.rb' <<RUBY
use_module "network/networkmanager", connections: {
  spare: {type: :ethernet, interface: "dnmspare", autoconnect: false}
}
file "$spare", content: force("[connection] BROKEN\n")
RUBY
plan 4 conflict-plan
apply 4 conflict-apply
grep -Fq 'systemd-networkd.service (active)' "$out/conflict-plan.stdout" "$out/conflict-plan.stderr"
record 0 b-conflict-preserved root_b "bash -ec 'systemctl is-active systemd-networkd.service &&
    cmp $spare $fixture/spare && ! pacman -Q networkmanager'"

wifi_marker=private-dotm-networkmanager-fixture
wifi_passphrase=" $wifi_marker"' \key '
# The guest receives the derived fixture key via stdin, outside the logged command.
record 0 b-guest-helper root_b "install -m 0700 /dev/stdin '$fixture/guest.sh'" < "$guest_fixture"
printf '%s' "$wifi_passphrase" | python3 -c '
import hashlib
import sys
print(hashlib.pbkdf2_hmac("sha1", sys.stdin.buffer.read(), b"dotm-arch-wifi", 4096, dklen=32).hex())
' | record 0 b-network root_b "bash '$fixture/guest.sh' prepare-network"
record 0 b-management-stopped-networkd root_b "bash '$fixture/guest.sh' management"
cmp "$out/b-management-before.stdout" "$out/b-management-stopped-networkd.stdout"

apply 1 invalid-keyfile-apply
grep -Fq 'validation failed' "$out/invalid-keyfile-apply.stdout" "$out/invalid-keyfile-apply.stderr"
record 0 b-before-valid root_b "bash -ec 'pacman -Q networkmanager && cmp $spare $fixture/spare &&
    test ! -e $keyfiles/.50-dotm-spare.nmconnection.bak.1 && ! systemctl is-active $service'"

spare_entry='{type: :ethernet, interface: "dnmspare", autoconnect: false}'
retry_entry='{type: :ethernet, interface: "dnmretry", autoconnect: false, activate: true,
  ipv4: {method: :manual, addresses: "10.201.70.2/24", never_default: true}, ipv6: {method: :disabled}}'
write_config false 1 "$spare_entry" nil
printf '%s\r\n' "$wifi_passphrase" | record 0 secret-set on_a 'dotm secret encrypt secrets/arch-wifi.age'
plan 0 initial-plan
apply 0 initial-apply
spare_backup=$(jq -er --arg path "$spare" '.hosts[0].changes[] | select(.path == $path) | .actual_backup_path' "$out/initial-apply.stdout")
wifi_backup=$(jq -er --arg path "$wifi" '.hosts[0].changes[] | select(.path == $path) | .actual_backup_path' "$out/initial-apply.stdout")
record 0 b-service root_b "bash -ec 'systemctl is-enabled $service && systemctl is-active $service &&
    pacman -Q networkmanager && nmcli --version'"
record 0 b-dhcp root_b "bash '$fixture/guest.sh' wait-dhcp"
record 0 b-default-reload-only root_b 'bash -se' <<'GUEST'
set -euo pipefail
nmcli -g NAME connection show | grep -Fx lan
nmcli -g NAME connection show | grep -Fx radio
active=$(nmcli -g NAME connection show --active)
if grep -Ex 'lan|radio' <<< "$active"; then exit 1; fi
GUEST
record 0 b-backups root_b "bash -se -- '$keyfiles' '$fixture' '$spare_backup' '$wifi_backup'" <<'GUEST'
set -euo pipefail
keyfiles=$1 fixture=$2 spare_backup=$3 wifi_backup=$4
cmp "$spare_backup" "$fixture/spare"
stat -c '%U:%G:%a' "$spare_backup" | grep -Fx root:root:600
grep -Fxq 'older backup kept intact' "$keyfiles/.50-dotm-spare.nmconnection.bak"
grep -aFxq 'age-encryption.org/v1' "$wifi_backup"
cmp <(dotm secret decrypt "$wifi_backup") "$fixture/wifi"
for name in spare radio; do
    test ! -e "$keyfiles/50-dotm-$name.nmconnection.bak"
    stat -c '%U:%G:%a' "$keyfiles/50-dotm-$name.nmconnection" | grep -Fx root:root:600
done
profiles=$(nmcli -g NAME connection show)
if grep -E 'dnm-previous-(spare|wifi)' <<< "$profiles"; then exit 1; fi
GUEST

write_config true 1 "$spare_entry" nil
apply 0 activate
activation_action activate lan lan
activation_action activate radio radio
record 0 b-active-lan check_active lan
record 0 b-active-radio check_active radio
record 0 b-routes root_b "bash '$fixture/guest.sh' check-lan"
record 0 b-wifi root_b 'ping -I dnmwifi -w 15 -c 2 10.201.60.1'
record 0 b-bond-failover root_b "bash '$fixture/guest.sh' failover"
record 0 b-metric root_b 'nmcli -g ipv4.route-metric connection show id lan'
grep -Fxq 180 "$out/b-metric.stdout"
record 0 b-extra root_b 'nmcli -g connection.autoconnect-retries connection show id lan'
grep -Fxq 2 "$out/b-extra.stdout"

snapshot="stat -c '%n %i %Y' $keyfiles/50-dotm-*.nmconnection && systemctl show -p InvocationID $service"
record 0 b-before-idempotent root_b "$snapshot"
apply 0 idempotent
record 0 b-after-idempotent root_b "$snapshot"
cmp "$out/b-before-idempotent.stdout" "$out/b-after-idempotent.stdout"

write_config true 2 "$spare_entry" nil
apply 0 dependency-update
activation_action dependency-update lan first
record 0 b-routes-after-activation root_b "bash '$fixture/guest.sh' check-lan"

printf '%s\n[connection]\n' "$wifi_marker" | record 0 invalid-secret \
    on_a 'dotm secret encrypt secrets/arch-wifi.age'
record 0 b-before-invalid-secret root_b "$snapshot"
apply 3 invalid-secret-apply
grep -Fq 'nm_psk' "$out/invalid-secret-apply.stdout" "$out/invalid-secret-apply.stderr"
record 0 b-after-invalid-secret root_b "$snapshot"
cmp "$out/b-before-invalid-secret.stdout" "$out/b-after-invalid-secret.stdout"
printf '%s\r\n' "$wifi_passphrase" | record 0 secret-restored \
    on_a 'dotm secret encrypt secrets/arch-wifi.age'

write_config true 2 "$spare_entry" "$retry_entry"
apply 1 activation-fails
record 0 b-retry-interface root_b "bash -ec 'ip link add dnmretry type veth peer name retry0 netns dotm-nm-peer &&
    ip -n dotm-nm-peer link set retry0 up'"
apply 0 activation-retries
activation_action activation-retries retry retry
record 0 b-active-retry check_active retry

write_config true 2 nil "$retry_entry"
delete_profiles withdraw-one spare
record 0 b-no-spare root_b "bash -se -- '$spare'" <<'GUEST'
set -euo pipefail
test ! -e "$1"
profiles=$(nmcli -g NAME connection show)
if grep -Ex 'spare|dnm-previous-spare' <<< "$profiles"; then exit 1; fi
GUEST

on_a 'printf "# Withdraw all NetworkManager declarations\n" > hosts/lab.rb'
delete_profiles withdraw-module first second uplink tagged lan dhcp radio retry
record 0 b-withdrawal root_b "bash -se -- '$keyfiles'" <<'GUEST'
set -euo pipefail
shopt -s nullglob
files=("$1"/50-dotm-*.nmconnection)
[[ ${#files[@]} == 0 ]]
systemctl is-active NetworkManager.service
systemctl is-enabled NetworkManager.service
nmcli connection reload
profiles=$(nmcli -g NAME,FILENAME connection show)
if grep -E 'dnm-previous-(spare|wifi)|50-dotm-.*\.nmconnection' <<< "$profiles"; then exit 1; fi
GUEST
record 0 b-restore root_b "bash -se -- '$keyfiles' '$fixture' '$spare_backup' '$wifi_backup'" <<'GUEST'
set -euo pipefail
keyfiles=$1 fixture=$2 spare_backup=$3 wifi_backup=$4
install -m 0600 "$spare_backup" "$keyfiles/50-dotm-spare.nmconnection"
dotm secret decrypt "$wifi_backup" -o "$keyfiles/50-dotm-radio.nmconnection"
cmp "$keyfiles/50-dotm-spare.nmconnection" "$fixture/spare"
cmp "$keyfiles/50-dotm-radio.nmconnection" "$fixture/wifi"
nmcli connection reload
nmcli -g NAME connection show | grep -Fx dnm-previous-spare
nmcli -g NAME connection show | grep -Fx dnm-previous-wifi
GUEST
record 0 b-management-final root_b "bash '$fixture/guest.sh' management"
cmp "$out/b-management-before.stdout" "$out/b-management-final.stdout"
record 0 b-target-only remote b "$target_only"

record 0 b-journal root_b 'journalctl -b --no-pager -u NetworkManager.service -u wpa_supplicant.service'
# Verify the state files as well as build, plan, apply and journal evidence.
check_state_redaction() {
    local marker=$1
    printf '%s\n' "$marker" | root_b "bash -ec 'read -r marker &&
        if grep -aFq -- \"\$marker\" /var/lib/dotm/state/state.db*; then exit 1; else test \"\$?\" = 1; fi'"
}
record 0 b-redaction check_state_redaction "$wifi_marker"
record 0 b-retired-redaction check_state_redaction dotm-retired-arch-wifi
record 0 b-retired-spare-redaction check_state_redaction dotm-retired-spare-wifi
if grep -aFq -e "$wifi_marker" -e dotm-retired-arch-wifi -e dotm-retired-spare-wifi -- "$out"/*.stdout "$out"/*.stderr; then
    echo "Wi-Fi credential present in captured evidence under $out" >&2
    exit 1
fi
python3 - "$out" "$wifi" "$spare" <<'PY'
import json
import sys
from pathlib import Path

out, wifi, spare = Path(sys.argv[1]), sys.argv[2], sys.argv[3]
def host(label):
    result, = json.loads((out / f"{label}.stdout").read_text())["hosts"]
    return result

entry, = [change for change in host("initial-plan")["changes"] if change["path"] == wifi]
assert entry["encrypted_backup"] is True, entry
assert any(diff["attribute"] == "content" and diff["after"] == "redacted" for diff in entry["diff"]), entry
for label in ("initial-plan", "initial-apply"):
    change, = [change for change in host(label)["changes"] if change["path"] == spare]
    assert not change.get("encrypted_backup"), change
    assert any(diff["attribute"] == "content" and diff["before"] == "redacted" for diff in change["diff"]), change
assert not host("idempotent")["actions"]
assert all(change["change"] == "unchanged" for change in host("idempotent")["changes"])
actions = host("dependency-update")["actions"]
assert not any(action["name"].endswith("-radio") for action in actions)
assert any(action["name"] == "networkmanager-00-reload" and action["status"] == "succeeded"
           for action in host("withdraw-one-apply")["actions"])
PY
printf 'NetworkManager module acceptance passed. Evidence directory %s\n' "$out"
