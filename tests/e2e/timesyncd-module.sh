#!/usr/bin/env bash
set -euo pipefail
source "$(dirname "$0")/original-fixture.sh"
umask 077

[[ $# -ge 1 && $# -le 2 && -f $1/current/ssh_config ]] || {
    echo 'Usage: timesyncd-module.sh /data/dotm/runs/<dual-run> [legacy-dotm-path-on-b]' >&2
    exit 2
}
config=$1/current/ssh_config
legacy=${2-}
out=$(mktemp -d "$1/timesyncd-module.XXXXXXXX")
printf 'Evidence directory %s\n' "$out"

remote() { timeout 3m ssh -T -o BatchMode=yes -o ConnectTimeout=5 -F "$config" "$@"; }
root_guest() {
    local role=$1
    shift
    remote "admin-$role" "sudo -n $*"
}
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
workspace=$(remote a 'mktemp -d /var/tmp/dotm-timesyncd.XXXXXXXX')
on_a() { remote a "cd '$workspace' && $1"; }
dropin=/etc/systemd/timesyncd.conf.d/60-dotm-timesyncd.conf
service=systemd-timesyncd.service
fixture=/run/dotm-timesyncd-fixture
target_only='! command -v git && ! findmnt -rn -t 9p,virtiofs'
prepared=()

cleanup() {
    local role
    for role in "${prepared[@]}"; do
        root_guest "$role" "bash -s -- '$fixture' '$dropin'" <<'GUEST' || true
set -euo pipefail
[[ -s $1/timesyncd-state ]] || exit 0
read -r enabled active < "$1/timesyncd-state"
if [[ -e $1/conflict ]]; then
    systemctl disable --now chronyd.service
    rm -f /etc/systemd/system/{chronyd,systemd-timesyncd}.service.d/80-dotm-e2e.conf
    systemctl daemon-reload
fi
if [[ -e $1/source ]]; then
    systemctl stop dotm-e2e-ntp-source.service
fi
rm -f "$2" "$2.bak" "$(dirname "$2")/59-dotm-e2e-before.conf"
if [[ $enabled == enabled ]]; then
    systemctl enable systemd-timesyncd.service
else
    systemctl disable systemd-timesyncd.service
fi
if [[ $active == active ]]; then
    systemctl restart systemd-timesyncd.service
else
    systemctl stop systemd-timesyncd.service
fi
rm -r "$1"
GUEST
    done
}
trap cleanup EXIT

record 0 a-version remote admin-a 'sha256sum /usr/bin/dotm && pacman -Q dotm systemd chrony && uname -r && ruby --disable-gems -rerb -e "puts RUBY_VERSION"'
record 0 b-version remote admin-b "$target_only && sha256sum /usr/bin/dotm && pacman -Q dotm systemd chrony && uname -r"
diff <(head -n 1 "$out/a-version.stdout") <(head -n 1 "$out/b-version.stdout")

target=$(remote a 'ssh -T -G lab 2>/dev/null | sed -n "s/^hostname //p"')
source=$(remote a "ip -4 route get '$target' | sed -n 's/.* src \([0-9.]*\).*/\1/p'")
[[ $source =~ ^[0-9.]+$ && $target =~ ^[0-9.]+$ && $source != "$target" ]]
on_a 'mkdir hosts'

for role in a b; do
    record 0 "$role-prepare" root_guest "$role" "bash -s -- '$fixture' '$dropin'" <<'GUEST'
set -euo pipefail
[[ ! -e $1 && ! -e $2 && ! -e $2.bak && ! -e $(dirname "$2")/59-dotm-e2e-before.conf ]]
for other in chronyd.service ntpd.service openntpd.service; do
    [[ $(systemctl show --property=ActiveState --value "$other") == inactive ]]
done
enabled=$(systemctl is-enabled systemd-timesyncd.service) || [[ $enabled == disabled ]]
active=$(systemctl is-active systemd-timesyncd.service) || [[ $active == inactive ]]
[[ $enabled == enabled || $enabled == disabled ]]
mkdir -m 0700 "$1"
printf '%s %s\n' "$enabled" "$active" > "$1/timesyncd-state"
systemctl disable --now systemd-timesyncd.service
dotm config set host lab
GUEST
    prepared+=("$role")
done
record 0 a-local-ntp root_guest a "bash -s -- '$fixture' '$source' '$target'" <<'GUEST'
set -euo pipefail
cat > "$1/ntp-source.conf" <<CONF
local stratum 10
bindaddress $2
allow $2
allow $3
cmdport 0
bindcmdaddress $1/source.sock
pidfile $1/source.pid
CONF
touch "$1/source"
systemd-run --unit=dotm-e2e-ntp-source.service --service-type=exec \
    /usr/bin/chronyd -d -x -u root -f "$1/ntp-source.conf"
for attempt in {1..20}; do
    if ss -Hlun 'sport = :123' | awk '{print $4}' | grep -Fx "$2:123"; then
        exit 0
    fi
    sleep 1
done
journalctl -u dotm-e2e-ntp-source.service -n 30 --no-pager >&2
exit 1
GUEST
record 0 b-local-chronyd-conflict root_guest b "bash -s -- '$fixture'" <<'GUEST'
set -euo pipefail
[[ $(systemctl is-enabled chronyd.service || true) == disabled ]]
for unit in chronyd systemd-timesyncd; do
    [[ ! -e /etc/systemd/system/$unit.service.d/80-dotm-e2e.conf ]]
done
touch "$1/conflict"
cat > "$1/chronyd.conf" <<CONF
port 0
cmdport 0
bindcmdaddress $1/conflict.sock
pidfile $1/conflict.pid
CONF
install -d -m 0755 /etc/systemd/system/chronyd.service.d
cat > /etc/systemd/system/chronyd.service.d/80-dotm-e2e.conf <<CONF
[Service]
Type=simple
ExecStart=
ExecStart=/usr/bin/chronyd -d -x -u root -f $1/chronyd.conf
CONF
install -d -m 0755 /etc/systemd/system/systemd-timesyncd.service.d
printf '[Unit]\nConflicts=chronyd.service\n' > /etc/systemd/system/systemd-timesyncd.service.d/80-dotm-e2e.conf
systemctl daemon-reload
systemctl start chronyd.service
systemctl show -p ActiveState -p MainPID chronyd.service
systemctl is-active chronyd.service
GUEST

build_bundle() {
    local label=$1 archive
    record 0 "$label-build" on_a 'dotm build --json --host lab'
    archive=$(python3 -c 'import json, sys; print(json.load(sys.stdin)["hosts"][0]["path"])' < "$out/$label-build.stdout")
    on_a "cat -- $(printf '%q' "$archive")" > "$out/$label.bundle"
}
frame() {
    local label=$1 preview=${2-}
    python3 - "$out/$label-build.stdout" "$out/$label.bundle" "$preview" "$dropin" > "$out/$label.frame" <<'PY'
import hashlib
import json
import sys
from pathlib import Path

build = json.loads(Path(sys.argv[1]).read_text())["hosts"][0]
bundle = Path(sys.argv[2]).read_bytes()
digest = hashlib.sha256(bundle).hexdigest()
assert build["sha256"] == digest, build
decisions = []
if sys.argv[3]:
    host, = json.loads(Path(sys.argv[3]).read_text())["hosts"]
    assert host["bundle_sha256"] == digest, host
    candidate, = [item for item in host["delete_candidates"] if item["path"] == sys.argv[4]]
    decisions.append(dict(path=candidate["path"], fingerprint=candidate["fingerprint"], action="delete"))
header = dict(frame_version=1, expect_sha256=digest, bundle_size=len(bundle), delete_decisions=decisions)
sys.stdout.buffer.write(json.dumps(header).encode() + b"\n" + bundle)
PY
}
write_config() {
    local enabled=$1 poll=$2
    on_a 'cat > hosts/lab.rb' <<RUBY
use_module "systemd/timesyncd", enabled: $enabled, ntp_servers: "$source",
  fallback_ntp_servers: ["192.0.2.1", "2001:db8::1"],
  extra_config: "PollIntervalMinSec=$poll"
RUBY
}

on_a 'cat > hosts/lab.rb' <<'RUBY'
use_module "systemd/timesyncd", extra_config: "NTP=example.org"
RUBY
record 2 invalid-build on_a 'dotm build --host lab'
grep -F 'extra_config may not set NTP' "$out/invalid-build.stderr"

# Earlier local assignments must be cleared by the managed drop-in.
for role in a b; do
    record 0 "$role-layer-fixture" root_guest "$role" "bash -s -- '$dropin'" <<'GUEST'
set -euo pipefail
dir=$(dirname "$1")
install -d -m 0755 "$dir"
printf '[Time]\nNTP=192.0.2.250\nFallbackNTP=192.0.2.251\n' > "$dir/59-dotm-e2e-before.conf"
GUEST
done

write_config true 16
build_bundle enabled
frame enabled
if [[ -n $legacy ]]; then
    record 4 b-legacy-rejects root_guest b "$(printf '%q' "$legacy") apply --bundle - --json" < "$out/enabled.frame"
    grep -F 'systemd_unit_refuse_if_active' "$out"/b-legacy-rejects.*
fi
record 4 b-conflict-plan root_guest b 'dotm __target --mode plan --json' < "$out/enabled.frame"
record 4 b-conflict-apply root_guest b 'dotm __target --mode apply --json' < "$out/enabled.frame"
record 0 b-conflict-preserved root_guest b "bash -s -- '$dropin' '$service'" <<'GUEST'
set -euo pipefail
systemctl show -p ActiveState -p MainPID chronyd.service
systemctl is-active chronyd.service
[[ ! -e $1 && ! -e $1.bak ]]
[[ $(systemctl is-enabled "$2" || true) == disabled ]]
[[ $(systemctl is-active "$2" || true) == inactive ]]
GUEST
diff "$out/b-local-chronyd-conflict.stdout" "$out/b-conflict-preserved.stdout"
for phase in plan apply; do
    python3 - "$out/b-conflict-$phase.stdout" <<'PY'
import json
import sys
host, = json.load(open(sys.argv[1]))["hosts"]
assert any(error["attribute"] == "refuse_if_active" and "chronyd.service (active)" in error["message"]
           for error in host["errors"]), host
PY
done

# The listed guard is clear, but the manager's start transaction must also
# preserve the active chronyd service declared as a native systemd conflict.
on_a 'cat > hosts/lab.rb' <<'RUBY'
systemd.enable "systemd-timesyncd.service", scope: :system, refuse_if_active: ["openntpd.service"]
RUBY
build_bundle native-conflict
frame native-conflict
record 0 b-native-conflict-plan root_guest b 'dotm __target --mode plan --json' < "$out/native-conflict.frame"
record 1 b-native-conflict-apply root_guest b 'dotm __target --mode apply --json' < "$out/native-conflict.frame"
grep -F 'chronyd.service/stop would stop a running unit' "$out/b-native-conflict-apply.stdout"
record 0 b-native-conflict-preserved root_guest b 'systemctl show -p ActiveState -p MainPID chronyd.service'
diff <(head -n 2 "$out/b-local-chronyd-conflict.stdout") "$out/b-native-conflict-preserved.stdout"

# A retry must refuse the start even when the enablement links already exist.
record 4 b-already-enabled-conflict root_guest b 'dotm __target --mode apply --json' < "$out/enabled.frame"
record 0 b-still-enabled-and-stopped root_guest b "bash -ec 'systemctl is-enabled $service && ! systemctl is-active $service && systemctl is-active chronyd.service && test ! -e $dropin'"
record 0 b-stop-conflicting-daemon root_guest b 'systemctl stop chronyd.service'

# Both services are inactive during preflight and enablement; the earlier
# chronyd launch makes it active by the time dotm attempts the guarded start.
on_a 'cat > hosts/lab.rb' <<'RUBY'
systemd.enable "chronyd.service", scope: :system
use_module "systemd/timesyncd", enabled: true
RUBY
build_bundle late-conflict
frame late-conflict
record 0 b-late-conflict-plan root_guest b 'dotm __target --mode plan --json' < "$out/late-conflict.frame"
record 1 b-late-conflict-apply root_guest b 'dotm __target --mode apply --json' < "$out/late-conflict.frame"
grep -F 'refusing to enable or start due to active units: chronyd.service (active)' "$out/b-late-conflict-apply.stdout"
record 0 b-late-conflict-preserved root_guest b "bash -ec 'systemctl is-active chronyd.service; systemctl is-enabled $service; ! systemctl is-active $service'"
record 0 b-stop-late-conflict root_guest b 'systemctl disable --now chronyd.service'
write_config true 16

record 0 b-existing-configuration root_guest b "bash -s -- '$fixture' '$dropin'" <<'GUEST'
set -euo pipefail
printf '[Time]\nNTP=192.0.2.252\n' > "$1/before.conf"
install -m 0644 "$1/before.conf" "$2"
GUEST

record 0 a-plan on_a 'dotm plan --json'
record 0 a-apply on_a 'dotm apply --json'
record 0 b-apply root_guest b 'dotm __target --mode apply --json' < "$out/enabled.frame"
python3 - "$out/enabled-build.stdout" "$out/a-plan.stdout" "$out/a-apply.stdout" "$out/b-apply.stdout" <<'PY'
import json
import sys
digest = json.load(open(sys.argv[1]))["hosts"][0]["sha256"]
for path in sys.argv[2:]:
    host, = json.load(open(path))["hosts"]
    assert host["bundle_sha256"] == digest, host
PY

check_sync() {
    root_guest "$1" "bash -s -- '$dropin' '$source' '$2'" <<'GUEST'
set -euo pipefail
systemctl is-enabled systemd-timesyncd.service
systemctl is-active systemd-timesyncd.service
stat -c '%a %U:%G' "$1" | grep -Fx '644 root:root'
cat "$1"
for attempt in {1..75}; do
    if [[ $(timedatectl show-timesync -p SystemNTPServers --value) == "$2" ]] &&
       [[ $(timedatectl show-timesync -p FallbackNTPServers --value) == "192.0.2.1 2001:db8::1" ]] &&
       [[ $(timedatectl show-timesync -p ServerAddress --value) == "$2" ]] &&
       [[ $(timedatectl show-timesync -p PollIntervalMinUSec --value) == "${3}s" ]] &&
       [[ -e /run/systemd/timesync/synchronized ]]; then
        timedatectl timesync-status
        exit 0
    fi
    sleep 1
done
timedatectl show-timesync >&2
journalctl -u systemd-timesyncd.service -n 30 --no-pager >&2
exit 1
GUEST
}
payload=$(fixture_original_payload "$out/b-apply.stdout" "$dropin")
record 0 b-backup root_guest b "cmp '$fixture/before.conf' '$payload'"
for role in a b; do
    record 0 "$role-synced" check_sync "$role" 16
    record 0 "$role-before-idempotency" root_guest "$role" "systemctl show -p InvocationID '$service'"
    record 0 "$role-idempotent" root_guest "$role" 'dotm __target --mode apply --json' < "$out/enabled.frame"
    record 0 "$role-after-idempotency" root_guest "$role" "systemctl show -p InvocationID '$service'"
    cmp "$out/$role-before-idempotency.stdout" "$out/$role-after-idempotency.stdout"
done

# A config-only update restarts the running service and uses the new setting.
write_config nil 20
build_bundle config-only
frame config-only
record 0 b-config-only root_guest b 'dotm __target --mode apply --json' < "$out/config-only.frame"
record 0 b-synced-after-update check_sync b 20
record 0 b-after-update root_guest b "systemctl show -p InvocationID '$service'"
if cmp -s "$out/b-after-idempotency.stdout" "$out/b-after-update.stdout"; then
    echo 'Expected timesyncd invocation to change after the configuration update' >&2
    exit 1
fi

write_config false 20
build_bundle disabled
frame disabled
record 0 a-disabled root_guest a 'dotm __target --mode apply --json' < "$out/disabled.frame"
record 0 a-stopped root_guest a "bash -ec '! systemctl is-enabled $service && ! systemctl is-active $service'"

# Updating files on a stopped service must leave it stopped and disabled.
write_config nil 32
build_bundle inactive-config
frame inactive-config
record 0 a-inactive-config root_guest a 'dotm __target --mode apply --json' < "$out/inactive-config.frame"
record 0 a-remains-stopped root_guest a "bash -ec 'grep -Fx PollIntervalMinSec=32 $dropin; ! systemctl is-enabled $service && ! systemctl is-active $service'"

on_a 'printf "# Withdraw builtin/timesyncd\n" > hosts/lab.rb'
build_bundle withdrawn
for role in a b; do
    frame withdrawn
    record 0 "$role-withdrawal-preview" root_guest "$role" 'dotm __target --mode plan --json' < "$out/withdrawn.frame"
    frame withdrawn "$out/$role-withdrawal-preview.stdout"
    record 0 "$role-withdrawal" root_guest "$role" 'dotm __target --mode apply --json' < "$out/withdrawn.frame"
    record 0 "$role-dropin-removed" root_guest "$role" "test ! -e '$dropin'"
done
record 0 b-enable-left-intact root_guest b "bash -ec 'systemctl is-enabled $service; systemctl is-active $service'"
record 0 b-restore-original root_guest b "bash -ec 'install -m 0644 $payload $dropin; cmp $dropin $fixture/before.conf'"
record 0 b-target-only remote admin-b "$target_only"
printf 'Timesyncd module acceptance passed. Evidence directory %s\n' "$out"
