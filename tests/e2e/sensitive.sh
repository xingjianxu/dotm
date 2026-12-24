#!/usr/bin/env bash
set -euo pipefail
umask 077

[[ $# == 1 && -f $1/current/ssh_config ]] || {
    echo 'Usage: sensitive.sh /data/dotm/runs/<dual-run>' >&2
    exit 2
}
run=$1
out=$(mktemp -d "$run/sensitive.XXXXXXXX")
tag=${out##*/}
config=$run/current/ssh_config
remote() { ssh -T -F "$config" "$@"; }
source "$(dirname "$0")/age-fixture.sh"
repo=$(remote a 'mktemp -d /var/tmp/dotm-sensitive.XXXXXXXX')
on_a() { remote a "cd '$repo' && $1"; }
without_socket() {
    remote admin-a "sudo -n setpriv --reuid runner --regid runner --clear-groups \
        env HOME=/home/runner bash -c $(printf '%q' "cd '$repo' && $1")"
}
on_b() { remote admin-b "$@"; }
record() {
    local expected=$1 label=$2 code=0
    shift 2
    { printf '%s' "$label"; printf '\t%q' "$@"; printf '\n'; } >> "$out/commands"
    "$@" > "$out/$label.stdout" 2> "$out/$label.stderr" || code=$?
    printf '%s\t%s\t%s\n' "$label" "$expected" "$code" >> "$out/status"
    if [[ $code != "$expected" ]]; then
        printf '%s expected %s, got %s. Evidence at %s\n' "$label" "$expected" "$code" "$out" >&2
        cat "$out/$label.stderr" >&2
        exit 1
    fi
}

printf 'Evidence directory %s\n' "$out"
home=$(on_b "getent passwd alice | cut -d: -f6")
[[ $home == /srv/home/alice ]]
base=/var/tmp/$tag
user_path=$home/$tag
source_home=$(remote a "getent passwd alice | cut -d: -f6")
[[ $source_home == /home/alice ]]
source_dir=$source_home/$tag
role='! command -v git && ! findmnt -rn -t 9p,virtiofs'
record 0 target-before on_b "$role && sha256sum /usr/bin/dotm && pacman -Q dotm"
record 0 initiator on_a 'sha256sum /usr/bin/dotm; pacman -Q dotm; ruby --disable-gems -rerb -e "puts RUBY_VERSION"'
record 0 fixture-b on_b "sudo -n bash -s -- '$base' '$user_path'" <<'BASH'
set -euo pipefail
umask 077
base=$1 user_path=$2
mkdir -m 0700 -p "$base" "$user_path"
chown alice:alice "$user_path"
printf 'private-retired-whole-20\0\376\n' > "$base/whole"
printf 'already-present-backup\n' > "$base/whole.bak"
printf 'private-retired-rendered-20\n' > "$user_path/rendered"
BASH
record 0 import-source remote admin-a "sudo -n bash -s -- '$source_dir'" <<'BASH'
set -euo pipefail
install -d -m 0700 -o alice -g alice "$1"
printf 'private-origin-import-20\0\375\n' > "$1/import"
chmod 000 "$1/import"
BASH
record 0 age-fixture seed_age_fixture "$repo" a b
record 0 fixture-a on_a "bash -s -- '$base' '${tag}'" <<'BASH'
set -euo pipefail
base=$1 tag=$2
mkdir -m 0700 private
mkdir -p hosts/lab
cat > hosts/lab.rb <<RUBY
file '$base/whole', content: secret('@/secrets/whole.age'), mode: 0o600
for_user 'alice' do
  file '~/$tag/rendered', content: template('rendered.erb'), mode: 0o600
end
for_user('runner') { file '~/$tag-fallback', content: secret('@/secrets/fallback.age'), mode: 0o600 }
RUBY
cat > hosts/lab/rendered.erb <<'ERB'
user=<%= secret('@/secrets/userpart.age') %>
host=<%= secret('@/secrets/hostpart.age') %>
ERB
printf 'private-whole-20\0\377\n' | dotm secret encrypt secrets/whole.age
printf 'private-user-20' | dotm secret encrypt secrets/userpart.age
printf 'private-host-20' | dotm secret encrypt secrets/hostpart.age
printf 'private-fallback-20' | dotm secret encrypt secrets/fallback.age
printf 'private-disjoint-host-20' | dotm secret encrypt secrets/lone-host.age
printf 'private-disjoint-user-20' | dotm secret encrypt secrets/lone-user.age
BASH
record 0 plan on_a 'dotm plan --host lab --json'
python3 - "$out/plan.stdout" "$base/whole" "$user_path/rendered" <<'PY'
import json, sys
result = json.load(open(sys.argv[1]))['hosts'][0]
assert result['exit_code'] == 0, result
changes = {item['path']: item for item in result['changes']}
for path in sys.argv[2:]:
    assert changes[path]['encrypted_backup'] is True, changes[path]
    change = next(d for d in changes[path]['diff'] if d['attribute'] == 'content')
    assert change == {'attribute': 'content', 'before': 'redacted', 'after': 'redacted'}, change
assert all(changes[path]['backup_path'].startswith('/var/lib/dotm/originals/') for path in sys.argv[2:])
PY
state_hash() { on_b 'sudo -n sha256sum /var/lib/dotm/state/state.db'; }
key=/etc/dotm/.current/age.txt
record 0 state-before state_hash
record 0 missing-key on_b "sudo -n mv '$key' '$key.away'"
record 3 plan-no-key on_a 'dotm plan --host lab --json'
record 3 apply-no-key on_a 'dotm apply --host lab --json'
record 0 state-no-key state_hash
cmp "$out/state-before.stdout" "$out/state-no-key.stdout"
record 0 linked-key on_b "sudo -n ln -s '$key.away' '$key'"
record 3 plan-linked-key on_a 'dotm plan --host lab --json'
record 0 restore-key on_b "sudo -n rm '$key' && sudo -n mv '$key.away' '$key'"
record 0 apply on_a 'dotm apply --host lab --json'
payload_for() {
    python3 - "$1" "$2" <<'PY_PAYLOAD'
import json, sys
host, = json.load(open(sys.argv[1]))["hosts"]
print(next(item["actual_backup_path"] for item in host["changes"] if item["path"] == sys.argv[2]))
PY_PAYLOAD
}
whole_backup=$(payload_for "$out/apply.stdout" "$base/whole")
rendered_backup=$(payload_for "$out/apply.stdout" "$user_path/rendered")
record 0 bytes-and-backup on_b "sudo -n bash -s -- '$base' '$user_path' '$whole_backup' '$rendered_backup'" <<'BASH'
set -euo pipefail
base=$1 user_path=$2 whole_backup=$3 rendered_backup=$4
cmp "$base/whole" <(printf 'private-whole-20\0\377\n')
runner_home=$(getent passwd runner | cut -d: -f6)
cmp "$runner_home/${base##*/}-fallback" <(printf 'private-fallback-20')
cmp "$user_path/rendered" <(printf 'user=private-user-20\nhost=private-host-20\n')
cmp "$base/whole.bak" <(printf 'already-present-backup\n')
cmp <(dotm secret decrypt "$whole_backup") <(printf 'private-retired-whole-20\0\376\n')
cmp <(dotm secret decrypt "$rendered_backup") <(printf 'private-retired-rendered-20\n')
[[ $(stat -c '%a' "$whole_backup") == 600 ]]
[[ $(stat -c '%U:%a' "$user_path/rendered") == alice:600 ]]
sqlite3 /var/lib/dotm/state/state.db \
  "SELECT count(*) FROM managed_resource_declarations WHERE json_extract(attributes,'$.sensitive')=1 AND json_extract(attributes,'$.content_sha256') IS NULL AND path IN ('$base/whole','$user_path/rendered');" | grep -qx 2
if grep -qaF 'private-' /var/lib/dotm/state/state.db; then exit 1; fi
BASH
record 0 replay on_a 'dotm apply --host lab --json'
python3 - "$out/replay.stdout" <<'PY_REPLAY'
import json, sys
host, = json.load(open(sys.argv[1]))["hosts"]
assert all("actual_backup_path" not in item for item in host["changes"])
PY_REPLAY

# Next, prove that clearing a sensitive declaration does not disclose its old bytes.
record 0 plain-successor on_a "cp hosts/lab.rb private/host-original; sed -i '/content: template/c\  file \"~/$tag/rendered\", content: \"ordinary\"' hosts/lab.rb"
record 0 redact-previous on_a 'dotm plan --host lab --json'
record 0 reset-configuration on_a 'cp private/host-original hosts/lab.rb'
record 0 disjoint-source on_b "sudo -n install -m 0600 /dev/null '$user_path/disjoint'; sudo -n bash -c \"printf original > '$user_path/disjoint'\""
on_a "cat >> hosts/lab.rb" <<RUBY
for_user('alice') { file '~/$tag/disjoint', content: concat(secret('@/secrets/lone-user.age'), secret('@/secrets/lone-host.age')) }
RUBY
record 0 shared-key-backup on_a 'dotm plan --host lab --json'
jq -e --arg path "$user_path/disjoint" '.hosts[0].changes[] | select(.path == $path) | .encrypted_backup == true' "$out/shared-key-backup.stdout"
record 0 remove-unmanaged-source on_b "sudo -n rm '$user_path/disjoint'"
record 0 disjoint-without-backup on_a 'dotm plan --host lab --json'
record 0 reset-after-disjoint on_a 'cp private/host-original hosts/lab.rb'

record 2 import-invalid-target on_a "dotm import '$source_dir/import' features/auth.txt --user alice --secret secrets/imported.age"
record 3 import-insufficient without_socket "dotm import '$source_dir/import' hosts/lab/auth.rb --user alice --secret secrets/imported.age"
grep -Fq 'dotm.socket' "$out/import-insufficient.stderr"
record 0 import-no-write on_a 'test ! -e features/auth.rb && test ! -e hosts/lab/auth.rb && test ! -e secrets/imported.age'
record 0 import on_a "dotm import '$source_dir/import' hosts/lab/auth.rb --user alice --secret secrets/imported.age"
record 0 check-import on_a 'bash -s' <<'BASH'
set -euo pipefail
grep -q 'content: secret' hosts/lab/auth.rb
ruby -c hosts/lab/auth.rb
test ! -e hosts/lab/import
for path in hosts/lab/auth.rb secrets/imported.age; do
    [[ $(stat -c '%U' "$path") == runner ]]
done
if grep -raqF 'private-origin-import-20' hosts; then exit 1; fi
test ! -e hosts/lab/imports.rb
cp hosts/lab/auth.rb private/import-before.rb
BASH
record 0 check-import-ciphertext remote admin-a "sudo -n bash -o pipefail -c 'dotm secret decrypt \"$repo/secrets/imported.age\" | sha256sum'"
[[ $(cut -d' ' -f1 "$out/check-import-ciphertext.stdout") == $(printf 'private-origin-import-20\0\375\n' | sha256sum | cut -d' ' -f1) ]]
record 0 import-reference on_a 'cat >> hosts/lab.rb' <<'RUBY'
path = 'hosts/lab/auth.rb'
instance_eval(File.read(path), path, 1)
RUBY
record 0 refresh-fixture remote admin-a "sudo -n bash -s -- '$source_dir'" <<'BASH'
set -euo pipefail
printf 'private-origin-refresh-20\0\374\n' > "$1/import"
BASH
record 0 import-refresh on_a "dotm import '~/$tag/import' hosts/lab/auth.rb --user alice --secret secrets/imported.age"
record 0 check-refresh on_a 'bash -s' <<'BASH'
set -euo pipefail
cmp hosts/lab/auth.rb private/import-before.rb
BASH
record 0 check-refresh-ciphertext remote admin-a "sudo -n bash -o pipefail -c 'dotm secret decrypt \"$repo/secrets/imported.age\" | sha256sum'"
[[ $(cut -d' ' -f1 "$out/check-refresh-ciphertext.stdout") == $(printf 'private-origin-refresh-20\0\374\n' | sha256sum | cut -d' ' -f1) ]]
record 0 rebuild on_a 'dotm build --json --host lab'
record 0 source-unchanged remote admin-a "sudo -n bash -s -- '$source_dir'" <<'BASH'
set -euo pipefail
[[ $(stat -c '%U:%a' "$1/import") == root:0 ]]
cmp "$1/import" <(printf 'private-origin-refresh-20\0\374\n')
BASH
record 0 target-before-deployment on_b "sudo -n test ! -e '$user_path/import'"
record 0 remove-import-source remote admin-a "sudo -n rm '$source_dir/import'"
record 0 import-plan on_a 'dotm plan --host lab --json'
record 0 import-apply on_a 'dotm apply --host lab --json'
python3 - "$out" "$user_path/import" <<'PYTHON'
import json
from pathlib import Path
import sys

out = Path(sys.argv[1])
built = json.loads((out / "rebuild.stdout").read_text())["hosts"][0]
for command in ("plan", "apply"):
    report, = json.loads((out / f"import-{command}.stdout").read_text())["hosts"]
    assert report["host"] == "lab" and report["bundle_sha256"] == built["sha256"], report
    change = next(item for item in report["changes"] if item["path"] == sys.argv[2])
    assert any(source["path"] == "hosts/lab/auth.rb"
               for source in change["sources"]["content"]), change
PYTHON
record 0 check-secret-deployed on_b "sudo -n bash -s -- '$user_path'" <<'BASH'
set -euo pipefail
stat -c '%n %U:%G:%a' "$1/import"
[[ $(stat -c '%U:%G:%a' "$1/import") == alice:alice:0 ]]
cmp "$1/import" <(printf 'private-origin-refresh-20\0\374\n')
BASH

# Restrict the private originals store so the encryption fails before publication.
record 0 failure-fixture on_b "sudo -n bash -s -- '$base'" <<'BASH'
set -euo pipefail
base=$1
store=/var/lib/dotm/originals
mkdir "$base/limited"
dd if=/dev/zero of="$base/limited/blocked" bs=1024 count=960 status=none
chmod 600 "$base/limited/blocked"
group=$(getent group dotm | cut -d: -f3)
cp -a "$store" "$base/originals-before"
used=$(du -sb "$base/originals-before" | cut -f1)
mount -t tmpfs -o "size=$((used + 512 * 1024)),mode=1770,gid=$group" tmpfs "$store"
cp -a "$base/originals-before/." "$store/"
BASH
on_a 'cat >> hosts/lab.rb' <<RUBY
file '$base/limited/blocked', content: secret('@/secrets/whole.age'), mode: 0o600
RUBY
last_success() { on_b "sudo -n sqlite3 /var/lib/dotm/state/state.db \"SELECT bundle_sha256 FROM apply_runs WHERE status='succeeded' ORDER BY id DESC LIMIT 1\""; }
record 0 before-failure last_success
record 1 backup-failure on_a 'dotm apply --host lab --json'
record 0 after-failure last_success
cmp "$out/before-failure.stdout" "$out/after-failure.stdout"
record 0 incomplete-backup on_b "sudo -n test \"\$(sudo -n stat -c %s '$base/limited/blocked')\" = 983040"
record 0 increase-space on_b 'sudo -n mount -o remount,size=4M /var/lib/dotm/originals'
record 0 retry on_a 'dotm apply --host lab --json'
recovered=$(payload_for "$out/retry.stdout" "$base/limited/blocked")
record 0 recovered-backup on_b "sudo -n bash -s -- '$recovered'" <<'BASH'
set -o pipefail
dotm secret decrypt "$1" | cmp - <(head -c 983040 /dev/zero)
BASH
# The file can be published before its completion transaction reports a failure.
# A later ordinary declaration must keep its preview redacted and preserve the first original state.
record 0 checkpoint-fixture on_b "sudo -n sqlite3 /var/lib/dotm/state/state.db \"CREATE TRIGGER i20_failure BEFORE INSERT ON apply_run_resources WHEN NEW.path='$base/unrecorded' BEGIN SELECT RAISE(ABORT,'sensitive completion checkpoint'); END;\""
on_a "cp hosts/lab.rb private/before-checkpoint && cat >> hosts/lab.rb" <<RUBY
file '$base/unrecorded', content: secret('@/secrets/whole.age'), mode: 0o600
RUBY
record 1 checkpoint-failure on_a 'dotm apply --host lab --json'
record 0 still-sensitive on_b "sudo -n bash -s -- '$base'" <<'BASH'
cmp "$1/unrecorded" <(printf 'private-whole-20\0\377\n')
BASH
record 0 checkpoint-release on_b "sudo -n sqlite3 /var/lib/dotm/state/state.db 'DROP TRIGGER i20_failure;'"
on_a "cp private/before-checkpoint hosts/lab.rb && cat >> hosts/lab.rb" <<RUBY
file '$base/unrecorded', content: 'ordinary-probe', mode: 0o600
RUBY
record 0 pending-redact on_a 'dotm plan --host lab --json'
python3 - "$out/pending-redact.stdout" "$base/unrecorded" <<'PY_CHECKPOINT'
import json, sys
result = json.load(open(sys.argv[1]))['hosts'][0]
change = next(item for item in result['changes'] if item['path'] == sys.argv[2])
assert next(diff for diff in change['diff'] if diff['attribute'] == 'content')['before'] == 'redacted', change
PY_CHECKPOINT
record 0 pending-redact-apply on_a 'dotm apply --host lab --json'
python3 - "$out/pending-redact-apply.stdout" "$base/unrecorded" <<'PY_RECOVERED'
import json, sys
host, = json.load(open(sys.argv[1]))["hosts"]
entry = next(change for change in host["changes"] if change["path"] == sys.argv[2])
assert "actual_backup_path" not in entry, entry
PY_RECOVERED
record 0 pending-original-state on_b "sudo -n sqlite3 /var/lib/dotm/state/state.db \"SELECT kind FROM file_originals WHERE path='$base/unrecorded' AND status='active'\""
grep -Fxq missing "$out/pending-original-state.stdout"
record 0 target-after on_b "$role && sha256sum /usr/bin/dotm"
if grep -qaE 'private-(whole|user|host|retired|origin|disjoint|fallback)-' "$out"/*.stdout "$out"/*.stderr; then
    echo 'Sensitive content appeared in the command output' >&2
    exit 1
fi
printf 'Sensitive target acceptance passed. Both guests remain running.\n'
