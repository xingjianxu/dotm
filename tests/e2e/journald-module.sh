#!/usr/bin/env bash
set -euo pipefail
source "$(dirname "$0")/original-fixture.sh"
umask 077

[[ $# == 1 && -f $1/current/ssh_config ]] || {
    echo 'Usage: journald-module.sh /data/dotm/runs/<fresh-dual-run>' >&2
    exit 2
}
run=$1
config=$run/current/ssh_config
out=$(mktemp -d "$run/journald-module.XXXXXXXX")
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

workspace=$(remote a 'mktemp -d /var/tmp/dotm-journald.XXXXXXXX')
on_a() { remote a "cd '$workspace' && $1"; }
dropin=/etc/systemd/journald.conf.d/60-dotm-journald.conf
baseline=/etc/systemd/journald.conf.d/55-dotm-journald-baseline.conf
fixture=/var/tmp/dotm-journald-before
tag="dotm-journald-${out##*.}"
target_only='! command -v git && ! findmnt -rn -t 9p,virtiofs'

record 0 a-version remote a 'sha256sum /usr/bin/dotm && pacman -Q dotm systemd && uname -r && ruby --disable-gems -rerb -e "puts RUBY_VERSION"'
record 0 b-version remote admin-b "$target_only && sha256sum /usr/bin/dotm && pacman -Q dotm systemd && uname -r"
diff <(head -n 1 "$out/a-version.stdout") <(head -n 1 "$out/b-version.stdout")
on_a 'mkdir hosts'

for role in a b; do
    record 0 "$role-baseline" root_guest "$role" "bash -s -- '$role' '$dropin' '$baseline' '$fixture'" <<'GUEST'
set -euo pipefail
role=$1
dropin=$2
baseline=$3
fixture=$4
[[ ! -e $dropin && ! -e $dropin.bak && ! -e $baseline ]]
mkdir -m 0700 "$fixture"
mkdir -p "${dropin%/*}"
policy=$baseline
[[ $role != b ]] || policy=$dropin
printf '[Journal]\nStorage=volatile\n' > "$policy"
chmod 0644 "$policy"
cp -p "$policy" "$fixture/original.conf"
systemd-analyze cat-config systemd/journald.conf > "$fixture/original-effective.conf"
systemctl restart systemd-journald.service
systemctl is-active systemd-journald.service
dotm config set host lab
systemd-run --quiet --unit=dotm-journald-stream --property=StandardOutput=journal \
    /usr/bin/bash -eu -c '
        for stage in before persistent volatile restored; do
            while [[ ! -e $1/$stage ]]; do sleep 0.1; done
            printf "stream-%s\n" "$stage"
        done' bash "$fixture"
GUEST
done

check_journal() {
    local role=$1 stage=$2
    root_guest "$role" "bash -s -- '$stage' '$fixture' '$tag'" <<'GUEST'
set -euo pipefail
stage=$1
fixture=$2
tag="$3-$stage"
machine=$(cat /etc/machine-id)
runtime="/run/log/journal/$machine"
persistent="/var/log/journal/$machine"
expected=$runtime
other=$persistent
if [[ $stage == persistent ]]; then
    expected=$persistent
    other=$runtime
fi

wait_for() {
    local needle=$1 query
    shift
    for (( attempt = 0; attempt < 50; attempt++ )); do
        query=$(journalctl -q -o cat "$@" 2>/dev/null || true)
        if grep -Fxq "$needle" <<< "$query"; then
            printf '%s\n' "$needle"
            return
        fi
        sleep 0.2
    done
    printf 'Missing %s in journal query %s\n%s\n' "$needle" "$*" "$query" >&2
    return 1
}

systemctl is-active systemd-journald.service
touch "$fixture/$stage"
logger --tag "$tag" "marker-$stage"
printf 'Expected journal directory %s\n' "$expected"
wait_for "marker-$stage" --directory "$expected" -t "$tag"
wait_for "stream-$stage" --directory "$expected" -u dotm-journald-stream.service
if [[ -d $other ]]; then
    [[ -z $(journalctl -q -o cat --directory "$other" -t "$tag") ]]
fi
if [[ $stage == persistent ]]; then
    wait_for marker-before --directory "$persistent" -t "$3-before"
    # A regular user's message belongs to the system file with SplitMode=none.
    sudo -u runner logger --tag "$tag-user" marker-user
    wait_for marker-user --file "$persistent/system.journal" -t "$tag-user"
fi
GUEST
}

snapshot() {
    root_guest "$1" "bash -s -- '$dropin'" <<'GUEST'
set -euo pipefail
systemctl show -p InvocationID --value systemd-journald.service
if [[ -e $1 ]]; then
    stat -c '%i %a %U:%G' "$1"
    sha256sum "$1"
fi
GUEST
}

build_bundle() {
    local label=$1 archive
    record 0 "$label-build" on_a 'dotm build --json --host lab'
    archive=$(python3 -c 'import json, sys; print(json.load(sys.stdin)["hosts"][0]["path"])' < "$out/$label-build.stdout")
    on_a "cat -- $(printf '%q' "$archive")" > "$out/$label.bundle"
}

frame() {
    local label=$1 plan=${2-} decision=${3-}
    python3 - "$out/$label-build.stdout" "$out/$label.bundle" "$dropin" "$plan" "$decision" > "$out/$label.frame" <<'PY'
import hashlib
import json
import sys
from pathlib import Path

build, bundle = Path(sys.argv[1]), Path(sys.argv[2]).read_bytes()
digest = hashlib.sha256(bundle).hexdigest()
assert json.loads(build.read_text())["hosts"][0]["sha256"] == digest
decisions = []
if sys.argv[4]:
    host, = json.loads(Path(sys.argv[4]).read_text())["hosts"]
    assert host["bundle_sha256"] == digest, host
    candidate, = host["delete_candidates"]
    assert candidate["path"] == sys.argv[3], candidate
    decisions = [dict(path=candidate["path"], fingerprint=candidate["fingerprint"], action=sys.argv[5])]
header = dict(frame_version=1, expect_sha256=digest, bundle_size=len(bundle), delete_decisions=decisions)
sys.stdout.buffer.write(json.dumps(header).encode() + b"\n" + bundle)
PY
}

verify_apply() {
    python3 - "$out/$1-build.stdout" "$2" "$3" <<'PY'
import json
import sys
from pathlib import Path

build = json.loads(Path(sys.argv[1]).read_text())["hosts"][0]
host, = json.loads(Path(sys.argv[2]).read_text())["hosts"]
assert host["bundle_sha256"] == build["sha256"], host
if sys.argv[3] == "changed":
    action, = host["actions"]
    assert action["name"] == "restart-journald" and action["status"] == "succeeded", action
else:
    assert not host["actions"], host
    if sys.argv[3] == "unchanged":
        assert all(change["change"] == "unchanged" for change in host["changes"]), host
PY
}

check_settings() {
    root_guest "$1" "bash -s -- '$dropin' '$2' '$3'" <<'GUEST'
set -euo pipefail
[[ $(stat -c '%a:%U:%G' "$1") == 644:root:root ]]
config=$(systemd-analyze cat-config systemd/journald.conf)
printf '%s\n' "$config"
grep -Fqx "# $1" <<< "$config"
for assignment in "Storage=$2" SystemMaxUse=64M RuntimeMaxUse=32M "MaxRetentionSec=$3" SplitMode=none; do
    key=${assignment%%=*}
    [[ $(awk -F= -v key="$key" '$1 == key {value = $0} END {print value}' <<< "$config") == "$assignment" ]]
done
invocation=$(systemctl show -p InvocationID --value systemd-journald.service)
if [[ $2 == persistent ]]; then
    storage=System
    bytes=$((64 * 1024 * 1024))
else
    storage=Runtime
    bytes=$((32 * 1024 * 1024))
fi
messages=$(journalctl -q -o cat "_SYSTEMD_INVOCATION_ID=$invocation" \
    SYSLOG_IDENTIFIER=systemd-journald "JOURNAL_NAME=$storage Journal" "MAX_USE=$bytes")
printf '%s\n' "$messages"
[[ -n $messages ]]
GUEST
}

write_policy() {
    on_a 'cat > hosts/lab.rb' <<RUBY
use_module "systemd/journald", storage: :$1,
  system_max_use_mib: 64, runtime_max_use_mib: 32,
  max_retention_sec: $2, extra_config: "SplitMode=none"
RUBY
}

for role in a b; do
    record 0 "$role-before-journal" check_journal "$role" before
    record 0 "$role-before-plan" snapshot "$role"
done
write_policy persistent 604800
build_bundle persistent
frame persistent
record 0 a-plan on_a 'dotm plan --json'
record 0 b-plan root_guest b 'dotm __target --mode plan --json' < "$out/persistent.frame"
for role in a b; do
    record 0 "$role-after-plan" snapshot "$role"
    cmp "$out/$role-before-plan.stdout" "$out/$role-after-plan.stdout"
done

for stage in persistent volatile; do
    retention=604800
    if [[ $stage == volatile ]]; then
        retention=0
        write_policy volatile "$retention"
        build_bundle volatile
        frame volatile
    fi
    record 0 "a-$stage-apply" on_a 'dotm apply --json'
    record 0 "b-$stage-apply" root_guest b 'dotm __target --mode apply --json' < "$out/$stage.frame"
    for role in a b; do
        verify_apply "$stage" "$out/$role-$stage-apply.stdout" changed
        record 0 "$role-$stage-journal" check_journal "$role" "$stage"
        record 0 "$role-$stage-settings" check_settings "$role" "$stage" "$retention"
        record 0 "$role-$stage-snapshot" snapshot "$role"
        if [[ $stage == persistent ]]; then
            previous=before-plan
        else
            previous=persistent-snapshot
        fi
        [[ $(head -n 1 "$out/$role-$stage-snapshot.stdout") != "$(head -n 1 "$out/$role-$previous.stdout")" ]]
    done
done
record 0 a-no-backup root_guest a "test ! -e '$dropin.bak'"
payload=$(fixture_original_payload "$out/b-volatile-apply.stdout" "$dropin")
record 0 b-original-backup root_guest b "cmp '$payload' '$fixture/original.conf'"

record 0 a-reapply on_a 'dotm apply --json'
record 0 b-reapply root_guest b 'dotm __target --mode apply --json' < "$out/volatile.frame"
for role in a b; do
    verify_apply volatile "$out/$role-reapply.stdout" unchanged
    record 0 "$role-after-reapply" snapshot "$role"
    cmp "$out/$role-volatile-snapshot.stdout" "$out/$role-after-reapply.stdout"
done

on_a 'cat > hosts/lab.rb' <<'RUBY'
use_module "systemd/journald", extra_config: ["Compress=yes", "Storage=none"]
RUBY
record 2 invalid-build on_a 'dotm build --host lab'
grep -F 'extra_config cannot set managed directive' "$out/invalid-build.stderr"
for role in a b; do
    record 0 "$role-after-invalid" snapshot "$role"
    cmp "$out/$role-volatile-snapshot.stdout" "$out/$role-after-invalid.stdout"
done

on_a 'echo "# Withdraw builtin/journald" > hosts/lab.rb'
build_bundle withdrawal
for role in a b; do
    frame withdrawal
    record 0 "$role-withdrawal-plan" root_guest "$role" 'dotm __target --mode plan --json' < "$out/withdrawal.frame"
    decision=delete
    [[ $role != a ]] || decision=keep
    frame withdrawal "$out/$role-withdrawal-plan.stdout" "$decision"
    record 0 "$role-withdraw" root_guest "$role" 'dotm __target --mode apply --json' < "$out/withdrawal.frame"
    verify_apply withdrawal "$out/$role-withdraw.stdout" withdrawal
    record 0 "$role-after-withdraw" snapshot "$role"
    [[ $(head -n 1 "$out/$role-after-withdraw.stdout") == "$(head -n 1 "$out/$role-volatile-snapshot.stdout")" ]]
    record 0 "$role-restore" root_guest "$role" "bash -s -- '$role' '$dropin' '$fixture' '$payload'" <<'GUEST'
set -euo pipefail
role=$1
dropin=$2
fixture=$3
if [[ $role == a ]]; then
    grep -Fqx 'SplitMode=none' "$dropin"
    rm -- "$dropin"
else
    [[ ! -e $dropin ]]
    install -m 0644 "$4" "$dropin"
    cmp "$dropin" "$fixture/original.conf"
fi
systemd-analyze cat-config systemd/journald.conf > "$fixture/restored-effective.conf"
cmp "$fixture/original-effective.conf" "$fixture/restored-effective.conf"
systemctl restart systemd-journald.service
GUEST
    record 0 "$role-restored-journal" check_journal "$role" restored
done
record 0 b-target-only remote admin-b "$target_only"
printf 'Dual-VM journald verification complete. Evidence directory %s\n' "$out"
