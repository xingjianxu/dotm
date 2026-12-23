#!/usr/bin/env bash
set -euo pipefail
umask 077

[[ $# == 1 && -f $1/current/ssh_config && -f $1/current/ready.json ]] || {
    echo 'Usage: reverse-sync.sh /data/dotm/runs/<fresh-dual-run>' >&2
    exit 2
}
run=$1
out=$(mktemp -d "$run/reverse-sync.XXXXXXXX")
config=$run/current/ssh_config
base=/var/tmp/${out##*/}
local_path=$base/local
remote_path=$base/remote
printf 'Evidence directory %s\n' "$out"
sha256sum "$0" > "$out/inputs.sha256"
trap 'printf "Assertion failed at line %s. Evidence directory %s\n" "$LINENO" "$out" >&2' ERR

remote() { timeout 180 ssh -T -o BatchMode=yes -o ConnectTimeout=5 -F "$config" "$@"; }
# shellcheck source=tests/e2e/age-fixture.sh
source "$(dirname "$0")/age-fixture.sh"
workspace=$(remote a 'mktemp -d /var/tmp/dotm-reverse-repo.XXXXXXXX')
printf '%s\n' "$workspace" > "$out/workspace"
on_a() { remote a "cd '$workspace' && $1"; }
record() {
    local expected=$1 label=$2 actual=0
    shift 2
    { printf '%s' "$label"; printf '\t%q' "$@"; printf '\n'; } >> "$out/commands"
    "$@" > "$out/$label.stdout" 2> "$out/$label.stderr" || actual=$?
    printf '%s\t%s\t%s\n' "$label" "$expected" "$actual" | tee -a "$out/status"
    [[ $actual == "$expected" ]]
}
entry() {
    local label=$1 path=$2 status=$3
    jq -e --arg path "$path" --arg status "$status" \
        '[.entries[] | select(.path == $path and .status == $status)] | length == 1' \
        "$out/$label.stdout" >/dev/null
}
blocked() {
    local label=$1 path=$2
    jq -e --arg path "$path" 'any(.entries[]; .path == $path and .blocked == true)' \
        "$out/$label.stdout" >/dev/null
}
single_entry() {
    [[ $(jq '.entries | length' "$out/$1.stdout") == 1 ]]
}
state() { remote "admin-$1" 'sudo -n sha256sum /var/lib/dotm/state/state.db'; }
target_only() {
    remote b "! command -v ruby && ! command -v git && test ! -e '$workspace' && ! findmnt -rn -t 9p,virtiofs"
}

record 0 version-a remote a 'set -e; pacman -Q dotm; dotm --version; uname -r; sha256sum /usr/bin/dotm; ruby --disable-gems -rerb -e "abort unless RUBY_VERSION.start_with?(%q[3.4.]); puts RUBY_VERSION"'
record 0 version-b remote b 'set -e; pacman -Q dotm; dotm --version; uname -r; sha256sum /usr/bin/dotm'
diff <(awk '/\/usr\/bin\/dotm/{print $1}' "$out/version-a.stdout") <(awk '/\/usr\/bin\/dotm/{print $1}' "$out/version-b.stdout")
record 0 target-before target_only
record 0 host-a remote admin-a 'sudo -n /usr/bin/dotm config set host dotm-control'
record 0 host-b remote admin-b 'sudo -n /usr/bin/dotm config set host lab'
record 0 repository on_a "bash -s -- '$local_path' '$remote_path' '$base'" <<'GUEST'
set -euo pipefail
local_path=$1 remote_path=$2 base=$3
mkdir -p hosts/dotm-control/tree/nested hosts/lab features/shared
cat > hosts/dotm-control.rb <<RUBY
default_user "runner"
directory "$base", owner: "runner", mode: 0o700
directory "$local_path", owner: "runner", mode: 0o700
use_feature "shared"
use_module "dev/git", package: nil, name: "Reverse original", email: "original@example.org"
RUBY
for name in unchanged workspace target converged conflict overwrite; do
    printf 'file "%s/%s", source: "%s"\n' "$local_path" "$name" "$name" >> hosts/dotm-control.rb
    printf 'original\n' > "hosts/dotm-control/$name"
done
cat >> hosts/dotm-control.rb <<RUBY
directory "$local_path/tree", source: "tree", exclude: ["*.tmp"]
file "$local_path/rendered", content: template("rendered.erb", name: "original")
file "$local_path/literal", content: "literal original"
RUBY
printf 'name=<%%= name %%>\n' > hosts/dotm-control/rendered.erb
printf 'tree-original\n' > hosts/dotm-control/tree/nested/existing
printf 'delete-original\n' > hosts/dotm-control/tree/nested/deleted
cat > hosts/lab.rb <<RUBY
default_user "runner"
directory "$base", owner: "runner", mode: 0o700
directory "$remote_path", owner: "runner", mode: 0o700
use_feature "shared"
file "$remote_path/ordinary", source: "ordinary", mode: 0o600
file "$remote_path/private", content: secret("lab/credentials/reverse.whole.age"), mode: 0o600
file "$remote_path/composed", content: concat("value=", secret("lab/credentials/reverse.part.age")), mode: 0o600
RUBY
cat > features/shared.rb <<RUBY
file "$base/shared", source: "shared"
RUBY
printf 'shared-original\n' > features/shared/shared
printf 'remote-original\n' > hosts/lab/ordinary
git init --quiet
GUEST
record 0 age-fixture seed_age_fixture "$workspace" a b
record 0 initial-secrets on_a 'bash -s' <<'GUEST'
set -euo pipefail
printf 'fixture-secret-original\0\377' | dotm secret encrypt hosts/lab/credentials/reverse.whole.age
printf 'fixture-secret-part' | dotm secret encrypt hosts/lab/credentials/reverse.part.age
git add .
git -c user.name=Fixture -c user.email=fixture@example.org commit --quiet -m baseline
GUEST

record 0 unknown-seed remote b "mkdir -p '$remote_path' && printf 'preexisting target\n' > '$remote_path/ordinary'"
record 0 unknown-before state b
record 0 unknown-diff on_a "dotm sync diff --host lab --json '$remote_path/ordinary'"
entry unknown-diff "$remote_path/ordinary" unknown
record 4 unknown-pull on_a "dotm sync pull --host lab --json '$remote_path/ordinary'"
blocked unknown-pull "$remote_path/ordinary"
record 0 unknown-preserved on_a 'git status --porcelain'
test ! -s "$out/unknown-preserved.stdout"
record 0 unknown-after state b
cmp "$out/unknown-before.stdout" "$out/unknown-after.stdout"
record 0 apply-local on_a 'dotm apply --json'
record 0 apply-ssh on_a 'dotm apply --host lab --json'

record 0 local-drift on_a "bash -s -- '$local_path'" <<'GUEST'
set -euo pipefail
path=$1
printf 'workspace-new\n' > hosts/dotm-control/workspace
printf 'target-new\n' > "$path/target"
printf 'same-new\n' | tee hosts/dotm-control/converged > "$path/converged"
printf 'workspace-conflict\n' > hosts/dotm-control/conflict
printf 'target-conflict\n' > "$path/conflict"
GUEST
record 0 local-state-before state a
record 4 unmatched-path on_a "dotm sync diff --json '$local_path/absent'"
jq -e '.entries == [] and .exit_code == 4' "$out/unmatched-path.stdout" >/dev/null
record 0 local-diff on_a 'dotm sync --json'
record 0 local-diff-explicit on_a 'dotm sync diff --json'
cmp "$out/local-diff.stdout" "$out/local-diff-explicit.stdout"
jq -e '.schema_version == 1 and .command == "sync_diff" and .exit_code == 0' "$out/local-diff.stdout" >/dev/null
entry local-diff "$local_path/unchanged" unchanged
entry local-diff "$local_path/workspace" workspace
entry local-diff "$local_path/target" target
entry local-diff "$local_path/converged" converged
entry local-diff "$local_path/conflict" conflict
record 4 local-conflicting-pull on_a "dotm sync pull --json '$local_path'"
blocked local-conflicting-pull "$local_path/conflict"
record 0 local-conflict-preserved on_a "grep -Fx 'workspace-conflict' hosts/dotm-control/conflict && grep -Fx 'original' hosts/dotm-control/target && grep -Fx 'target-conflict' '$local_path/conflict'"
record 0 local-dry-run on_a "dotm sync pull --dry-run --json '$local_path/target'"
entry local-dry-run "$local_path/target" target
single_entry local-dry-run
record 0 local-dry-run-preserved on_a 'grep -Fx original hosts/dotm-control/target'
record 0 local-pull on_a "dotm sync pull --json '$local_path/target'"
record 0 local-pull-preserved on_a "cmp hosts/dotm-control/target '$local_path/target' && grep -Fx 'workspace-conflict' hosts/dotm-control/conflict"
record 0 local-git-diff on_a 'git diff --check && git diff --name-only'
diff <(printf 'hosts/dotm-control/conflict\nhosts/dotm-control/converged\nhosts/dotm-control/target\nhosts/dotm-control/workspace\n') "$out/local-git-diff.stdout"
record 0 local-state-after state a
cmp "$out/local-state-before.stdout" "$out/local-state-after.stdout"

record 0 overwrite-fixture remote a "printf 'manual edit before apply\n' > '$local_path/overwrite'"
record 0 overwrite-warning on_a 'dotm apply --json'
jq -e --arg path "$local_path/overwrite" \
    'any(.hosts[].changes[]; .path == $path and .overwrites_local_changes == true)' \
    "$out/overwrite-warning.stdout" >/dev/null
record 0 overwritten remote a "grep -Fx original '$local_path/overwrite'"

record 0 tree-drift remote a "bash -s -- '$local_path/tree'" <<'GUEST'
set -euo pipefail
path=$1
printf 'new tree contents\0\376' > "$path/nested/existing"
printf 'run this\n' > "$path/nested/added"
chmod 0755 "$path/nested/added"
printf 'excluded\n' > "$path/nested/ignored.tmp"
rm "$path/nested/deleted"
GUEST
record 0 tree-diff on_a "dotm sync diff --json '$local_path/tree'"
entry tree-diff "$local_path/tree/nested/existing" target
entry tree-diff "$local_path/tree/nested/added" added
entry tree-diff "$local_path/tree/nested/deleted" deleted
jq -e 'all(.entries[]; .path | endswith("/ignored.tmp") | not)' "$out/tree-diff.stdout" >/dev/null
record 4 tree-delete-unconfirmed on_a "dotm sync pull --json '$local_path/tree'"
blocked tree-delete-unconfirmed "$local_path/tree/nested/deleted"
record 0 tree-preserved on_a 'test -f hosts/dotm-control/tree/nested/deleted && test ! -e hosts/dotm-control/tree/nested/added && grep -Fx tree-original hosts/dotm-control/tree/nested/existing'
record 0 tree-pull on_a "dotm sync pull --delete --json '$local_path/tree'"
record 0 tree-updated on_a "bash -s -- '$local_path/tree'" <<'GUEST'
set -euo pipefail
source=hosts/dotm-control/tree/nested
cmp "$source/existing" "$1/nested/existing"
cmp "$source/added" "$1/nested/added"
test -x "$source/added"
test ! -e "$source/deleted"
test ! -e "$source/ignored.tmp"
GUEST

record 0 ssh-drift remote b "printf 'remote-new\0\377' > '$remote_path/ordinary'; printf 'shared-remote\n' > '$base/shared'"
record 0 ssh-state-before state b
record 0 ssh-diff on_a "dotm sync diff --host lab --json '$remote_path/ordinary'"
entry ssh-diff "$remote_path/ordinary" target
single_entry ssh-diff
record 0 ssh-pull on_a "dotm sync pull --host lab --json '$remote_path/ordinary'"
record 0 ssh-pull-bytes on_a 'cmp hosts/lab/ordinary <(printf "remote-new\0\377") && grep -Fx shared-original features/shared/shared'
record 4 shared-refused on_a "dotm sync pull --host lab --json '$base/shared'"
blocked shared-refused "$base/shared"
grep -Fq 'dotm-control' "$out/shared-refused.stdout"
record 0 shared-preserved on_a 'grep -Fx shared-original features/shared/shared'
record 0 shared-authorized on_a "dotm sync pull --host lab --allow-shared --json '$base/shared'"
record 0 shared-updated on_a 'grep -Fx shared-remote features/shared/shared'
record 0 local-plan on_a 'dotm plan --json'
jq -e --arg path "$base/shared" 'any(.hosts[].changes[]; .path == $path and .change == "update")' "$out/local-plan.stdout" >/dev/null
record 0 ssh-state-after state b
cmp "$out/ssh-state-before.stdout" "$out/ssh-state-after.stdout"

record 0 generated-drift remote a "printf 'name=manual\n' > '$local_path/rendered'; printf 'manual literal\n' > '$local_path/literal'"
for name in rendered literal; do
    record 4 "$name-refused" on_a "dotm sync pull --json '$local_path/$name'"
    blocked "$name-refused" "$local_path/$name"
done
grep -Fq 'rendered.erb' "$out/rendered-refused.stdout"
grep -Fq 'dotm-control.rb' "$out/literal-refused.stdout"
record 0 generated-preserved on_a 'git diff --exit-code -- hosts/dotm-control.rb hosts/dotm-control/rendered.erb'

runner_home=$(remote a 'getent passwd runner | cut -d: -f6')
record 0 git-drift remote a 'sed -i -e "s/Reverse original/Reverse local author/" -e "s/original@example.org/local@example.org/" ~/.gitconfig'
record 0 git-diff on_a "dotm sync diff --json '~/.gitconfig'"
entry git-diff "$runner_home/.gitconfig" target
single_entry git-diff
record 0 git-pull on_a "dotm sync pull --json '~/.gitconfig'"
record 0 git-updated on_a 'grep -F "Reverse local author" hosts/dotm-control.rb && grep -F "local@example.org" hosts/dotm-control.rb && git diff --check'
record 0 git-build on_a 'dotm build --host dotm-control'
record 0 git-plan on_a 'dotm plan --json'
jq -e --arg path "$runner_home/.gitconfig" 'all(.hosts[].changes[]; .path != $path or .change == "unchanged")' "$out/git-plan.stdout" >/dev/null
record 0 git-baseline on_a 'dotm apply --json'
record 0 git-ambiguous remote a 'printf "\n[user]\n\tname = \"Second name\"\n" >> ~/.gitconfig'
record 4 git-refused on_a "dotm sync pull --json '$runner_home/.gitconfig'"
blocked git-refused "$runner_home/.gitconfig"
record 0 git-preserved on_a '! grep -F "Second name" hosts/dotm-control.rb && grep -F "Reverse local author" hosts/dotm-control.rb'

record 0 private-drift remote b "bash -s -- '$remote_path'" <<'GUEST'
set -euo pipefail
printf 'fixture-secret-replaced\0\376' > "$1/private"
printf 'fixture-secret-composed-edit' > "$1/composed"
GUEST
record 0 private-default-diff on_a "dotm sync diff --host lab --json '$remote_path/private'"
record 4 private-default-pull on_a "dotm sync pull --host lab --json '$remote_path/private'"
blocked private-default-pull "$remote_path/private"
record 4 private-composed-refused on_a "dotm sync pull --host lab --secret --json '$remote_path/composed'"
blocked private-composed-refused "$remote_path/composed"
record 0 private-preserved on_a 'git diff --exit-code -- hosts/lab/credentials'
record 0 private-dry-run on_a "dotm sync pull --host lab --secret --dry-run --json '$remote_path/private'"
record 0 private-dry-preserved on_a 'git diff --exit-code -- hosts/lab/credentials'
record 0 private-pull on_a "dotm sync pull --host lab --secret --json '$remote_path/private'"
record 0 private-workspace on_a 'git diff --exit-code -- hosts/lab.rb hosts/lab/credentials/reverse.part.age && git diff --name-only -- hosts/lab/credentials'
diff <(printf 'hosts/lab/credentials/reverse.whole.age\n') "$out/private-workspace.stdout"
record 0 private-decrypted remote admin-a "sudo -n bash -s -- '$workspace'" <<'GUEST'
set -euo pipefail
cmp <(dotm secret decrypt "$1/hosts/lab/credentials/reverse.whole.age") <(printf 'fixture-secret-replaced\0\376')
GUEST
if grep -alF 'fixture-secret-' "$out"/*.stdout "$out"/*.stderr "$out/commands"; then
    echo 'Synthetic secret bytes appeared in captured command output' >&2
    exit 1
fi
record 0 target-after target_only
printf 'Reverse sync checks passed on local Arch and a pure SSH target.\n'
