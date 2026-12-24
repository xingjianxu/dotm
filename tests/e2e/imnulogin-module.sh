#!/usr/bin/env bash
set -euo pipefail
source "$(dirname "$0")/original-fixture.sh"
umask 077

[[ $# == 1 && -f $1/current/ssh_config ]] || {
    echo 'Usage: imnulogin-module.sh /data/dotm/runs/<fresh-dual-run>' >&2
    exit 2
}

ssh_config=$1/current/ssh_config
out=$(mktemp -d "$1/imnulogin-module.XXXXXXXX")
printf 'Evidence directory %s\n' "$out"
portal=$(dirname "$0")/imnulogin/portal.py
remote() { timeout 3m ssh -T -F "$ssh_config" "$@"; }
root_b() { remote admin-b "sudo -n $*"; }
source "$(dirname "$0")/age-fixture.sh"
workspace=$(remote a 'mktemp -d /var/tmp/dotm-imnulogin.XXXXXXXX')
fixture=$(root_b 'mktemp -d /var/tmp/dotm-portal.XXXXXXXX')
on_a() { remote a "cd '$workspace' && $1"; }

cleanup() {
    root_b 'systemctl stop imnulogin-fixture.service' >/dev/null 2>&1 || true
    root_b "rm -rf -- '$fixture'" || true
    remote a "rm -rf -- '$workspace'" || true
}
trap cleanup EXIT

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

target_only='! command -v git && ! findmnt -rn -t 9p,virtiofs'
record 0 a-version remote a 'sha256sum /usr/bin/dotm && pacman -Q dotm && ruby --disable-gems -rerb -e "puts RUBY_VERSION"'
record 0 b-version remote b "$target_only && sha256sum /usr/bin/dotm && pacman -Q dotm python systemd"
cmp <(head -n1 "$out/a-version.stdout") <(head -n1 "$out/b-version.stdout")
grep -Eq '^3\.4\.' "$out/a-version.stdout"
record 0 clean root_b 'sh -ec "test ! -e /etc/imnulogin && test ! -e /etc/dotm/.current/age.txt && test ! -e /usr/local/bin/imnulogin"'
record 0 age seed_age_fixture "$workspace" b
record 0 bind root_b 'dotm config set host lab'

record 0 upload-portal root_b "tee '$fixture/portal.py' >/dev/null" < "$portal"
show_mode() { printf '%s\n' "$1" | root_b "tee '$fixture/mode' >/dev/null"; }
record 0 portal-mode show_mode ok
record 0 start-portal root_b "systemd-run --quiet --collect --unit=imnulogin-fixture --property=WorkingDirectory='$fixture' --property=RuntimeMaxSec=15min /usr/bin/python -I portal.py"
record 0 await-portal remote b "curl -q --noproxy '*' --retry 6 --retry-connrefused --retry-delay 1 --max-time 3 --fail --silent --show-error http://127.0.0.1:18765/ready"

seed_secret() {
    python3 -I "$portal" "$1" | on_a "dotm secret encrypt 'secrets/$2.age'"
}

# Seed an existing credential so takeover has to create an encrypted backup.
record 0 previous-config root_b 'bash -s' <<'GUEST'
set -euo pipefail
umask 077
mkdir -m 0700 /etc/imnulogin
printf 'previous-fixture-user\nprevious-fixture-password\n' > /etc/imnulogin/credentials
sha256sum /etc/imnulogin/credentials | cut -d ' ' -f1
GUEST
record 0 initial-credentials seed_secret credentials imnu.credentials
record 0 initial-site seed_secret site imnu.site

declaration() {
    on_a 'cat > hosts/lab.rb' <<RUBY
use_module "network/imnulogin",
  credentials_secret: "@/secrets/imnu.credentials.age", site_secret: "@/secrets/imnu.site.age",
  enabled: $1, boot_delay: "${3:-1s}", interval: "$2", retry_delay: "2s",
  timeout: 4, package: ${4:-\"python\"}, extra_config: {accuracy_sec: "1s"}
RUBY
}

apply_module() { on_a 'dotm apply --host lab --json'; }
plan_module() { on_a 'dotm plan --host lab --json'; }
build_module() { on_a 'dotm build --json --host lab'; }

fetch_bundle() {
    local path
    path=$(python3 -c 'import json, sys; print(json.load(sys.stdin)["hosts"][0]["path"])' < "$out/$1.stdout")
    on_a "cat -- $(printf '%q' "$path")"
}

record 0 declaration-manual declaration false 1h
record 0 build build_module
record 0 plan plan_module
record 0 install apply_module
payload=$(fixture_original_payload "$out/install.stdout" /etc/imnulogin/credentials)
record 0 fetch-bundle fetch_bundle build
record 0 permissions root_b "bash -s -- '$payload'" <<'GUEST'
set -euo pipefail
pacman -Q python polkit
pacman -Qo /usr/bin/pkexec
test "$(stat -c '%U:%G %a' /etc/imnulogin)" = 'root:root 700'
for path in /etc/imnulogin/{credentials,site.json}; do
    test "$(stat -c '%U:%G %a' "$path")" = 'root:root 600'
done
test "$(stat -c '%U:%G %a' /usr/local/bin/imnulogin)" = 'root:root 755'
test "$(stat -c '%U:%G %a' /etc/polkit-1/rules.d/50-imnulogin.rules)" = 'root:root 644'
test "$(head -c 22 "$1")" = 'age-encryption.org/v1'
test "$(systemctl show -P DynamicUser imnulogin.service)" = yes
test "$(systemctl show -P Restart imnulogin.service)" = no
test "$(systemctl show -P ActiveState imnulogin.timer)" = inactive
test "$(systemctl show -P UnitFileState imnulogin.timer)" = disabled
systemd-analyze verify /etc/systemd/system/imnulogin.{service,timer}
GUEST
record 0 idempotent apply_module
python3 - "$out" <<'PY'
import json
from pathlib import Path
import sys

out = Path(sys.argv[1])
plan, = json.loads((out / "plan.stdout").read_text())["hosts"]
for path in ("/etc/imnulogin/credentials", "/etc/imnulogin/site.json"):
    resource, = [entry for entry in plan["changes"] if entry["path"] == path]
    diff, = [entry for entry in resource["diff"] if entry["attribute"] == "content"]
    assert diff["after"] == "redacted", diff
    if path.endswith("/credentials"):
        assert diff["before"] == "redacted" and resource["encrypted_backup"], resource
again, = json.loads((out / "idempotent.stdout").read_text())["hosts"]
assert again["changes"] and all(item["change"] == "unchanged" for item in again["changes"]), again
assert not again["actions"], again
PY

record 0 runner-manual remote b '/usr/local/bin/imnulogin'
record 0 alice-manual root_b 'runuser -u alice -- /usr/local/bin/imnulogin'
record 0 credential-denied root_b "runuser -u alice -- sh -ec 'test ! -r /etc/imnulogin/credentials && test ! -r /etc/imnulogin/site.json'"
record 2 wrapper-argument remote b '/usr/local/bin/imnulogin --help'
record 2 pkexec-argument remote b '/usr/bin/pkexec --disable-internal-agent /usr/local/bin/imnulogin --help'
record 127 arbitrary-pkexec remote b '/usr/bin/pkexec --disable-internal-agent /usr/bin/true'
record 1 direct-service-start remote b 'systemctl --no-ask-password start imnulogin.service'
record 1 other-service-start remote b 'systemctl --no-ask-password start systemd-udev-trigger.service'
record 1 direct-service-stop remote b 'systemctl --no-ask-password stop imnulogin.service'

record 0 hold show_mode hold
record 0 dynamic-identity root_b 'bash -s' <<'GUEST'
set -euo pipefail
runuser -u alice -- /usr/local/bin/imnulogin &
request=$!
for _ in {1..50}; do
    pid=$(systemctl show -P MainPID imnulogin.service)
    if [[ "$pid" =~ ^[1-9][0-9]*$ ]] && [[ -r /proc/$pid/status ]]; then break; fi
    sleep .1
done
uid=$(awk '/^Uid:/ {print $2}' "/proc/$pid/status")
(( uid >= 61184 && uid <= 65519 ))
test "$uid" != "$(id -u alice)"
if grep -q '^imnulogin:' /etc/passwd /etc/group; then
    echo 'Unexpected static imnulogin user or group' >&2
    exit 1
fi
runuser -u alice -- test ! -r /run/credentials/imnulogin.service/credentials
tr '\0' ' ' < "/proc/$pid/cmdline"
printf '\nDynamic UID %s\n' "$uid"
wait "$request"
GUEST

failure_modes=(reject invalid-code malformed missing-token oversize redirect timeout)
for scenario in "${failure_modes[@]}"; do
    # Ensure each failure is a new invocation, independent of systemd's start limit.
    record 0 "reset-$scenario" root_b 'sh -ec "if systemctl is-failed --quiet imnulogin.service; then systemctl reset-failed imnulogin.service; fi"'
    record 0 "mode-$scenario" show_mode "$scenario"
    record 1 "manual-$scenario" remote b '/usr/local/bin/imnulogin'
    status=75
    [[ $scenario != reject ]] || status=77
    record 0 "exit-$scenario" root_b "sh -ec 'test \"\$(systemctl show -P ExecMainStatus imnulogin.service)\" = $status'"
done
record 0 defer-timer declaration true 1h 1h
record 0 apply-defer-timer apply_module
record 0 reset-rejected-retry root_b 'sh -ec "if systemctl is-failed --quiet imnulogin.service; then systemctl reset-failed imnulogin.service; fi"'
record 0 mode-rejected-retry show_mode reject
record 1 manual-rejected-retry remote b '/usr/local/bin/imnulogin'
record 0 no-retry-on-rejection root_b 'bash -s' <<'GUEST'
set -euo pipefail
sleep 3
test "$(systemctl show -P ExecMainStatus imnulogin.service)" = 77
test "$(systemctl show -P NRestarts imnulogin.service)" = 0
test "$(systemctl show -P ActiveState imnulogin.service)" = failed
GUEST
record 0 mode-retry show_mode retry-once
record 0 declaration-timer declaration true 8s
record 0 apply-timer apply_module
record 0 timer-retries root_b "bash -s -- '$fixture'" <<'GUEST'
set -euo pipefail
events=$1/events
systemctl is-enabled --quiet imnulogin.timer
systemctl is-active --quiet imnulogin.timer
test "$(systemctl show -P AccuracyUSec imnulogin.timer)" = 1s
test "$(systemctl show -P Restart imnulogin.service)" = on-failure
for _ in {1..30}; do
    if grep -qx 'get-retry-once' "$events" && (( $(grep -cx 'post-ok' "$events") >= 4 )); then
        cat "$events"
        exit 0
    fi
    sleep 1
done
cat "$events" >&2
systemctl status --no-pager imnulogin.{timer,service} >&2
exit 1
GUEST
record 0 declaration-disable declaration false 1h 1s nil
record 0 apply-disable apply_module
record 0 stopped-timer root_b 'sh -ec "test \"\$(systemctl show -P ActiveState imnulogin.timer)\" = inactive && test \"\$(systemctl show -P Restart imnulogin.service)\" = no"'
record 0 manual-after-disable remote b '/usr/local/bin/imnulogin'

record 0 rotate-credentials seed_secret rotated-credentials imnu.credentials
record 0 rotate-site seed_secret rotated-site imnu.site
record 0 apply-rotation apply_module
record 0 mode-rotated show_mode rotated
record 0 rotated-login remote b '/usr/local/bin/imnulogin'

config_hashes() {
    root_b 'bash -ec "find /etc/imnulogin -maxdepth 1 -type f -exec sha256sum {} + | sort"'
}
record 0 config-before-invalid config_hashes
printf 'imnu-fixture-malformed-secret\n' | record 0 bad-credentials on_a 'dotm secret encrypt secrets/imnu.credentials.age'
record 1 block-credentials apply_module
record 0 config-after-credentials config_hashes
cmp "$out/config-before-invalid.stdout" "$out/config-after-credentials.stdout"
record 0 good-credentials seed_secret rotated-credentials imnu.credentials
printf '{"authorization":"imnu-fixture-malformed-secret"}\n' |
    record 0 bad-site on_a 'dotm secret encrypt secrets/imnu.site.age'
record 1 block-site apply_module
record 0 config-after-site config_hashes
cmp "$out/config-before-invalid.stdout" "$out/config-after-site.stdout"
record 0 retained-login remote b '/usr/local/bin/imnulogin'

on_a 'printf "\n" > hosts/lab.rb'
record 0 withdrawal-plan plan_module
record 0 withdrawal-build build_module
record 0 withdrawal-bundle fetch_bundle withdrawal-build
python3 - "$out/withdrawal-plan.stdout" "$out/withdrawal-bundle.stdout" > "$out/withdrawal.frame" <<'PY'
import hashlib
import json
from pathlib import Path
import sys

host, = json.loads(Path(sys.argv[1]).read_text())["hosts"]
bundle = Path(sys.argv[2]).read_bytes()
digest = hashlib.sha256(bundle).hexdigest()
assert digest == host["bundle_sha256"]
candidates = host["delete_candidates"]
paths = {entry["path"] for entry in candidates}
assert {
    "/etc/imnulogin/credentials",
    "/etc/imnulogin/site.json",
    "/etc/polkit-1/rules.d/50-imnulogin.rules",
    "/etc/systemd/system/imnulogin.service",
    "/etc/systemd/system/imnulogin.timer",
    "/usr/local/bin/imnulogin",
    "/usr/local/lib/imnulogin/login.py",
} <= paths, paths
# Leave the credentials directory in place for the encrypted backup.
frame = {
    "frame_version": 1,
    "expect_sha256": digest,
    "bundle_size": len(bundle),
    "delete_decisions": [
        {
            "path": candidate["path"],
            "action": "keep" if candidate["path"] == "/etc/imnulogin" else "delete",
            "fingerprint": candidate["fingerprint"],
        }
        for candidate in candidates
    ],
}
sys.stdout.buffer.write(json.dumps(frame).encode() + b"\n" + bundle)
PY
record 0 withdraw root_b 'dotm __target --mode apply --json' < "$out/withdrawal.frame"
record 0 restore root_b "bash -s -- '$payload'" <<'GUEST'
set -euo pipefail
for path in /etc/imnulogin/{credentials,site.json} /usr/local/bin/imnulogin /usr/local/lib/imnulogin/login.py \
    /etc/polkit-1/rules.d/50-imnulogin.rules /etc/systemd/system/imnulogin.{service,timer}; do
    test ! -e "$path"
done
test "$(systemctl show -P LoadState imnulogin.timer)" = not-found
umask 077
dotm secret decrypt "$1" -o /etc/imnulogin/credentials
sha256sum /etc/imnulogin/credentials | cut -d ' ' -f1
GUEST
cmp "$out/previous-config.stdout" "$out/restore.stdout"
record 0 journal root_b 'journalctl -b --no-pager -u imnulogin.service'
record 0 mock-results root_b "cat '$fixture/events'"
for scenario in "${failure_modes[@]}" retry-once; do
    grep -qx "get-$scenario" "$out/mock-results.stdout"
done
test "$(grep -cx 'post-reject' "$out/mock-results.stdout")" = 2
grep -Fq 'Scheduled restart job' "$out/journal.stdout"
if grep -Eq 'start-limit-hit|Start request repeated too quickly' "$out/journal.stdout"; then
    echo 'An invocation hit the systemd start limit' >&2
    exit 1
fi
if grep -Eq '^unexpected-|^invalid-post$' "$out/mock-results.stdout"; then
    echo 'Portal observed an unexpected request' >&2
    exit 1
fi
record 1 state-redacted root_b "grep -aqE 'imnu-fixture-(username|password|portal-authorization|response|malformed-secret)|previous-fixture-(user|password)' /var/lib/dotm/state/state.db*"
# Configuration archives are compressed. Inspect the uncompressed bytes as well.
record 0 unpack-bundle zstd -dc "$out/fetch-bundle.stdout"
if grep -aqE 'imnu-fixture-(username|password|portal-authorization|response|malformed-secret)|previous-fixture-(user|password)' "$out"/*.stdout "$out"/*.stderr; then
    echo 'Sensitive fixture data found in command, bundle or journal evidence' >&2
    exit 1
fi
record 0 b-target-only remote b "$target_only"
printf 'imnulogin module acceptance passed. Evidence directory %s\n' "$out"
