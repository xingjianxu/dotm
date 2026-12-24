#!/usr/bin/env bash
set -Eeuo pipefail

if [[ $# != 4 ]]; then
    echo 'Usage: milestone.sh <fresh-dual-run-id> <fresh-A-only-run-id> <Arch-package> <product-commit>' >&2
    exit 2
fi

dual=$1
standalone=$2
package=$(realpath -e -- "$3")
root=$(cd -- "$(dirname -- "$0")/../.." && pwd)
product=$(git -C "$root" rev-parse --verify --end-of-options "$4^{commit}")
lab=$root/scripts/kvm/lab.sh
for id in "$dual" "$standalone"; do
    [[ $id =~ ^[a-z0-9][a-z0-9-]{0,23}$ ]]
    [[ -f /data/dotm/runs/$id/current/ready.json ]]
done
[[ $dual != "$standalone" && -f $package ]]
umask 077
run=/data/dotm/runs/$dual
solo=/data/dotm/runs/$standalone
out=$(mktemp -d "$run/milestone.XXXXXXXX")
trap 'echo "Milestone stopped at line $LINENO. Records in $out" >&2' ERR
printf 'Milestone records at %s\n' "$out"

db=/var/lib/dotm/state/state.db
preset=/etc/dotm/.current/config.toml
relative=.config/dotm-demo/config
guest_package=/var/tmp/dotm-milestone.pkg.tar.zst
fixture=$root/tests/e2e/milestone
erb=features/demo/config.erb
log_marker='dotm milestone demo evaluated'

# Use the generated SSH identities. The workspace and tests that mutate it live only on A.
ssh_guest() { ssh -T -F "$1/current/ssh_config" "${@:2}"; }
dual_a() { ssh_guest "$run" a "$@"; }
guest_admin() {
    local directory=$run role=$1 quoted
    if [[ $role == standalone ]]; then directory=$solo; role=a; fi
    printf -v quoted '%q' "$2"
    ssh_guest "$directory" "admin-$role" "sudo -n bash -c $quoted"
}
root_a() { guest_admin a "cd '$work_a' && $1"; }
root_standalone() { guest_admin standalone "cd '$work_solo' && $1"; }
on_a() { dual_a "cd '$work_a' && $1"; }
sql() { guest_admin "$1" "sqlite3 -readonly -batch '$db' \"$2\""; }
binding() { sql "$1" 'SELECT host FROM host_binding'; }
successful() { sql "$1" 'SELECT bundle_sha256 FROM last_success'; }
stamp() { guest_admin "$1" "stat -c '%i %y' -- '$2'"; }

step() {
    local name=$1 expected=$2 status=0
    shift 2
    {
        printf '%s\t' "$name"
        printf '%q ' "$@"
        printf '\n'
    } >> "$out/commands.tsv"
    "$@" > "$out/$name.stdout" 2> "$out/$name.stderr" || status=$?
    printf '%s\t%s\t%s\n' "$name" "$status" "$expected" >> "$out/exits.tsv"
    if [[ $status != "$expected" ]]; then
        cat "$out/$name.stdout" "$out/$name.stderr" >&2
        printf '%s exited %s, expected %s\n' "$name" "$status" "$expected" >&2
        return 1
    fi
}

json() {
    python3 -c '
import json, sys
value = json.load(sys.stdin)
for key in sys.argv[1].split("."):
    value = value[int(key)] if isinstance(value, list) else value[key]
print(json.dumps(value, ensure_ascii=False) if isinstance(value, (dict, list)) else value)
' "$2" < "$out/$1.stdout"
}
host_value() { json "$1" "hosts.0.$2"; }
change_value() {
    python3 -c '
import json, sys
changes = json.load(sys.stdin)["hosts"][0]["changes"]
change, = (item for item in changes if item["path"] == sys.argv[1])
value = change[sys.argv[2]]
print(json.dumps(value, ensure_ascii=False) if isinstance(value, (dict, list)) else value)
' "$2" "${3:-change}" < "$out/$1.stdout"
}
snapshot() {
    guest_admin "$1" "getent passwd alice; sha256sum '$db'; stat -c '%n %u %g %a %i %y' '$db';
        for path in '${2%/*}' '$2' '$preset'; do
            if [[ -e \$path ]]; then
                stat -c '%n %u %g %a %i %y' \"\$path\"
                if [[ -f \$path ]]; then sha256sum \"\$path\"; fi
            else printf '%s absent\n' \"\$path\"; fi
        done"
    binding "$1"
    sql "$1" 'SELECT count(*) FROM apply_runs; SELECT count(*) FROM managed_resources'
    successful "$1"
}
expect_file() {
    local name=$1 role=$2 path=$3 greeting=$4
    step "$name" 0 guest_admin "$role" "cat '$path'"
    printf 'host=lab\nuser=alice\ngreeting=%s\n' "$greeting" | diff - "$out/$name.stdout"
    step "$name-owner" 0 guest_admin "$role" "stat -c '%u:%a' '$path'; id -u alice; stat -c '%u:%a' '${path%/*}'"
    local uid
    uid=$(sed -n '2p' "$out/$name-owner.stdout")
    [[ $uid =~ ^[1-9][0-9]*$ ]]
    printf '%s:600\n%s\n%s:700\n' "$uid" "$uid" "$uid" | diff - "$out/$name-owner.stdout"
}
verify_clean() {
    guest_admin "$1" "test ! -e '$preset' && test ! -e '${2%/*}'"
    [[ -z $(binding "$1") && -z $(successful "$1") ]]
    [[ $(sql "$1" 'SELECT count(*) FROM apply_runs; SELECT count(*) FROM managed_resources') == $'0\n0' ]]
}
cache_stamp() { dual_a "stat -c '%i %y' -- '$1'"; }

printf '%s\n' "$product" > "$out/product-commit"
git -C "$root" rev-parse HEAD > "$out/fixture-commit"
git -C "$root" status --porcelain > "$out/worktree-before"
(cd "$fixture" && sha256sum hosts/lab/host.rb features/demo/feature.rb features/demo/config.erb) > "$out/fixture.sha256"
sha256sum "$package" > "$out/arch-package.sha256"
archive_sha=$(cut -d ' ' -f1 "$out/arch-package.sha256")

# Refuse to run against the wrong machine set or an already-used overlay.
python3 - "$run/run.json" "$solo/run.json" <<'PYTHON'
import json
import sys

for path, expected in zip(sys.argv[1:], [["a", "b"], ["a"]], strict=True):
    with open(path) as file:
        assert sorted(json.load(file)["roles"]) == expected, path
PYTHON
step dual-role-before 0 "$lab" test "$dual"
step standalone-role-before 0 "$lab" test "$standalone"
for role in a b standalone; do
    step "$role-no-existing-package" 1 guest_admin "$role" 'pacman -Q dotm'
    step "$role-install" 0 guest_admin "$role" "cat > '$guest_package';
        [[ \$(sha256sum '$guest_package' | cut -d ' ' -f1) == '$archive_sha' ]] &&
        pacman -U --noconfirm '$guest_package'" < "$package"
    step "$role-version" 0 guest_admin "$role" "pacman -Q dotm; dotm --version; sha256sum /usr/bin/dotm '$guest_package'"
done
cmp "$out/a-version.stdout" "$out/b-version.stdout"
cmp "$out/a-version.stdout" "$out/standalone-version.stdout"
work_a=$(dual_a 'mktemp -d /var/tmp/dotm-milestone.XXXXXXXX')
work_solo=$(ssh_guest "$solo" a 'mktemp -d /var/tmp/dotm-milestone.XXXXXXXX')
tar -C "$fixture" -cf "$out/demo.tar" hosts features
step a-fixture 0 dual_a "tar -xf - -C '$work_a'" < "$out/demo.tar"
step standalone-fixture 0 ssh_guest "$solo" a "tar -xf - -C '$work_solo'" < "$out/demo.tar"
step b-workspace-absent-before 0 guest_admin b "test ! -e '$work_a' && test ! -e '$work_solo'"
home_a=$(guest_admin a 'getent passwd alice | cut -d: -f6')
home_b=$(guest_admin b 'getent passwd alice | cut -d: -f6')
home_solo=$(guest_admin standalone 'getent passwd alice | cut -d: -f6')
[[ $home_a == /home/alice && $home_b == /srv/home/alice && $home_solo == "$home_a" ]]
file_a=$home_a/$relative
file_b=$home_b/$relative
verify_clean a "$file_a"
verify_clean b "$file_b"
verify_clean standalone "$file_a"
snapshot a "$file_a" > "$out/a-initial"
snapshot b "$file_b" > "$out/b-initial"
snapshot standalone "$file_a" > "$out/standalone-initial"

# 1. Build with the default cache as the initiating user.
runner_home=$(dual_a 'getent passwd runner | cut -d: -f6')
step build 0 on_a 'unset XDG_CACHE_HOME; dotm build --json --host lab'
bundle=$(host_value build path)
sha=$(host_value build sha256)
fingerprint=$(host_value build workspace_fingerprint)
[[ $sha =~ ^[a-f0-9]{64}$ && $fingerprint =~ ^[a-f0-9]{64}$ ]]
[[ $bundle == "$runner_home/.cache/dotm/bundles/$sha.tar.zst" ]]
grep -Fx "$log_marker" "$out/build.stderr"
step build-bytes 0 dual_a "cat '$bundle'"
[[ $(sha256sum "$out/build-bytes.stdout" | cut -d ' ' -f1) == "$sha" ]]
step cache-index 0 dual_a "cat '$runner_home/.cache/dotm/bundles/index.json'"
python3 - "$out/cache-index.stdout" "$sha" "$fingerprint" <<'PYTHON'
import json
import sys

path, digest, fingerprint = sys.argv[1:]
with open(path) as file:
    entry = next(entry for entry in json.load(file)["entries"] if entry["sha256"] == digest)
assert entry["workspace_fingerprint"] == fingerprint
inputs = entry["inputs"]
assert set(inputs["read_files"]) == {
    "hosts/lab/host.rb", "features/demo/feature.rb", "features/demo/config.erb"
}
assert set(inputs["missing_paths"]) == {
    "hosts/lab.rb", "features/demo.rb", "hosts/lab/disks.rb", "keys/dotm.pub", "ports.rb"
}, inputs
PYTHON
initial_cache_stamp=$(cache_stamp "$bundle")
step legacy-import-files 0 on_a 'bash -s' <<'A_SCRIPT'
set -euo pipefail
for file in hosts/lab/imports.rb features/demo/imports.rb; do
    printf '%s\n' 'raise "legacy imports.rb should only run if explicitly loaded"' > "$file"
done
A_SCRIPT
step build-with-legacy-imports 0 on_a 'unset XDG_CACHE_HOME; dotm build --json --host lab'
[[ $(host_value build-with-legacy-imports sha256) == "$sha" ]]
[[ $(cache_stamp "$bundle") == "$initial_cache_stamp" ]]
printf '1. Build and cache checked, bundle %s\n' "$sha"

# 2. Preview resolves the hostname before there is a preset, and never binds.
hostname_a=$(guest_admin a 'cat /proc/sys/kernel/hostname')
[[ $hostname_a == dotm-control ]]
step hostname-entry 0 on_a "cp hosts/lab/host.rb hosts/$hostname_a.rb"
step hostname-plan 0 root_a 'dotm plan'
grep -F "hosts/$hostname_a.rb" "$out/hostname-plan.stdout"
grep -F "+ $file_a" "$out/hostname-plan.stdout"
snapshot a "$file_a" > "$out/a-after-hostname-plan"
cmp "$out/a-initial" "$out/a-after-hostname-plan"

step set-host 0 guest_admin a 'dotm config set host lab'
snapshot a "$file_a" > "$out/a-before-plan"
step preset-plan 0 root_a 'dotm plan --json'
[[ $(host_value preset-plan entry) == hosts/lab/host.rb ]]
[[ $(change_value preset-plan "$file_a") == add ]]
snapshot a "$file_a" > "$out/a-after-plan"
cmp "$out/a-before-plan" "$out/a-after-plan"
step missing-lab 0 on_a 'mv hosts/lab/host.rb saved-host.rb'
step missing-preset-plan 2 root_a 'dotm plan'
grep -F 'no host entry; checked hosts/lab.rb and hosts/lab/host.rb' "$out/missing-preset-plan.stderr"
step restore-lab 0 on_a 'mv saved-host.rb hosts/lab/host.rb'

step seed-matching 0 guest_admin a "install -d -o alice -g \"\$(id -gn alice)\" -m 0700 '${file_a%/*}';
    cat > '$file_a' && chown alice:\"\$(id -gn alice)\" '$file_a' && chmod 0600 '$file_a'" <<'EXPECTED'
host=lab
user=alice
greeting=hello
EXPECTED
snapshot a "$file_a" > "$out/a-before-takeover-plan"
step takeover-plan 0 root_a 'dotm plan --json'
[[ $(change_value takeover-plan "$file_a") == take_over ]]
snapshot a "$file_a" > "$out/a-after-takeover-plan"
cmp "$out/a-before-takeover-plan" "$out/a-after-takeover-plan"

step open-ancestors 0 guest_admin a "chmod 0711 '$home_a' '$home_a/.config' '${file_a%/*}'"
snapshot a "$file_a" > "$out/a-before-partial-plan"
step non-root-identity 0 dual_a 'id'
grep -E '^uid=[1-9][0-9]*\(runner\)' "$out/non-root-identity.stdout"
step partial-plan 3 root_a 'setpriv --reuid runner --regid runner --clear-groups env HOME=/home/runner dotm plan --json'
[[ $(host_value partial-plan status) == incomplete ]]
[[ $(host_value partial-plan exit_code) == 3 ]]
[[ $(change_value partial-plan "${file_a%/*}") == update ]]
grep -F "$file_a" "$out/partial-plan.stderr"
snapshot a "$file_a" > "$out/a-after-partial-plan"
cmp "$out/a-before-partial-plan" "$out/a-after-partial-plan"
step close-ancestors 0 guest_admin a "chmod 0700 '$home_a' '$home_a/.config' '${file_a%/*}'"
printf '2. Hostname, preset, missing entry, adoption and unprivileged partial plan checked\n'

# 3. The A-only overlay has never built, planned or set a preset.
step direct-hostname 0 guest_admin standalone 'hostnamectl set-hostname lab'
step direct-cache-empty 0 guest_admin standalone "test ! -e \"\$HOME/.cache/dotm/bundles/index.json\""
step direct-apply 0 root_standalone 'bash -s' <<'GUEST'
set -euo pipefail
db=/var/lib/dotm/state/state.db
initial=$(sha256sum "$db")
exec {held}>>/run/dotm/apply.lock
flock -x "$held"
( exec {held}>&-; exec dotm apply ) &
child=$!
trap 'kill "$child" 2>/dev/null || true' EXIT
waiting() {
    awk -v child="$child" '$2 == "->" && $3 == "FLOCK" && $6 == child { blocked = 1 } END { exit !blocked }' /proc/locks
}
for _ in {1..100}; do
    if waiting; then break; fi
    kill -0 "$child"
    sleep 0.1
done
waiting
[[ $(sha256sum "$db") == "$initial" && ! -e /home/alice/.config/dotm-demo && ! -e /etc/dotm/.current/config.toml ]]
printf '%s\n' 'Apply waited on the lock without binding or creating the demo directory.' >&2
flock -u "$held"
wait "$child"
trap - EXIT
GUEST
grep -Fx "$log_marker" "$out/direct-apply.stderr"
grep -F 'hosts/lab/host.rb' "$out/direct-apply.stdout"
grep -F '首次应用将把本机绑定到 lab' "$out/direct-apply.stdout"
grep -F "+ $file_a" "$out/direct-apply.stdout"
grep -F '应用成功' "$out/direct-apply.stdout"
[[ $(binding standalone) == lab ]]
expect_file standalone-created standalone "$file_a" hello

step bound-plan 0 root_standalone 'dotm plan --json'
[[ $(host_value bound-plan entry) == hosts/lab/host.rb ]]
[[ $(host_value bound-plan will_bind) == False ]]
same_file=$(stamp standalone "$file_a")
step bound-repeat 0 root_standalone 'dotm apply --json'
[[ $(change_value bound-repeat "$file_a") == unchanged ]]
[[ $(stamp standalone "$file_a") == "$same_file" ]]
step rename-hostname 0 guest_admin standalone 'hostnamectl set-hostname dotm-control'
step bound-renamed-plan 0 root_standalone 'dotm plan --json'
[[ $(host_value bound-renamed-plan entry) == hosts/lab/host.rb ]]
step bound-set-conflict 4 root_standalone 'dotm config set host dotm-control'
grep -F '主机绑定冲突' "$out/bound-set-conflict.stderr"
step bound-set-lab 0 root_standalone 'dotm config set host lab'
step bound-unset 0 root_standalone 'dotm config unset host'
step bound-preset-cleared 0 guest_admin standalone "if [[ -f '$preset' ]]; then ! grep -Eq '^host[[:space:]]*=' '$preset'; fi"
step bound-after-unset 0 root_standalone 'dotm plan --json'
[[ $(host_value bound-after-unset entry) == hosts/lab/host.rb && $(binding standalone) == lab ]]

step manual-edit 0 guest_admin standalone "printf 'manual edit\n' > '$file_a'"
edited=$(stamp standalone "$file_a")
step content-diff 0 root_standalone 'dotm plan --json'
[[ $(change_value content-diff "$file_a") == update ]]
python3 -c '
import json, sys
content, = json.load(sys.stdin)
assert content["attribute"] == "content", content
assert content["before"] == "manual edit\n", content
assert content["after"] == "host=lab\nuser=alice\ngreeting=hello\n", content
' <<< "$(change_value content-diff "$file_a" diff)"
[[ $(stamp standalone "$file_a") == "$edited" ]]
step content-repair 0 root_standalone 'dotm apply --json'
step mode-edit 0 guest_admin standalone "chmod 0644 '$file_a'"
fixed_content=$(stamp standalone "$file_a")
step mode-plan 0 root_standalone 'dotm plan --json'
[[ $(change_value mode-plan "$file_a" diff) == '[{"attribute": "mode", "before": 420, "after": 384}]' ]]
step mode-only-apply 0 root_standalone 'dotm apply --json'
[[ $(stamp standalone "$file_a") == "$fixed_content" ]]
expect_file standalone-repaired standalone "$file_a" hello

# A in the pair stays unbound after a preflight conflict, then takes over the matching inode.
blocked=${file_a%/*}/blocked
step preflight-obstacle 0 guest_admin a "mkdir '$blocked' && printf 'keep\n' > '$blocked/child'"
step preflight-source 0 on_a 'cp hosts/lab/host.rb original-host.rb && cat >> hosts/lab/host.rb' <<'RUBY'
file "~/.config/dotm-demo/blocked", content: "do not replace a nonempty directory"
RUBY
snapshot a "$file_a" > "$out/a-before-preflight-conflict"
step preflight-conflict 4 root_a 'dotm apply --json'
grep -F 'refusing to replace a nonempty directory' "$out/preflight-conflict.stderr"
snapshot a "$file_a" > "$out/a-after-preflight-conflict"
cmp "$out/a-before-preflight-conflict" "$out/a-after-preflight-conflict"
step preflight-child 0 guest_admin a "cat '$blocked/child'"
grep -Fxq keep "$out/preflight-child.stdout"
step preflight-clear-source 0 on_a 'mv original-host.rb hosts/lab/host.rb'
step preflight-clear-obstacle 0 guest_admin a "rm '$blocked/child' && rmdir '$blocked'"
a_matching_stamp=$(stamp a "$file_a")
step a-apply 0 on_a 'dotm apply --json'
[[ $(host_value a-apply bundle_sha256) == "$sha" ]]
[[ $(change_value a-apply "$file_a") == take_over ]]
[[ $(stamp a "$file_a") == "$a_matching_stamp" ]]
[[ $(binding a) == lab && $(successful a) == "$sha" ]]
expect_file a-demo a "$file_a" hello
printf '3. Direct hostname bind, bound selection, repair and pair A apply checked\n'

# 4. Seed the second file. A real ENOSPC during the next apply leaves its old inode.
fault=/var/tmp/dotm-milestone-fault
first=$fault/a-first
second=$fault/disk/b-second
step fault-mount 0 guest_admin standalone "mkdir -p '$fault/disk' && mount -t tmpfs -o size=64k tmpfs '$fault/disk'"
step fault-seed-source 0 root_standalone "cp hosts/lab/host.rb original-host.rb &&
    printf 'file \"%s\", content: \"old second\"\n' '$second' >> hosts/lab/host.rb"
step fault-seed-apply 0 root_standalone 'dotm apply --json'
old_success=$(successful standalone)
old_second=$(stamp standalone "$second")
step fault-source 0 root_standalone 'cat original-host.rb > hosts/lab/host.rb && cat >> hosts/lab/host.rb' <<'RUBY'
file "/var/tmp/dotm-milestone-fault/a-first", content: "new first"
file "/var/tmp/dotm-milestone-fault/disk/b-second", content: ("x" * 131072)
RUBY
step fault-failed-apply 1 root_standalone 'dotm apply --json'
grep -F 'No space left on device' "$out/fault-failed-apply.stderr"
failed_sha=$(host_value fault-failed-apply bundle_sha256)
[[ $failed_sha != "$old_success" && $(successful standalone) == "$old_success" ]]
[[ $(stamp standalone "$second") == "$old_second" ]]
step fault-file-bytes 0 guest_admin standalone "cat '$first'; echo; cat '$second'; echo"
printf 'new first\nold second\n' | diff - "$out/fault-file-bytes.stdout"
step fault-run-records 0 sql standalone \
    "SELECT path || '|' || status FROM apply_run_resources WHERE run_id=(SELECT max(id) FROM apply_runs) AND path IN ('$first', '$second') ORDER BY path;
     SELECT kind FROM managed_resources WHERE path='$first';
     SELECT status FROM apply_runs ORDER BY id DESC LIMIT 1"
printf '%s|completed\n%s|failed\nfile\nfailed\n' "$first" "$second" | diff - "$out/fault-run-records.stdout"
first_written=$(stamp standalone "$first")
step fault-release 0 guest_admin standalone "mount -o remount,size=1m '$fault/disk'"
step fault-retry 0 root_standalone 'dotm apply --json'
[[ $(host_value fault-retry bundle_sha256) == "$failed_sha" && $(successful standalone) == "$failed_sha" ]]
[[ $(change_value fault-retry "$first") == unchanged && $(change_value fault-retry "$second") == update ]]
[[ $(stamp standalone "$first") == "$first_written" ]]
step fault-second-after 0 guest_admin standalone "stat -c '%s' '$second'"
grep -Fx 131072 "$out/fault-second-after.stdout"
printf '4. ENOSPC preserved the second file and success digest; original overlay retry completed\n'

# 5. Send real v1 frames through the generated A -> B SSH alias.
frame() {
    on_a "bash -s -- '$1' '$2'" <<'A_SCRIPT'
set -euo pipefail
ruby --disable-gems -rjson -rdigest - "$@" <<'RUBY' |
bytes = File.binread(ARGV.fetch(1))
size = bytes.bytesize
sha = Digest::SHA256.hexdigest(bytes)
case ARGV.fetch(0)
when "truncated" then bytes = bytes.byteslice(0, size - 1)
when "bad-digest" then sha = "0" * 64
end
puts JSON.generate(frame_version: 1, expect_sha256: sha, bundle_size: size, delete_decisions: [])
print bytes
RUBY
ssh -T -- lab /usr/bin/dotm __target --mode apply --json
A_SCRIPT
}
step b-remote-plan 0 on_a 'dotm plan --host lab --json'
[[ $(host_value b-remote-plan bundle_sha256) == "$sha" ]]
[[ $(host_value b-remote-plan will_bind) == True ]]
[[ $(change_value b-remote-plan "$file_b") == add ]]
step b-truncated 4 frame truncated "$bundle"
step b-bad-digest 4 frame bad-digest "$bundle"
grep -F 'truncated bundle payload' "$out/b-truncated.stderr"
grep -F 'SHA-256 mismatch' "$out/b-bad-digest.stderr"
snapshot b "$file_b" > "$out/b-after-invalid-frames"
cmp "$out/b-initial" "$out/b-after-invalid-frames"

snapshot a "$file_a" > "$out/a-before-remote"
step b-remote-apply 0 on_a 'dotm apply --host lab'
python3 - "$out/b-remote-apply.stdout" "$file_b" "$sha" <<'PYTHON'
import pathlib
import re
import sys

report, path, digest = sys.argv[1:]
text = pathlib.Path(report).read_text()
lines = text.splitlines()
planned = next(i for i, line in enumerate(lines) if line.lstrip().startswith(f"+ {path}"))
completed = next(i for i, line in enumerate(lines) if "应用成功" in line)
assert planned < completed, text
assert re.search(rf"配置包 SHA-256:\s+{re.escape(digest)}\b", text), text
PYTHON
[[ $(successful a) == "$sha" && $(successful b) == "$sha" && $(binding b) == lab ]]
[[ $(cache_stamp "$bundle") == "$initial_cache_stamp" ]]
snapshot a "$file_a" > "$out/a-after-remote"
cmp "$out/a-before-remote" "$out/a-after-remote"
expect_file b-demo b "$file_b" hello

snapshot b "$file_b" > "$out/b-before-wrong-host"
step wrong-host-entry 0 on_a 'cp hosts/lab/host.rb hosts/wrong.rb'
step wrong-host-build 0 on_a 'dotm build --json --host wrong'
step b-wrong-host 4 frame valid "$(host_value wrong-host-build path)"
grep -F '主机绑定冲突' "$out/b-wrong-host.stderr"
snapshot b "$file_b" > "$out/b-after-wrong-host"
cmp "$out/b-before-wrong-host" "$out/b-after-wrong-host"
printf '5. Same SHA applied to both real homes; B refused bad frames and a conflicting host\n'

# 6. A changed ERB invalidates even an explicitly selected previous preview bundle.
step old-remote-preview 0 on_a 'dotm plan --host lab --json'
[[ $(host_value old-remote-preview bundle_sha256) == "$sha" ]]
step update-template 0 on_a "sed -i 's/^greeting=/greeting=latest-/' '$erb'"
step b-apply-stale-preview 0 on_a "dotm apply --host lab --bundle '$sha' --json"
new_sha=$(host_value b-apply-stale-preview bundle_sha256)
new_fingerprint=$(host_value b-apply-stale-preview workspace_fingerprint)
[[ $new_sha != "$sha" && $new_fingerprint != "$fingerprint" ]]
grep -Fx "$log_marker" "$out/b-apply-stale-preview.stderr"
[[ $(successful b) == "$new_sha" ]]
expect_file b-latest b "$file_b" latest-hello
expect_file a-still-original a "$file_a" hello

new_bundle=$runner_home/.cache/dotm/bundles/$new_sha.tar.zst
new_cache_stamp=$(cache_stamp "$new_bundle")
unchanged_b=$(stamp b "$file_b")
step b-apply-unchanged 0 on_a 'dotm apply --host lab --json'
[[ $(host_value b-apply-unchanged bundle_sha256) == "$new_sha" && $(host_value b-apply-unchanged workspace_fingerprint) == "$new_fingerprint" ]]
[[ $(change_value b-apply-unchanged "$file_b") == unchanged && $(stamp b "$file_b") == "$unchanged_b" ]]
[[ $(cache_stamp "$new_bundle") == "$new_cache_stamp" ]]
if grep -Fxq "$log_marker" "$out/b-apply-unchanged.stderr"; then
    echo 'Unchanged workspace unexpectedly evaluated Ruby' >&2
    exit 1
fi

step before-candidate-preview 0 on_a 'dotm plan --host lab --json'
[[ $(host_value before-candidate-preview bundle_sha256) == "$new_sha" ]]
snapshot b "$file_b" > "$out/b-before-new-candidate"
step new-candidate 0 on_a 'cp hosts/lab/host.rb hosts/lab.rb'
step b-apply-new-candidate 2 on_a "dotm apply --host lab --bundle '$new_sha' --json"
grep -F 'two host entries: hosts/lab.rb and hosts/lab/host.rb' "$out/b-apply-new-candidate.stderr"
snapshot b "$file_b" > "$out/b-after-new-candidate"
cmp "$out/b-before-new-candidate" "$out/b-after-new-candidate"
step remove-candidate 0 on_a 'rm hosts/lab.rb'
printf '6. New ERB reached B, unchanged input reused its cache, and a new candidate caused a conflict\n'

step b-workspace-absent-after 0 guest_admin b "test ! -e '$work_a' && test ! -e '$work_solo'"
step dual-role-after 0 "$lab" test "$dual"
step standalone-role-after 0 "$lab" test "$standalone"
step dual-collect 0 "$lab" collect "$dual"
step standalone-collect 0 "$lab" collect "$standalone"
git -C "$root" status --porcelain > "$out/worktree-after"
cmp "$out/worktree-before" "$out/worktree-after"
printf '%s\n' "initial_bundle_sha256=$sha" "initial_workspace_fingerprint=$fingerprint" \
    "latest_bundle_sha256=$new_sha" "latest_workspace_fingerprint=$new_fingerprint" \
    "fault_previous_success_sha256=$old_success" "fault_retried_sha256=$failed_sha" > "$out/digests"
printf 'All six milestone steps passed. Details: %s\n' "$out"
