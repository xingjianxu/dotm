#!/usr/bin/env bash
set -euo pipefail
umask 077

if [[ $# != 1 || ! -f $1/current/ssh_config ]]; then
    echo 'Usage: users-module.sh /data/dotm/runs/<fresh-dual-run>' >&2
    exit 2
fi
config=$1/current/ssh_config
out=$(mktemp -d "$1/users-module.XXXXXXXX")
printf 'Evidence directory %s\n' "$out"

password_hash=
invalid_hash=dotmu-fixture-invalid-crypt-hash
remote() { timeout 180 ssh -T -o BatchMode=yes -o ConnectTimeout=5 -F "$config" "$@"; }
root_guest() { remote "admin-$1" "sudo -n $2"; }
record() {
    local expected=$1 label=$2 actual=0 scan=0
    shift 2
    "$@" > "$out/$label.stdout" 2> "$out/$label.stderr" || actual=$?
    printf '%s\t%s\t%s\n' "$label" "$expected" "$actual" | tee -a "$out/status"
    if [[ -n $password_hash ]]; then
        grep -aFq -f <(printf '%s\n' "$password_hash" "$invalid_hash") \
            "$out/$label.stdout" "$out/$label.stderr" || scan=$?
        if (( scan != 1 )); then
            printf 'Password redaction check failed for %s\n' "$label" >&2
            return 1
        fi
    fi
    if [[ $actual != "$expected" ]]; then
        cat "$out/$label.stdout" "$out/$label.stderr" >&2
        return 1
    fi
}

workspace=$(remote a 'mktemp -d /var/tmp/dotm-users-module.XXXXXXXX')
on_a() { remote a "cd '$workspace' && $1"; }
dotm_target() {
    local role=$1 command=$2
    shift 2
    local host=
    [[ $role != b ]] || host='--host lab'
    on_a "/usr/bin/dotm $command $host $*"
}
target_only() {
    local found
    remote b "bash -s -- '$workspace'" <<'GUEST' || return
set -euo pipefail
if command -v git || findmnt -rn -t 9p,virtiofs || [[ -e $1 ]]; then
    exit 1
fi
status=0
settings=$(/usr/bin/dotm config get repo --json) || status=$?
test "$status" = 1
jq -e '.key == "repo" and .value == null and .exit_code == 1' <<< "$settings"
GUEST
    found=$(root_guest b "find /home /srv /root /opt /tmp /var/tmp \\( -name .git -o -path '*/hosts/lab.rb' -o -path '*/hosts/lab/host.rb' \\) -print -quit") || return
    [[ -z $found ]] || { printf 'Workspace found on B: %s\n' "$found" >&2; return 1; }
}

build_stage() {
    local stage=$1
    record 0 "$stage-build" on_a '/usr/bin/dotm build --json --host lab'
    digest=$(jq -er '.hosts[0].sha256 | select(test("^[a-f0-9]{64}$"))' "$out/$stage-build.stdout")
}
check_report() {
    local label=$1 expected=$2
    jq -e --arg sha "$digest" --argjson status "$expected" '
      .hosts | length == 1 and .[0].host == "lab" and
        .[0].bundle_sha256 == $sha and .[0].exit_code == $status
    ' "$out/$label.stdout" >/dev/null
}
json_target() {
    local expected=$1 label=$2 role=$3 command=$4
    shift 4
    record "$expected" "$label" dotm_target "$role" "$command" --bundle "$digest" --json "$@"
    check_report "$label" "$expected"
}
state_bundle() {
    local role=$1
    root_guest "$role" 'cat /var/lib/dotm/state/state.db' |
        python3 -c '
import os, sqlite3, sys
data = sys.stdin.buffer.read()
patterns = os.read(3, 8192).splitlines()
if not patterns or any(pattern in data for pattern in patterns):
    sys.exit("Password material found in SQLite or scan pattern is missing")
with sqlite3.connect(":memory:") as db:
    db.deserialize(data)
    result = db.execute(
        "SELECT host, bundle_sha256 FROM host_binding CROSS JOIN last_success"
    ).fetchone()
if result != ("lab", sys.argv[1]):
    sys.exit("SQLite last_success did not record the expected lab bundle")
print(*result)
' "$digest" 3< <(printf '%s\n' "$password_hash" "$invalid_hash")
}
apply_stage() {
    local role=$1 stage=$2
    json_target 0 "$role-$stage-apply" "$role" apply
    record 0 "$role-$stage-state" state_bundle "$role"
}

groups_append='groups: "dotmugrp3", remove_groups: "dotmugrp2"'
groups_exact='groups_mode: :exact, groups: ["dotmugrp3"]'
groups_empty='groups_mode: :exact, groups: []'
fish_shell='shell: "/usr/bin/fish", shell_on_withdrawal: "/usr/bin/bash",'
valid_password=
write_manifest() {
    local label=$1 groups=$2 lock=${3-} shell=${4-$fish_shell}
    local password=${5-$valid_password} extra=${6-}
    record 0 "$label-manifest" on_a 'cat > hosts/lab.rb' <<RUBY
packages "fish"
use_module "system/users", users: {
  "dotmunew" => {
    uid: 29101, primary_group: "dotmupri", home: "/srv/dotm-users/dotmunew",
    comment: "Dotm New User", groups: ["dotmugrp1", "dotmugrp2"], linger: true,
    $shell
    $password
    $lock
  },
  "dotmusvc" => {
    system: true, create_home: false, home: "/var/lib/dotmusvc",
    comment: "Dotm Service", shell: :nologin
  },
  "dotmuexist" => { comment: "Updated Exist", $groups }
}
for_user("dotmunew") do
  directory "~/.config", mode: 0o700
  file "~/.config/dotm-proof.txt", content: "users-ok\n", mode: 0o600
end
$extra
RUBY
}

group_membership() {
    remote "$1" "bash -s -- '$2'" <<'GUEST'
set -euo pipefail
primary=$(id -gn "$1")
id -Gn "$1" | tr ' ' '\n' | awk -v primary="$primary" '$0 != primary' | LC_ALL=C sort
GUEST
}
check_groups() {
    local role=$1 label=$2 user=$3
    shift 3
    record 0 "$role-$label-groups" group_membership "$role" "$user"
    if (( $# )); then
        cmp "$out/$role-$label-groups.stdout" <(printf '%s\n' "$@")
    else
        test ! -s "$out/$role-$label-groups.stdout"
    fi
}
shadow_digest() {
    root_guest "$1" 'bash -s' <<'GUEST'
set -euo pipefail
awk -F: '$1=="dotmunew" {printf "%s", $2; count++} END {exit count!=1}' /etc/shadow | sha256sum
GUEST
}
check_shadow() {
    local role=$1 label=$2 prefix=${3-}
    record 0 "$role-$label-shadow" shadow_digest "$role"
    cmp "$out/$role-$label-shadow.stdout" <(printf '%s%s' "$prefix" "$password_hash" | sha256sum)
}
check_new_account() {
    root_guest "$1" "bash -s -- '$2'" <<'GUEST'
set -euo pipefail
entry=$(getent passwd dotmunew)
IFS=: read -r name _ uid gid comment home shell <<< "$entry"
primary=$(getent group dotmupri | cut -d: -f3)
[[ $name == dotmunew && $uid == 29101 && -n $primary && $gid == "$primary" ]]
[[ $comment == 'Dotm New User' && $home == /srv/dotm-users/dotmunew && $shell == "$1" ]]
proof=$home/.config/dotm-proof.txt
cmp "$proof" <(printf 'users-ok\n')
[[ $(stat -c '%u:%g:%a' "$proof") == "$uid:$gid:600" ]]
printf '%s\n' "$entry"
id dotmunew
stat -c '%n %u:%g:%a' "$proof"
for _ in {1..30}; do
    if [[ $(loginctl show-user dotmunew --property=Linger --value 2>/dev/null) == yes ]]; then
        loginctl show-user dotmunew --property=Linger
        exit 0
    fi
    sleep 0.2
done
echo 'Expected Linger=yes for dotmunew' >&2
exit 1
GUEST
}
fingerprint_state() {
    root_guest "$1" 'sha256sum /etc/passwd /etc/group /etc/shadow /var/lib/dotm/state/state.db'
}

record 0 b-target-before target_only
for role in a b; do
    record 0 "$role-version" remote "$role" 'sha256sum /usr/bin/dotm && pacman -Q dotm shadow systemd && uname -r && ! findmnt -rn -t 9p,virtiofs'
    record 0 "$role-runner-before" remote "$role" 'id -u | grep -Ex "[1-9][0-9]*" && getent passwd runner'
    record 0 "$role-clean-baseline" root_guest "$role" 'bash -s' <<'GUEST'
set -euo pipefail
for name in dotmunew dotmusvc dotmuexist 29101 29102; do
    if getent passwd "$name"; then exit 1; fi
done
for group in dotmugrp1 dotmugrp2 dotmugrp3 dotmupri dotmu_missing; do
    if getent group "$group"; then exit 1; fi
done
test ! -e /srv/dotm-users && test ! -L /srv/dotm-users
test ! -e /var/lib/dotmusvc && test ! -L /var/lib/dotmusvc
grep -Fx /usr/bin/bash /etc/shells
test -x /usr/bin/bash && test -x /usr/bin/nologin
GUEST
done
diff <(head -n 1 "$out/a-version.stdout") <(head -n 1 "$out/b-version.stdout")
record 0 a-workspace on_a 'mkdir hosts'
record 0 a-initiator on_a 'ruby --disable-gems -rerb -e "puts RUBY_VERSION" && /usr/bin/openssl version'
record 0 a-to-b on_a 'ssh -T -o BatchMode=yes -o ConnectTimeout=5 lab cat /proc/sys/kernel/hostname'
grep -Fxq dotm-target "$out/a-to-b.stdout"

for role in a b; do
    record 0 "$role-binding" root_guest "$role" '/usr/bin/dotm config set host lab'
    record 0 "$role-binding-check" remote "$role" '/usr/bin/dotm config get host --json | jq -e ".value == \"lab\""'
    record 0 "$role-fixture" root_guest "$role" 'bash -s' <<'GUEST'
set -euo pipefail
for group in dotmugrp1 dotmugrp2 dotmugrp3 dotmupri; do
    groupadd "$group"
    getent group "$group"
done
install -d -m 0755 /srv/dotm-users
useradd --no-create-home --uid 29102 --comment 'Old Name' \
    --groups dotmugrp1,dotmugrp2 --shell /usr/bin/bash dotmuexist
getent passwd dotmuexist
id dotmuexist
awk -F: '$1=="dotmuexist" {if ($2 !~ /^!*[*]?$/) exit 1; found=1} END {if (!found) exit 1}' /etc/shadow
GUEST
done

password_hash=$(on_a "printf '%s\n' 'users-e2e-only' | /usr/bin/openssl passwd -6 -stdin")
[[ $password_hash == \$6\$* && $password_hash != *$'\n'* && $password_hash != *"'"* ]]
valid_password="password_hash: '$password_hash',"
write_manifest initial "$groups_append"
build_stage initial
initial_digest=$digest
archive=$(jq -er '.hosts[0].path' "$out/initial-build.stdout")
on_a "cat -- $(printf '%q' "$archive")" > "$out/initial.bundle"
[[ $(sha256sum < "$out/initial.bundle" | cut -d' ' -f1) == "$initial_digest" ]]

for role in a b; do
    json_target 0 "$role-initial-plan" "$role" plan
    jq -e '.hosts[0] |
      any(.accounts[]; .name == "dotmunew" and .create and
        (.creation.create_home == true) and
        any(.attributes[]; .attribute == "uid" and .after == 29101) and
        any(.attributes[]; .attribute == "password" and .before == "<redacted>" and
          .after == "<redacted>" and .needs_change)) and
      any(.accounts[]; .name == "dotmusvc" and .create and
        (.creation == {system: true, create_home: false})) and
      any(.deferred_resources[]; .account == "dotmunew") and
      any(.login_shells[]; .name == "dotmunew" and .operation == "set" and .after == "/usr/bin/fish")
    ' "$out/$role-initial-plan.stdout" >/dev/null
    record 0 "$role-initial-text-plan" dotm_target "$role" plan --bundle "$digest"
    grep -Fq '密码（创建后）: 更新（已脱敏）' "$out/$role-initial-text-plan.stdout"
    apply_stage "$role" initial
    jq -e '.hosts[0] |
      any(.accounts[]; .name == "dotmunew" and .creation_result == "completed" and
        .update_result == "completed" and .linger.result == "completed") and
      any(.accounts[]; .name == "dotmusvc" and .creation_result == "completed") and
      any(.accounts[]; .name == "dotmuexist" and .update_result == "completed") and
      any(.login_shells[]; .name == "dotmunew" and .result == "completed")
    ' "$out/$role-initial-apply.stdout" >/dev/null
    record 0 "$role-new-user" check_new_account "$role" /usr/bin/fish
    record 0 "$role-service-user" root_guest "$role" 'bash -s' <<'GUEST'
set -euo pipefail
entry=$(getent passwd dotmusvc)
IFS=: read -r _ _ uid _ comment home shell <<< "$entry"
uid_min=$(awk '$1=="UID_MIN" {print $2; exit}' /etc/login.defs)
(( uid > 0 && uid < ${uid_min:-1000} ))
[[ $comment == 'Dotm Service' && $home == /var/lib/dotmusvc && $shell == /usr/bin/nologin ]]
test ! -e "$home" && test ! -L "$home"
printf '%s\n' "$entry"
GUEST
    record 0 "$role-existing-comment" remote "$role" 'getent passwd dotmuexist | cut -d: -f5 | grep -Fx "Updated Exist"'
    check_groups "$role" initial dotmuexist dotmugrp1 dotmugrp3
    check_groups "$role" initial-new dotmunew dotmugrp1 dotmugrp2
    check_shadow "$role" initial
done

for role in a b; do
    json_target 0 "$role-idempotent-plan" "$role" plan
    jq -e '.hosts[0] |
      (.accounts | length == 3) and
      all(.accounts[]; .create == false and
        all(.attributes[]?; .needs_change == false) and
        (.linger == null or .linger.before == .linger.after)) and
      any(.login_shells[]; .name == "dotmunew" and .operation == "unchanged") and
      any(.changes[]; .path == "/srv/dotm-users/dotmunew/.config/dotm-proof.txt" and .change == "unchanged")
    ' "$out/$role-idempotent-plan.stdout" >/dev/null
    apply_stage "$role" idempotent
    jq -e 'all(.hosts[0].accounts[]; .creation_result == null and .update_result == null)' \
        "$out/$role-idempotent-apply.stdout" >/dev/null
    record 0 "$role-drift" root_guest "$role" 'bash -s' <<'GUEST'
set -euo pipefail
usermod -c 'Drifted' dotmuexist
gpasswd -a dotmuexist dotmugrp2
GUEST
    json_target 0 "$role-drift-plan" "$role" plan
    jq -e '.hosts[0].accounts[] | select(.name == "dotmuexist") |
      any(.attributes[]; .attribute == "comment" and .needs_change and
        .before == "Drifted" and .after == "Updated Exist") and
      any(.attributes[]; .attribute == "groups" and .needs_change and
        .before == ["dotmugrp1", "dotmugrp2", "dotmugrp3"] and
        .after == ["dotmugrp1", "dotmugrp3"])
    ' "$out/$role-drift-plan.stdout" >/dev/null
    apply_stage "$role" repair
    record 0 "$role-repaired-comment" remote "$role" 'getent passwd dotmuexist | cut -d: -f5 | grep -Fx "Updated Exist"'
    check_groups "$role" repaired dotmuexist dotmugrp1 dotmugrp3
done

write_manifest exact "$groups_exact"
build_stage exact
for role in a b; do
    apply_stage "$role" exact
    check_groups "$role" exact dotmuexist dotmugrp3
done
write_manifest exact-empty "$groups_empty"
build_stage exact-empty
for role in a b; do
    apply_stage "$role" exact-empty
    check_groups "$role" exact-empty dotmuexist
done

write_manifest lock "$groups_empty" 'locked: true,'
build_stage lock
for role in a b; do
    json_target 0 "$role-lock-plan" "$role" plan
    jq -e '.hosts[0].accounts[] | select(.name == "dotmunew") |
      any(.attributes[]; .attribute == "locked" and .needs_change and .before == false and .after == true)
    ' "$out/$role-lock-plan.stdout" >/dev/null
    record 0 "$role-lock-text-apply" dotm_target "$role" apply --bundle "$digest"
    grep -Fq '账号 dotmunew: 已更新' "$out/$role-lock-text-apply.stdout"
    grep -Fq 'locked: false → true' "$out/$role-lock-text-apply.stdout"
    record 0 "$role-lock-state" state_bundle "$role"
    check_shadow "$role" locked '!'
done
write_manifest unlock "$groups_empty" 'locked: false,'
build_stage unlock
for role in a b; do
    apply_stage "$role" unlock
    check_shadow "$role" unlocked
    record 0 "$role-before-rejections" fingerprint_state "$role"
done

write_manifest shadow-privilege "$groups_empty" 'locked: false,' "$fish_shell" ''
build_stage shadow-privilege
restart_sockets() {
    for role in a b; do
        root_guest "$role" 'systemctl start dotm.socket' || true
    done
}
trap restart_sockets EXIT
for role in a b; do
    root_guest "$role" 'systemctl stop dotm.socket'
    json_target 3 "$role-unprivileged-plan" "$role" plan
    jq -e '.hosts[0] | .status == "incomplete" and
      any(.incomplete_reasons[]; .message | contains("cannot read /etc/shadow"))
    ' "$out/$role-unprivileged-plan.stdout" >/dev/null
    root_guest "$role" 'systemctl start dotm.socket'
done
trap - EXIT

reject_stage() {
    local stage=$1 diagnostic=$2 role command
    build_stage "$stage"
    for role in a b; do
        for command in plan apply; do
            json_target 4 "$role-$stage-$command" "$role" "$command"
            grep -Fq -- "$diagnostic" "$out/$role-$stage-$command.stdout" "$out/$role-$stage-$command.stderr"
        done
    done
}
write_manifest no-password "$groups_empty" '' "$fish_shell" "$valid_password" 'account "dotmuexist", locked: false'
reject_stage no-password 'cannot unlock an account without a usable password hash'
write_manifest uid-conflict "$groups_empty" '' "$fish_shell" "$valid_password" 'account "dotmuexist", uid: 29101'
reject_stage uid-conflict 'UID 29101 is already used'
write_manifest missing-group 'groups: "dotmu_missing"'
reject_stage missing-group 'missing supplementary groups in /etc/group: ["dotmu_missing"]'
write_manifest nologin-conflict "$groups_empty" '' "$fish_shell" "$valid_password" 'account "dotmunew", nologin: true'
reject_stage nologin-conflict 'nologin conflicts with a declared login_shell'
write_manifest protected-root "$groups_empty" '' "$fish_shell" "$valid_password" 'account "root", uid: 29103'
record 2 protected-root-build on_a '/usr/bin/dotm build --host lab'
grep -Fq 'account uid cannot be set for root' "$out/protected-root-build.stderr"
write_manifest invalid-hash "$groups_empty" '' "$fish_shell" "password_hash: '$invalid_hash',"
record 2 invalid-hash-build on_a '/usr/bin/dotm build --host lab'
grep -Fq 'account password_hash must be a valid crypt(3) password hash' "$out/invalid-hash-build.stderr"
write_manifest legacy-secret-field "$groups_empty" '' "$fish_shell" 'password_hash_secret: "@/secrets/dotmunew.passwd.age",'
record 2 legacy-secret-field-build on_a '/usr/bin/dotm build --host lab'
grep -Fq 'unknown keys [:password_hash_secret]' "$out/legacy-secret-field-build.stderr"
write_manifest secret-password "$groups_empty" '' "$fish_shell" "$valid_password" 'account "dotmunew", password_hash: secret("@/secrets/dotmunew.passwd.age")'
record 2 secret-password-build on_a '/usr/bin/dotm build --host lab'
grep -Fq 'account password_hash must be a valid crypt(3) password hash' "$out/secret-password-build.stderr"

zstd -qdc "$out/initial.bundle" | python3 -c '
import hashlib, io, json, sys, tarfile
bad = sys.argv[1].encode()
bad_digest = hashlib.sha256(bad).hexdigest()
old_digest = None
with tarfile.open(fileobj=sys.stdin.buffer, mode="r|") as source, \
     tarfile.open(fileobj=sys.stdout.buffer, mode="w|", format=tarfile.USTAR_FORMAT) as target:
    for entry in source:
        data = source.extractfile(entry).read()
        if entry.name == "manifest.json":
            manifest = json.loads(data)
            for decl in manifest["declarations"]:
                if decl["kind"] == "ensure_user" and decl["arguments"] == ["dotmunew"]:
                    old_digest = decl["content"]["blob"]
                    decl["content"]["blob"] = bad_digest
            data = json.dumps(manifest).encode()
            entry.size = len(data)
        elif old_digest and entry.name == f"blobs/{old_digest}":
            entry.name = f"blobs/{bad_digest}"
            data = bad
            entry.size = len(data)
        target.addfile(entry, io.BytesIO(data))
' "$invalid_hash" | zstd -q -o "$out/invalid-hash.bundle"
python3 - "$out/invalid-hash.bundle" > "$out/invalid-hash.frame" <<'PYTHON'
import hashlib, json, sys
from pathlib import Path
data = Path(sys.argv[1]).read_bytes()
header = dict(frame_version=1, expect_sha256=hashlib.sha256(data).hexdigest(),
              bundle_size=len(data), delete_decisions=[])
sys.stdout.buffer.write(json.dumps(header).encode() + b"\n" + data)
PYTHON
for role in a b; do
    for command in plan apply; do
        record 4 "$role-invalid-hash-$command" root_guest "$role" \
            "/usr/bin/dotm __target --mode $command --json" < "$out/invalid-hash.frame"
        grep -Fq 'invalid crypt(3) password hash' "$out/$role-invalid-hash-$command.stderr"
    done
done

zstd -qdc "$out/initial.bundle" | python3 -c '
import io, json, sys, tarfile
with tarfile.open(fileobj=sys.stdin.buffer, mode="r|") as source, \
     tarfile.open(fileobj=sys.stdout.buffer, mode="w|", format=tarfile.USTAR_FORMAT) as target:
    for entry in source:
        data = source.extractfile(entry).read()
        if entry.name == "manifest.json":
            manifest = json.loads(data)
            manifest["required_capabilities"].remove("account_attributes")
            data = json.dumps(manifest).encode()
            entry.size = len(data)
        target.addfile(entry, io.BytesIO(data))
' | zstd -q -o "$out/missing-capability.bundle"
python3 - "$out/missing-capability.bundle" > "$out/missing-capability.frame" <<'PYTHON'
import hashlib, json, sys
from pathlib import Path
data = Path(sys.argv[1]).read_bytes()
header = dict(frame_version=1, expect_sha256=hashlib.sha256(data).hexdigest(),
              bundle_size=len(data), delete_decisions=[])
sys.stdout.buffer.write(json.dumps(header).encode() + b"\n" + data)
PYTHON
for role in a b; do
    for command in plan apply; do
        record 4 "$role-missing-capability-$command" root_guest "$role" \
            "/usr/bin/dotm __target --mode $command --json" < "$out/missing-capability.frame"
        grep -Fq 'inconsistent manifest capabilities' "$out/$role-missing-capability-$command.stderr"
    done
    record 0 "$role-after-rejections" fingerprint_state "$role"
    cmp "$out/$role-before-rejections.stdout" "$out/$role-after-rejections.stdout"
    check_shadow "$role" after-rejections
done

write_manifest withdraw "$groups_empty" 'locked: false,' ''
build_stage withdraw
for role in a b; do
    json_target 0 "$role-withdraw-plan" "$role" plan
    jq -e 'any(.hosts[0].login_shells[]; .name == "dotmunew" and
      .operation == "restore" and .before == "/usr/bin/fish" and .after == "/usr/bin/bash")
    ' "$out/$role-withdraw-plan.stdout" >/dev/null
    apply_stage "$role" withdraw
    record 0 "$role-withdrawn-user" check_new_account "$role" /usr/bin/bash
    check_groups "$role" withdrawn-new dotmunew dotmugrp1 dotmugrp2
    check_shadow "$role" withdrawn
    record 0 "$role-runner-after" remote "$role" 'id -u | grep -Ex "[1-9][0-9]*" && getent passwd runner'
    cmp "$out/$role-runner-before.stdout" "$out/$role-runner-after.stdout"
    record 0 "$role-binary-after" remote "$role" 'sha256sum /usr/bin/dotm && ! findmnt -rn -t 9p,virtiofs'
    cmp <(head -n 1 "$out/$role-version.stdout") "$out/$role-binary-after.stdout"
done
record 0 b-target-after target_only
printf 'system/users acceptance passed on both Arch guests. Evidence directory %s\n' "$out"
