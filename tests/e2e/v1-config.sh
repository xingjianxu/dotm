#!/usr/bin/env bash
set -Eeuo pipefail
umask 077

# Use a fresh Arch A/B pair with the same dotm package and SQLite installed.
[[ $# == 1 && -f $1/current/ssh_config ]] || {
    echo 'Usage: v1-config.sh /data/dotm/runs/<dual-run>' >&2
    exit 2
}
run=$1
out=$(mktemp -d "$run/v1-config.XXXXXXXX")
tag=${out##*/}
config=$run/current/ssh_config
db=/var/lib/dotm/state/state.db
machine=/etc/dotm/.current/config.toml
target=/var/tmp/$tag
trap 'printf "Stopped at line %s. Evidence in %s\n" "$LINENO" "$out" >&2' ERR
printf 'Evidence directory %s\n' "$out"
sha256sum "$0" > "$out/fixture.sha256"

remote() { ssh -T -F "$config" "$@"; }
admin() {
    local role=$1 quoted
    printf -v quoted '%q' "$2"
    remote "admin-$role" "sudo -n bash -c $quoted"
}
step() {
    local label=$1 expected=$2 status=0
    shift 2
    {
        printf '%s' "$label"
        printf '\t%q' "$@"
        printf '\n'
    } >> "$out/commands.tsv"
    "$@" > "$out/$label.stdout" 2> "$out/$label.stderr" || status=$?
    printf '%s\t%s\t%s\n' "$label" "$status" "$expected" >> "$out/exits.tsv"
    if [[ $status != "$expected" ]]; then
        cat "$out/$label.stdout" "$out/$label.stderr" >&2
        printf '%s exited %s, expected %s\n' "$label" "$status" "$expected" >&2
        return 1
    fi
}
on_a() {
    remote a "cd '$1' && export XDG_CONFIG_HOME='$runner_conf' XDG_CACHE_HOME='$base/cache-runner' && $2"
}
as_member() {
    admin a "cd '$1' && sudo -n -H -u dotm_member -- env XDG_CONFIG_HOME='$member_conf' XDG_CACHE_HOME='$base/member-settings/cache' /usr/bin/dotm $2"
}
workspace() { on_a "$repo" "$1"; }
role_b() {
    remote b "set -e; uname -r; ! command -v git && ! findmnt -rn -t 9p,virtiofs && test ! -e '$1'"
}
sql() { admin "$1" "sqlite3 -readonly -batch '$db' '$2'"; }
snapshot() {
    admin "$1" "bash -s -- '$db' '$machine' '$target' '$tag'" <<'GUEST'
set -euo pipefail
export LC_ALL=C
db=$1
machine=$2
target=$3
tag=$4
if [[ -f $machine ]]; then sha256sum "$machine"; fi
stat -c '%n %u:%g:%a:%i:%s:%y' "$db"
sha256sum "$db"
sqlite3 -readonly -batch "$db" 'SELECT host FROM host_binding; SELECT count(*) FROM apply_runs; SELECT count(*) FROM managed_resources; SELECT bundle_sha256 FROM last_success;'
find "$target" -printf '%p %y %u:%g:%m:%i:%T@ %l\n' | sort
find "$target" -type f -print0 | sort -z | xargs -0 -r sha256sum
for user in runner alice; do
    home=$(getent passwd "$user" | cut -d: -f6)
    find "$home" -maxdepth 1 -name "$tag-*" -printf '%p %y %u:%g:%m:%i:%T@ %l\n' | sort
    find "$home" -maxdepth 1 -name "$tag-*" -type f -print0 | sort -z | xargs -0 -r sha256sum
done
GUEST
}
assert_change() {
    python3 - "$out/$1.stdout" "$2" "$3" <<'PYTHON'
import json
import sys

report_path, host, path = sys.argv[1:]
with open(report_path) as file:
    report, = json.load(file)["hosts"]
assert report["host"] == host and report["exit_code"] == 0, report
assert path in [change["path"] for change in report["changes"]], report
PYTHON
}

for role in a b; do
    step "$role-package" 0 remote "$role" 'set -e; pacman -Q dotm sqlite; sha256sum /usr/bin/dotm; dotm --version'
    step "$role-fresh" 0 admin "$role" "test ! -e '$machine' && test ! -e '$target'"
    step "$role-unbound" 0 sql "$role" 'SELECT count(*) FROM host_binding'
    [[ $(cat "$out/$role-unbound.stdout") == 0 ]]
done
cmp "$out/a-package.stdout" "$out/b-package.stdout"
step a-role 0 remote a 'set -e; uname -r; ruby --disable-gems -rerb -e "puts RUBY_VERSION"; id; id dotm_member; cat /proc/sys/kernel/hostname'
hostname=$(tail -n 1 "$out/a-role.stdout")
[[ $hostname == dotm-control ]]
step workspace-path 0 remote a 'mktemp -d /var/tmp/dotm-v1-config.XXXXXXXX'
base=$(cat "$out/workspace-path.stdout")
repo=$base/current
runner_repo=$base/runner
member_repo=$base/member
runner_conf=$base/runner-settings
member_conf=$base/member-settings/config
step b-role-before 0 role_b "$base"

# Neither scope is configured initially. The real runner home also tests the
# fallback when XDG_CONFIG_HOME is empty.
step a-defaults 0 remote a "cd /var/tmp && test ! -e \"\$HOME/.config/dotm/config.toml\" && XDG_CONFIG_HOME= dotm config --json"
python3 - "$out/a-defaults.stdout" <<'PYTHON'
import json
import sys

with open(sys.argv[1]) as stream:
    config = json.load(stream)
settings = config["settings"]
assert settings["host"] == {"value": "dotm-control", "source": "系统主机名"}, settings
assert settings["repo"] == {"value": None, "source": None}, settings
assert settings["jobs"] == {"value": 4, "source": "默认"}, settings
assert config["files"]["user"] == "/home/runner/.config/dotm/config.toml", config
PYTHON
step a-no-repo 2 remote a 'cd /var/tmp && XDG_CONFIG_HOME= dotm build'
grep -F '未找到 dotm 工作区' "$out/a-no-repo.stderr"

step a-fixtures 0 remote a "bash -s -- '$base' '$target'" <<'A'
set -euo pipefail
base=$1
target=$2
chmod 0755 "$base"
mkdir -p "$base/current/hosts/lab" "$base/current/features/migrated" \
    "$base/current/nested/dir" "$base/runner/hosts" "$base/member/hosts"
printf 'file "%s/hostname", content: "hostname"\n' "$target" > "$base/current/hosts/dotm-control.rb"
printf 'file "%s/from-runner", content: "runner repo"\n' "$target" > "$base/runner/hosts/lab.rb"
printf 'file "%s/from-member", content: "member repo"\n' "$target" > "$base/member/hosts/lab.rb"
cat > "$base/current/hosts/lab.rb" <<RUBY
file "$target/from-current", content: "current workspace"
file "$target/host-template", content: template("server.erb")
use_feature "migrated"
RUBY
printf 'file "%s/feature-template", content: template("feature.erb")\n' "$target" > "$base/current/features/migrated.rb"
printf 'host template <%%= host_id %%>\n' > "$base/current/hosts/lab/server.erb"
printf 'feature template <%%= host_id %%>\n' > "$base/current/features/migrated/feature.erb"
A
step a-target-fixtures 0 admin a "install -d -m 0755 '$target'; printf 'host import\n' > '$target/host-import'; printf 'feature import\n' > '$target/feature-import'; chmod 0644 '$target/'*; install -d -o dotm_member -g dotm_member -m 0700 '$base/member-settings'"
step b-target-fixtures 0 admin b "install -d -m 0755 '$target'"
step a-hostname-plan 0 workspace 'dotm plan --json'
assert_change a-hostname-plan dotm-control "$target/hostname"
step a-still-unbound 0 sql a 'SELECT count(*) FROM host_binding'
[[ $(cat "$out/a-still-unbound.stdout") == 0 ]]
step runner-repo 0 workspace "dotm config set repo '$runner_repo'"
step runner-jobs 0 workspace 'dotm config set jobs 1'
step member-repo 0 as_member /var/tmp "config set repo '$member_repo'"
step member-jobs 0 as_member /var/tmp 'config set jobs 2'
step config-owner 0 admin a "stat -c '%U:%a' '$runner_conf/dotm/config.toml' '$member_conf/dotm/config.toml'"
printf 'runner:600\ndotm_member:600\n' | diff - "$out/config-owner.stdout"

# Observe start and exit around the actual OpenSSH client for both targets.
step ssh-trace-wrapper 0 workspace "mkdir -p '$base/bin'; cat > '$base/bin/ssh'; chmod 0755 '$base/bin/ssh'" <<'WRAPPER'
#!/usr/bin/env bash
previous=
for argument in "$@"; do
    if [[ $previous == -- ]]; then
        name=$argument
        break
    fi
    previous=$argument
done
printf 'start\t%s\n' "$name" >> "$DOTM_SSH_TRACE"
status=0
/usr/bin/ssh "$@" || status=$?
printf 'finish\t%s\n' "$name" >> "$DOTM_SSH_TRACE"
exit "$status"
WRAPPER
step a-serial-plan 0 workspace "DOTM_SSH_TRACE='$base/ssh.trace' PATH='$base/bin':\$PATH dotm plan --host dotm-control --host lab --json"
step a-serial-trace 0 workspace "cat '$base/ssh.trace'"
printf 'start\tdotm-control\nfinish\tdotm-control\nstart\tlab\nfinish\tlab\n' | diff - "$out/a-serial-trace.stdout"

for role in a b; do
    step "$role-set-host" 0 admin "$role" 'dotm config set host lab'
    step "$role-set-aur-user" 0 admin "$role" 'dotm config set aur_user alice'
done
# Machine configuration reads tolerate a group-writable .current directory.
step a-current-group-write 0 admin a 'chgrp dotm /etc/dotm/.current && chmod 0775 /etc/dotm/.current'
step runner-relaxed-current 0 on_a /var/tmp 'dotm config get aur_user'
grep -Fx 'alice' "$out/runner-relaxed-current.stdout"
step a-config-group-write 0 admin a "chmod 0664 '$machine'"
step runner-relaxed-config 0 on_a /var/tmp 'dotm config get aur_user'
grep -Fx 'alice' "$out/runner-relaxed-config.stdout"
step a-config-restore 0 admin a "chmod 0644 '$machine'"
step a-current-restore 0 admin a 'chgrp root /etc/dotm/.current && chmod 0755 /etc/dotm/.current'

step runner-config 0 on_a /var/tmp 'dotm config --json'
step member-config 0 as_member /var/tmp 'config --json'
assert_preset_config() {
    python3 - "$out/$1-config.stdout" "$machine" "$2" "$3/dotm/config.toml" "$4" <<'PYTHON'
import json
import sys

path, machine, repo, user_settings, jobs = sys.argv[1:]
with open(path) as stream:
    config = json.load(stream)
settings = config["settings"]
assert settings["host"] == {"value": "lab", "source": f"预设 ({machine})"}, settings
assert settings["repo"] == {"value": repo, "source": user_settings}, settings
assert settings["jobs"] == {"value": int(jobs), "source": user_settings}, settings
assert config["files"] == {"machine": machine, "user": user_settings}, config
PYTHON
}
assert_preset_config runner "$runner_repo" "$runner_conf" 1
assert_preset_config member "$member_repo" "$member_conf" 2
step runner-outside 0 on_a /var/tmp 'dotm plan --json'
step member-outside 0 as_member /var/tmp 'plan --json'
step runner-inside 0 on_a "$repo/nested/dir" 'dotm plan --json'
step member-inside 0 as_member "$repo/nested/dir" 'plan --json'
assert_change runner-outside lab "$target/from-runner"
assert_change member-outside lab "$target/from-member"
assert_change runner-inside lab "$target/from-current"
assert_change member-inside lab "$target/from-current"

step a-import-host 0 workspace "dotm import '$target/host-import' hosts/lab.rb"
step a-import-feature 0 workspace "dotm import '$target/feature-import' features/migrated.rb"
assets=(hosts/lab/server.erb hosts/lab/host-import
    features/migrated/feature.erb features/migrated/feature-import)
step assets-before 0 workspace "sha256sum ${assets[*]}"

for combination in short-short directory-short directory-directory short-directory; do
    case $combination in
        short-short) host_entry=hosts/lab.rb; feature_entry=features/migrated.rb ;;
        directory-short)
            step move-host 0 workspace 'mv hosts/lab.rb hosts/lab/host.rb'
            host_entry=hosts/lab/host.rb
            ;;
        directory-directory)
            step move-feature 0 workspace 'mv features/migrated.rb features/migrated/feature.rb'
            feature_entry=features/migrated/feature.rb
            ;;
        short-directory)
            step move-host-back 0 workspace 'mv hosts/lab/host.rb hosts/lab.rb'
            host_entry=hosts/lab.rb
            ;;
    esac
    step "$combination-refresh" 0 workspace "cp '$host_entry' original-host.rb &&
        cp '$feature_entry' original-feature.rb &&
        dotm import '$target/host-import' '$host_entry' &&
        dotm import '$target/feature-import' '$feature_entry' &&
        cmp original-host.rb '$host_entry' &&
        cmp original-feature.rb '$feature_entry'"
    step "$combination-build" 0 workspace 'dotm build --json --host lab'
    bundle=$(python3 -c 'import json,sys; print(json.load(sys.stdin)["hosts"][0]["path"])' < "$out/$combination-build.stdout")
    step "$combination-manifest" 0 workspace "tar --zstd -xOf '$bundle' manifest.json"
    # Direct plan reports the selected entry. Bundle receivers report entry:null
    # and preserve declaration sources from the manifest on both targets.
    step "$combination-local-plan" 0 admin a "cd '$repo' && XDG_CACHE_HOME=/root/.cache dotm plan --json"
    step "$combination-a" 0 workspace 'dotm apply --json'
    step "$combination-b" 0 workspace 'dotm apply --host lab --json'
    for role in a b; do
        step "$combination-$role-files" 0 admin "$role" "cd '$target' && cat host-template feature-template host-import feature-import && stat -c '%n %u:%g:%a:%i:%y' from-current host-template feature-template host-import feature-import"
        diff <(printf 'host template lab\nfeature template lab\nhost import\nfeature import\n') <(head -n 4 "$out/$combination-$role-files.stdout")
        if [[ $combination != short-short ]]; then
            cmp "$out/short-short-$role-files.stdout" "$out/$combination-$role-files.stdout"
        fi
        step "$combination-$role-state" 0 sql "$role" 'SELECT host || char(32) || bundle_sha256 FROM last_success JOIN host_binding'
    done
    python3 - "$out" "$combination" "$host_entry" "$feature_entry" <<'PYTHON'
import json
from pathlib import Path
import sys

out, name, host_entry, feature_entry = Path(sys.argv[1]), *sys.argv[2:]
def read(label):
    return json.loads((out / f"{name}-{label}.stdout").read_text())

built = read("build")["hosts"][0]
assert built["host"] == "lab", built
manifest = read("manifest")
assert manifest["host"] == "lab", manifest
entries = {declaration["source"]["path"] for declaration in manifest["declarations"]}
assert entries == {host_entry, feature_entry}, entries
plan, = read("local-plan")["hosts"]
assert plan["host"] == "lab" and plan["entry"] == host_entry, plan
assert plan["bundle_sha256"] == built["sha256"], plan
for role in ("a", "b"):
    report, = read(role)["hosts"]
    assert report["host"] == "lab", report
    sources = {source["path"] for change in report["changes"]
               for attribute in change["sources"].values() for source in attribute}
    assert {host_entry, feature_entry} <= sources, sources
    assert report["bundle_sha256"] == built["sha256"], report
    assert report["workspace_fingerprint"] == built["workspace_fingerprint"], report
    if name != "short-short":
        assert all(change["change"] == "unchanged" for change in report["changes"]), report
    assert (out / f"{name}-{role}-state.stdout").read_text() == f"lab {built['sha256']}\n"
PYTHON
done
step assets-after 0 workspace "sha256sum ${assets[*]}"
cmp "$out/assets-before.stdout" "$out/assets-after.stdout"
python3 - "$out" <<'PYTHON'
import json
from pathlib import Path
import sys

records = Path(sys.argv[1]).glob("*-build.stdout")
fingerprints = {json.loads(path.read_text())["hosts"][0]["workspace_fingerprint"] for path in records}
assert len(fingerprints) == 4, fingerprints
PYTHON

# Remove the preset on each machine after a real apply bound it to lab.
step user-settings-before 0 admin a "sha256sum '$runner_conf/dotm/config.toml' '$member_conf/dotm/config.toml'"
for role in a b; do
    step "$role-before-unset" 0 sql "$role" 'SELECT host FROM host_binding; SELECT bundle_sha256 FROM last_success'
    step "$role-unset-host" 0 admin "$role" 'dotm config unset host'
    step "$role-after-unset" 0 sql "$role" 'SELECT host FROM host_binding; SELECT bundle_sha256 FROM last_success'
    cmp "$out/$role-before-unset.stdout" "$out/$role-after-unset.stdout"
    step "$role-bound-config" 0 remote "$role" 'dotm config --json'
    python3 - "$out/$role-bound-config.stdout" "$db" "$machine" <<'PYTHON'
import json
import sys

path, db, machine = sys.argv[1:]
with open(path) as stream:
    settings = json.load(stream)["settings"]
assert settings["host"] == {"value": "lab", "source": f"绑定 ({db})"}, settings
assert settings["aur_user"] == {"value": "alice", "source": machine}, settings
PYTHON
done
step user-settings-after 0 admin a "sha256sum '$runner_conf/dotm/config.toml' '$member_conf/dotm/config.toml'"
cmp "$out/user-settings-before.stdout" "$out/user-settings-after.stdout"
step local-after-unset 0 workspace 'dotm plan --json'
step ssh-after-unset 0 workspace 'dotm plan --host lab --json'
assert_change local-after-unset lab "$target/from-current"
assert_change ssh-after-unset lab "$target/from-current"

# This new declaration would write on either target if a mismatched preset
# were ignored. Save the actual database and target tree around the four calls.
step mismatch-fixture 0 workspace "cp '$host_entry' base-host.rb; printf 'file \"%s/preset-guard\", content: \"must not write\"\n' '$target' >> '$host_entry'"
for role in a b; do
    step "$role-manual-preset" 0 admin "$role" "printf '\nhost = \"v1-other\"\n' >> '$machine'"
    step "$role-mismatch-before" 0 snapshot "$role"
done
for operation in plan apply; do
    step "local-mismatch-$operation" 4 workspace "dotm $operation --json"
    step "ssh-mismatch-$operation" 4 workspace "dotm $operation --host lab --json"
    for mode in local ssh; do
        grep -E '主机绑定冲突.*lab.*v1-other' "$out/$mode-mismatch-$operation."{stdout,stderr}
    done
done
for role in a b; do
    step "$role-mismatch-after" 0 snapshot "$role"
    cmp "$out/$role-mismatch-before.stdout" "$out/$role-mismatch-after.stdout"
    step "$role-clear-mismatch" 0 admin "$role" 'dotm config unset host'
done
step restore-preset-fixture 0 workspace "cp base-host.rb '$host_entry'"

step duplicate-host-fixture 0 workspace 'cp hosts/lab.rb hosts/lab/host.rb'
step duplicate-host 2 workspace 'dotm build --host lab'
grep -F 'hosts/lab.rb' "$out/duplicate-host.stderr"
grep -F 'hosts/lab/host.rb' "$out/duplicate-host.stderr"
step remove-duplicate-host 0 workspace 'rm hosts/lab/host.rb'
step duplicate-feature-fixture 0 workspace 'cp features/migrated/feature.rb features/migrated.rb'
step duplicate-feature 2 workspace 'dotm build --host lab'
grep -F 'features/migrated.rb' "$out/duplicate-feature.stderr"
grep -F 'features/migrated/feature.rb' "$out/duplicate-feature.stderr"
step remove-duplicate-feature 0 workspace 'rm features/migrated.rb'

step merge-fixtures 0 workspace "bash -s -- '$target' '$tag'" <<'A'
set -euo pipefail
target=$1
tag=$2
mkdir -p features/shared
cat >> hosts/lab.rb <<RUBY
for_user "alice" do
  use_feature "wrapper", name: "first", value: "alpha"
  use_feature "wrapper", name: "second", value: "beta"
end
for_user "runner" do
  use_feature "wrapper", name: "first", value: "gamma"
end
use_feature "merge"
file "$target/executable", source: "override.sh"
file "$target/merged", content: "host content", group: "root"
directory "$target/merged-dir", owner: "runner"
symlink "$target/type-winner", to: "./executable"
file "$target/equal-forced", content: force("equal")
file "$target/independent-force", mode: force(0o640)
file "$target/guard", content: "original"
RUBY
cat > features/wrapper.rb <<'RUBY'
param :name, required: true
param :value, required: true
use_feature "shared", name: params[:name], value: params[:value]
RUBY
cat > features/shared/feature.rb <<RUBY
param :name, required: true
param :value, required: true
file "~/$tag-#{params[:name]}", content: "#{target_user} #{params[:value]}"
RUBY
cat > features/merge.rb <<RUBY
file "$target/executable", content: "feature content", mode: 0o751
file "$target/merged", content: default("default content"), mode: 0o640, owner: "runner"
directory "$target/merged-dir", mode: 0o711, group: "root"
file "$target/type-winner", content: "losing type", mode: 0o600, owner: "runner"
file "$target/equal-forced", content: force("equal")
file "$target/independent-force", content: force("forced payload")
RUBY
printf '#!/bin/sh\nprintf "host executable\\n"\n' > hosts/lab/override.sh
cp hosts/lab.rb merged-host.rb
cp features/shared/feature.rb shared-feature.rb
A
step merge-a-plan 0 workspace 'dotm plan --json'
step merge-b-plan 0 workspace 'dotm plan --host lab --json'
step merge-a-apply 0 workspace 'dotm apply --json'
step merge-b-apply 0 workspace 'dotm apply --host lab --json'
for role in a b; do
    step "$role-merge-live" 0 admin "$role" "bash -s -- '$target' '$tag'" <<'GUEST'
set -euo pipefail
target=$1
tag=$2
cd "$target"
for name in merged independent-force; do
    stat -c '%n:%U:%G:%a' "$name"
    printf '%s\n' "$(cat "$name")"
done
stat -c '%n:%U:%G:%a' merged-dir executable
test -d merged-dir
./executable
readlink type-winner
printf '%s\n' "$(cat equal-forced)"
for account in alice runner; do
    home=$(getent passwd "$account" | cut -d: -f6)
    files=("$home/$tag-first")
    if [[ $account == alice ]]; then files+=("$home/$tag-second"); fi
    for file in "${files[@]}"; do
        stat -c '%U' "$file"
        printf '%s\n' "$(cat "$file")"
    done
done
GUEST
    diff - "$out/$role-merge-live.stdout" <<'EXPECTED'
merged:runner:root:640
host content
independent-force:root:root:640
forced payload
merged-dir:runner:root:711
executable:root:root:751
host executable
./executable
equal
alice
alice alpha
alice
alice beta
runner
runner gamma
EXPECTED
    step "$role-declaration-before" 0 snapshot "$role"
done
python3 - "$out" "$target" <<'PYTHON'
import json
from pathlib import Path
import sys

out, target = Path(sys.argv[1]), sys.argv[2]
for role in ("a", "b"):
    planned, applied = (
        json.loads((out / f"merge-{role}-{command}.stdout").read_text())["hosts"][0]
        for command in ("plan", "apply")
    )
    assert planned["bundle_sha256"] == applied["bundle_sha256"], (planned, applied)
    changes = {entry["path"]: entry for entry in planned["changes"]}
    for path, attribute, expected in (
        ("executable", "content", {"hosts/lab.rb"}),
        ("executable", "mode", {"features/merge.rb"}),
        ("merged", "owner", {"features/merge.rb"}),
        ("merged", "group", {"hosts/lab.rb"}),
        ("equal-forced", "content", {"features/merge.rb", "hosts/lab.rb"}),
        ("independent-force", "content", {"features/merge.rb"}),
        ("independent-force", "mode", {"hosts/lab.rb"}),
    ):
        sources = changes[f"{target}/{path}"]["sources"][attribute]
        assert {source["path"] for source in sources} == expected, sources
    assert changes[f"{target}/type-winner"]["kind"] == "symlink"
PYTHON

step cycle-fixture 0 workspace "printf 'use_feature \"wrapper\", name: params[:name], value: params[:value]\n' >> features/shared/feature.rb"
step cycle-build 2 workspace 'dotm build --host lab'
grep -E 'feature cycle.*wrapper.*hosts/lab.rb:[0-9]+.*shared.*features/wrapper.rb:[0-9]+.*wrapper.*features/shared/feature.rb:[0-9]+' "$out/cycle-build.stderr"
step cycle-restore 0 workspace 'cp shared-feature.rb features/shared/feature.rb'
step missing-user-fixture 0 workspace "printf 'file \"~/%s-no-user\", content: \"must not write\"\n' '$tag' >> hosts/lab.rb"
step missing-user-build 2 workspace 'dotm build --host lab'
grep -F "target path \"~/$tag-no-user\" requires a target user" "$out/missing-user-build.stderr"
step missing-user-restore 0 workspace 'cp merged-host.rb hosts/lab.rb'

step force-conflict-fixture 0 workspace "bash -s -- '$target'" <<'A'
set -euo pipefail
target=$1
cat >> features/merge.rb <<RUBY
file force("$target/type-winner"), content: "forced file"
RUBY
cat >> hosts/lab.rb <<RUBY
file "$target/guard", content: "must not write"
file "$target/equal-forced", content: force("conflict")
symlink force("$target/type-winner"), to: "./guard"
RUBY
A
for operation in plan apply; do
    step "force-local-$operation" 4 workspace "dotm $operation --json"
    step "force-ssh-$operation" 4 workspace "dotm $operation --host lab --json"
done
python3 - "$out" "$target" <<'PYTHON'
import json
from pathlib import Path
import sys

out, target = Path(sys.argv[1]), sys.argv[2]
for operation in ("plan", "apply"):
    for mode in ("local", "ssh"):
        report, = json.loads((out / f"force-{mode}-{operation}.stdout").read_text())["hosts"]
        assert report["host"] == "lab" and report["exit_code"] == 4, report
        errors = {(error["path"], error["attribute"]): error for error in report["errors"]}
        for name, attribute in (("equal-forced", "content"), ("type-winner", "type")):
            error = errors[f"{target}/{name}", attribute]
            assert error["message"] == "conflicting forced values", error
            assert {source["path"] for source in error["sources"]} == {"hosts/lab.rb", "features/merge.rb"}, error
            assert all(source["line"] > 0 for source in error["sources"]), error
PYTHON
for role in a b; do
    step "$role-declaration-after" 0 snapshot "$role"
    cmp "$out/$role-declaration-before.stdout" "$out/$role-declaration-after.stdout"
done
step b-role-after 0 role_b "$base"
printf 'Local settings, entry migration and declaration acceptance passed. Evidence %s\n' "$out"
