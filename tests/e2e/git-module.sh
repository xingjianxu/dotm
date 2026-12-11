#!/usr/bin/env bash
set -euo pipefail
umask 077

if [[ $# != 1 || ! -f $1/current/ssh_config ]]; then
    echo 'Usage: git-module.sh /data/dotm/runs/<fresh-dual-run>' >&2
    exit 2
fi

config=$1/current/ssh_config
out=$(mktemp -d "$1/git-module.XXXXXXXX")
printf 'Evidence directory %s\n' "$out"

remote() { timeout 180 ssh -T -o BatchMode=yes -o ConnectTimeout=5 -F "$config" "$@"; }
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

workspace=$(remote a 'mktemp -d /var/tmp/dotm-git.XXXXXXXX')
on_a() { remote a "cd '$workspace' && $1"; }

record 0 a-version remote a 'sha256sum /usr/bin/dotm && pacman -Q dotm git && uname -r && ruby --disable-gems -rerb -e "puts RUBY_VERSION"'
record 0 b-version remote b '! command -v git && sha256sum /usr/bin/dotm && pacman -Q dotm && uname -r'
diff <(head -n 1 "$out/a-version.stdout") <(head -n 1 "$out/b-version.stdout")
target_only() {
    remote b "! command -v ruby && test ! -e '$workspace' && ! findmnt -rn -t 9p,virtiofs"
}
record 0 b-target-before target_only

for role in a b; do
    record 0 "$role-fixture" remote "$role" 'bash -s' <<'GUEST'
set -euo pipefail
shopt -s nullglob
backups=("$HOME"/.gitconfig.bak*)
[[ ! -e ~/.gitconfig && ${#backups[@]} == 0 ]]
printf '[user]\n\tname = Before dotm\n' > ~/.gitconfig
chmod 0640 ~/.gitconfig
GUEST
    record 0 "$role-host" root_guest "$role" 'dotm config set host lab'
done

record 0 a-workspace on_a 'mkdir hosts features'
on_a 'cat > features/git_defaults.rb' <<'RUBY'
use_module "development/git", name: "Default", default_branch: "topic/main",
  aliases: { gone: "branch", st: "status" }
RUBY

write_host() {
    local extra=$1
    on_a 'cat > hosts/lab.rb' <<RUBY
default_user "runner"
use_feature "git_defaults"

use_module "development/git", name: 'Runner "QA" # Test', email: "runner@example.org",
  editor: "vim -n", aliases: { gone: nil, st: "status --short" },
  extra_config: '$extra'
RUBY
}

build_bundle() {
    local label=$1 path
    record 0 "$label-build" on_a 'dotm build --host lab'
    path=$(jq -er '.path' "$out/$label-build.stdout")
    on_a "cat -- $(printf '%q' "$path")" > "$out/$label.bundle"
}

frame() {
    local label=$1
    python3 - "$out/$label-build.stdout" "$out/$label.bundle" "${2-}" > "$out/$label.frame" <<'PY'
import hashlib
import json
import sys
from pathlib import Path

build = json.loads(Path(sys.argv[1]).read_text())
bundle = Path(sys.argv[2]).read_bytes()
digest = hashlib.sha256(bundle).hexdigest()
assert digest == build["sha256"]
decisions = []
if sys.argv[3]:
    host, = json.loads(Path(sys.argv[3]).read_text())["hosts"]
    assert host["bundle_sha256"] == digest, host
    item, = host["delete_candidates"]
    assert item["path"].endswith("/.gitconfig"), item
    decisions.append(dict(path=item["path"], fingerprint=item["fingerprint"], action="delete"))
header = dict(frame_version=1, expect_sha256=digest, bundle_size=len(bundle), delete_decisions=decisions)
sys.stdout.buffer.write(json.dumps(header).encode() + b"\n" + bundle)
PY
}

snapshot() {
    remote "$1" 'cd && stat -c "%a %U:%G %i" .gitconfig && sha256sum .gitconfig'
}

check_config() {
    remote "$1" 'bash -s' <<'GUEST'
set -euo pipefail
shopt -s nullglob
[[ $(stat -c '%a:%U' ~/.gitconfig) == 600:runner ]]
backups=("$HOME"/.gitconfig.bak*)
[[ ${#backups[@]} == 1 && ${backups[0]} == "$HOME/.gitconfig.bak" ]]
mode=$(stat -c '%a' ~/.gitconfig.bak)
(( (8#$mode & ~0640) == 0 ))
[[ $(stat -c '%U' ~/.gitconfig.bak) == runner ]]
cmp ~/.gitconfig.bak <(printf '[user]\n\tname = Before dotm\n')
[[ $(git config --global --get user.name) == 'Runner "QA" # Test' ]]
[[ $(git config --global --get user.email) == runner@example.org ]]
[[ $(git config --global --get core.editor) == 'vim -n' ]]
[[ $(git config --global --get alias.st) == 'status --short' ]]
if git config --global --get alias.gone; then
    echo 'Canceled alias remains in Git configuration' >&2
    exit 1
fi
[[ $(git config --global --type bool --get fetch.prune) == true ]]
repo=$(mktemp -d)
git init -q "$repo"
[[ $(git -C "$repo" symbolic-ref HEAD) == refs/heads/topic/main ]]
git -C "$repo" st
pacman -Q git
git config --global --show-origin --list
GUEST
}

write_host $'[fetch\n  prune = true'
record 0 a-old snapshot a
record 1 a-invalid-before-apply on_a 'dotm apply --sudo --json'
rg -q 'validat|bad config' "$out/a-invalid-before-apply.stdout" "$out/a-invalid-before-apply.stderr"
record 0 a-old-after-invalid snapshot a
cmp "$out/a-old.stdout" "$out/a-old-after-invalid.stdout"
record 0 a-invalid-no-backup remote a 'shopt -s nullglob; files=("$HOME"/.gitconfig.bak*); [[ ${#files[@]} == 0 ]]'

write_host $'[fetch]\n  prune = true'
build_bundle valid
frame valid
record 0 a-first-apply on_a 'dotm apply --sudo --json'
record 0 b-first-apply root_guest b 'dotm apply --bundle - --json' < "$out/valid.frame"
jq -e '.hosts[0].packages.official == ["git"]' "$out/b-first-apply.stdout" >/dev/null
for role in a b; do
    record 0 "$role-first-snapshot" snapshot "$role"
done
record 0 a-repeat-apply on_a 'dotm apply --sudo --json'
record 0 b-repeat-apply root_guest b 'dotm apply --bundle - --json' < "$out/valid.frame"
record 0 a-repeat-plan on_a 'dotm plan --sudo --json'
record 0 b-repeat-plan root_guest b 'dotm plan --bundle - --json' < "$out/valid.frame"
digest=$(jq -er '.sha256' "$out/valid-build.stdout")
for role in a b; do
    record 0 "$role-effective" check_config "$role"
    record 0 "$role-repeat-snapshot" snapshot "$role"
    cmp "$out/$role-first-snapshot.stdout" "$out/$role-repeat-snapshot.stdout"
    jq -e --arg digest "$digest" '.hosts[0] |
      .bundle_sha256 == $digest and
      ((.packages.official // []) | length == 0) and
      (.changes | length == 1 and all(.kind == "file" and .change == "unchanged"))' \
        "$out/$role-repeat-plan.stdout" >/dev/null
    jq -e --arg digest "$digest" '.hosts[0].bundle_sha256 == $digest' "$out/$role-first-apply.stdout" >/dev/null
done

write_host $'[fetch]\n  prune = "unclosed'
build_bundle invalid
frame invalid
record 0 b-managed snapshot b
record 1 b-invalid-update root_guest b 'dotm apply --bundle - --json' < "$out/invalid.frame"
rg -q 'validat|bad config' "$out/b-invalid-update.stdout" "$out/b-invalid-update.stderr"
record 0 b-managed-after-invalid snapshot b
cmp "$out/b-managed.stdout" "$out/b-managed-after-invalid.stdout"
record 0 b-effective-after-invalid check_config b

on_a 'printf "# Git module withdrawn\n" > hosts/lab.rb'
build_bundle withdrawn
frame withdrawn
for role in a b; do
    record 0 "$role-withdrawal-plan" root_guest "$role" 'dotm plan --bundle - --json' < "$out/withdrawn.frame"
done
for role in a b; do
    frame withdrawn "$out/$role-withdrawal-plan.stdout"
    record 0 "$role-withdrawal" root_guest "$role" 'dotm apply --bundle - --json' < "$out/withdrawn.frame"
    record 0 "$role-restored" remote "$role" 'set -e; test ! -e ~/.gitconfig; mv ~/.gitconfig.bak ~/.gitconfig; test "$(git config --global --get user.name)" = "Before dotm"; pacman -Q git'
done
record 0 b-target-after target_only

printf 'Git module acceptance passed on both Arch guests.\n'
