#!/usr/bin/env bash
set -euo pipefail
source "$(dirname "$0")/original-fixture.sh"
umask 077

if [[ $# != 1 || ! -f $1/current/ssh_config ]]; then
    echo 'Usage: git-module.sh /data/dotm/runs/<fresh-dual-run>' >&2
    exit 2
fi

config=$1/current/ssh_config
out=$(mktemp -d "$1/git-module.XXXXXXXX")
printf 'Evidence directory %s\n' "$out"

remote() { timeout 180 ssh -T -o BatchMode=yes -o ConnectTimeout=5 -F "$config" "$@"; }
source "$(dirname "$0")/age-fixture.sh"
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
    remote b "test ! -e '$workspace' && ! findmnt -rn -t 9p,virtiofs"
}
record 0 b-target-before target_only

for role in a b; do
    record 0 "$role-fixture" remote "$role" 'bash -s' <<'GUEST'
set -euo pipefail
shopt -s nullglob
backups=("$HOME"/.gitconfig.bak*)
[[ ! -e ~/.gitconfig && ${#backups[@]} == 0 ]]
backups=("$HOME"/.git-credentials.bak*)
[[ ! -e ~/.git-credentials && ${#backups[@]} == 0 ]]
printf '%s\n' 'https://retired:fixture-retired@git.example.org' > ~/.git-credentials
chmod 0600 ~/.git-credentials
printf '[user]\n\tname = Before dotm\n' > ~/.gitconfig
chmod 0640 ~/.gitconfig
GUEST
    record 0 "$role-host" root_guest "$role" 'dotm config set host lab'
done

record 0 a-workspace on_a 'mkdir -p hosts features'
record 0 age-fixture seed_age_fixture "$workspace" a b
on_a 'cat > features/git_defaults.rb' <<'RUBY'
use_module "dev/git", name: "Default", default_branch: "topic/main",
  aliases: { gone: "branch", st: "status" }
RUBY

write_host() {
    local extra=$1
    on_a 'cat > hosts/lab.rb' <<RUBY
default_user "runner", nopasswd: false
use_feature "git_defaults"

use_module "dev/git", name: 'Runner "QA" # Test', email: "runner@example.org",
  editor: "vim -n", aliases: { gone: nil, st: "status --short" },
  extra_config: '$extra'
RUBY
    if [[ ${2-} == credentials ]]; then
        on_a 'cat >> hosts/lab.rb' <<'RUBY'
use_module "dev/git",
  credential_helpers: {
    default: :cache, "blocked.example.org" => :none,
    "git.example.org" => :store, "keyring.example.org" => :libsecret
  },
  credentials: {
    "git.example.org" => { username: "runner@example.org", token_secret: "@/secrets/git.token.age" }
  }
RUBY
    fi
}

build_bundle() {
    local label=$1 path
    record 0 "$label-build" on_a 'dotm build --json --host lab'
    path=$(jq -er '.hosts[0].path' "$out/$label-build.stdout")
    on_a "cat -- $(printf '%q' "$path")" > "$out/$label.bundle"
}

frame() {
    local label=$1
    python3 - "$out/$label-build.stdout" "$out/$label.bundle" "${2-}" > "$out/$label.frame" <<'PY'
import hashlib
import json
import sys
from pathlib import Path

build = json.loads(Path(sys.argv[1]).read_text())["hosts"][0]
bundle = Path(sys.argv[2]).read_bytes()
digest = hashlib.sha256(bundle).hexdigest()
assert digest == build["sha256"]
decisions = []
if sys.argv[3]:
    host, = json.loads(Path(sys.argv[3]).read_text())["hosts"]
    assert host["bundle_sha256"] == digest, host
    items = host["delete_candidates"]
    assert {Path(item["path"]).name for item in items} == {".gitconfig", ".git-credentials"}, items
    decisions = [
        dict(path=item["path"], fingerprint=item["fingerprint"], action="delete")
        for item in items
    ]
header = dict(frame_version=1, expect_sha256=digest, bundle_size=len(bundle), delete_decisions=decisions)
sys.stdout.buffer.write(json.dumps(header).encode() + b"\n" + bundle)
PY
}

snapshot() {
    remote "$1" 'cd && stat -c "%a %U:%G %i %n" .gitconfig .git-credentials && sha256sum .gitconfig'
}

check_config() {
    remote "$1" 'bash -s' <<'GUEST'
set -euo pipefail
shopt -s nullglob
[[ $(stat -c '%a:%U' ~/.gitconfig) == 600:runner ]]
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

check_credentials() {
    remote "$1" 'bash -s' <<'GUEST'
set -euo pipefail
umask 077
shopt -s nullglob
[[ $(stat -c '%a:%U' ~/.git-credentials) == 600:runner ]]
probe=$(mktemp -d)
export XDG_CACHE_HOME="$probe/cache" XDG_CONFIG_HOME="$probe/config" GIT_TERMINAL_PROMPT=0
trap 'git credential-cache exit; rm -rf -- "$probe"' EXIT

git_query() { printf 'protocol=https\nhost=%s\n\n' "$1"; }
git_expect() { git_query "$1" | git -c core.askPass=/bin/false credential fill | grep -Fxq "password=$2"; }
git_approve() {
    printf 'protocol=https\nhost=%s\nusername=runner\npassword=%s\n\n' "$1" "$2"
}

[[ $(git config --global --get-urlmatch credential.helper https://git.example.org) == 'store --file ~/.git-credentials' ]]
[[ $(git config --global --get-urlmatch credential.helper https://keyring.example.org) == libsecret ]]
git_expect git.example.org 'fixture-token:@%/é'
git_query git.example.org | git -c core.askPass=/bin/false credential fill | grep -Fxq 'username=runner@example.org'

git_approve cache.example.org fixture-cache | git credential approve
git_expect cache.example.org fixture-cache
git_approve blocked.example.org fixture-blocked |
    git -c credential.https://blocked.example.org.helper=cache credential approve
if git_expect blocked.example.org fixture-blocked 2>/dev/null; then
    echo 'Disabled helper fell back to cache' >&2
    exit 1
fi

mkdir -p "$XDG_CONFIG_HOME/git"
printf '%s\n' 'https://xdg:fixture-xdg@git.example.org' > "$XDG_CONFIG_HOME/git/credentials"
if printf 'protocol=https\nhost=git.example.org\nusername=xdg\n\n' |
    git -c core.askPass=/bin/false credential fill > /dev/null 2>&1; then
    echo 'Managed store consulted the XDG credentials file' >&2
    exit 1
fi
GUEST
}

write_host $'[fetch\n  prune = true'
record 0 a-old snapshot a
record 1 a-invalid-before-apply on_a 'dotm apply --json'
rg -q 'validat|bad config' "$out/a-invalid-before-apply.stdout" "$out/a-invalid-before-apply.stderr"
record 0 a-old-after-invalid snapshot a
cmp "$out/a-old.stdout" "$out/a-old-after-invalid.stdout"
record 0 a-invalid-no-backup remote a 'shopt -s nullglob; files=("$HOME"/.gitconfig.bak*); [[ ${#files[@]} == 0 ]]'

# Seed the previous managed file identity before applying the renamed declaration.
on_a 'cat > hosts/lab.rb' <<'RUBY'
default_user "runner", nopasswd: false
file "~/.gitconfig", mode: 0o600, content: "# Managed by dotm (builtin/development/git)\n[user]\n  name = Previous module\n"
RUBY
record 0 a-previous-module on_a 'dotm apply --json'

write_host $'[fetch]\n  prune = true' credentials
printf 'fixture-token:@%%/é\r\n' | record 0 a-token on_a 'dotm secret encrypt secrets/git.token.age'
build_bundle valid
frame valid
record 0 a-first-apply on_a 'dotm apply --json'
record 0 b-first-apply root_guest b 'dotm __target --mode apply --json' < "$out/valid.frame"
jq -e '.hosts[0].packages.official == ["git"]' "$out/b-first-apply.stdout" >/dev/null
for role in a b; do
    record 0 "$role-first-snapshot" snapshot "$role"
done
record 0 a-repeat-apply on_a 'dotm apply --json'
record 0 b-repeat-apply root_guest b 'dotm __target --mode apply --json' < "$out/valid.frame"
record 0 a-repeat-plan on_a 'dotm plan --json'
record 0 b-repeat-plan root_guest b 'dotm __target --mode plan --json' < "$out/valid.frame"
digest=$(jq -er '.hosts[0].sha256' "$out/valid-build.stdout")
for role in a b; do
    config_report=$out/$role-first-apply.stdout
    [[ $role == b ]] || config_report=$out/a-previous-module.stdout
    git_payload=$(fixture_original_payload "$config_report" /home/runner/.gitconfig)
    credentials_payload=$(fixture_original_payload "$out/$role-first-apply.stdout" /home/runner/.git-credentials)
    record 0 "$role-original-config" root_guest "$role" "cmp '$git_payload' -" < <(printf '[user]\n\tname = Before dotm\n')
    record 1 "$role-ciphertext" root_guest "$role" "grep -aFq fixture-retired '$credentials_payload'"
    record 0 "$role-effective" check_config "$role"
    record 0 "$role-credentials" check_credentials "$role"
    record 0 "$role-repeat-snapshot" snapshot "$role"
    cmp "$out/$role-first-snapshot.stdout" "$out/$role-repeat-snapshot.stdout"
    jq -e --arg digest "$digest" '.hosts[0] |
      .bundle_sha256 == $digest and
      ((.packages.official // []) | length == 0) and
      (.changes | length == 2 and all(.kind == "file" and .change == "unchanged"))' \
        "$out/$role-repeat-plan.stdout" >/dev/null
    jq -e --arg digest "$digest" '.hosts[0].bundle_sha256 == $digest' "$out/$role-first-apply.stdout" >/dev/null
done

write_host $'[fetch]\n  prune = "unclosed' credentials
build_bundle invalid
frame invalid
record 0 b-managed snapshot b
record 1 b-invalid-update root_guest b 'dotm __target --mode apply --json' < "$out/invalid.frame"
rg -q 'validat|bad config' "$out/b-invalid-update.stdout" "$out/b-invalid-update.stderr"
record 0 b-managed-after-invalid snapshot b
cmp "$out/b-managed.stdout" "$out/b-managed-after-invalid.stdout"
record 0 b-effective-after-invalid check_config b

write_host $'[fetch]\n  prune = true' credentials
printf 'fixture-malformed\0' | record 0 a-invalid-token on_a 'dotm secret encrypt secrets/git.token.age'
build_bundle invalid-token
frame invalid-token
record 3 b-invalid-token root_guest b 'dotm __target --mode apply --json' < "$out/invalid-token.frame"
rg -q 'url_userinfo' "$out/b-invalid-token.stdout" "$out/b-invalid-token.stderr"
record 0 b-after-invalid-token snapshot b
cmp "$out/b-managed.stdout" "$out/b-after-invalid-token.stdout"
record 0 b-credentials-after-invalid check_credentials b

remote b "printf 'protocol=https\nhost=git.example.org\n\n' | git credential reject"
record 0 b-store-drift remote b 'test ! -s ~/.git-credentials'
record 0 b-store-reapply root_guest b 'dotm __target --mode apply --json' < "$out/valid.frame"
record 0 b-store-restored check_credentials b

on_a 'printf "# Git module withdrawn\n" > hosts/lab.rb'
build_bundle withdrawn
frame withdrawn
for role in a b; do
    record 0 "$role-withdrawal-plan" root_guest "$role" 'dotm __target --mode plan --json' < "$out/withdrawn.frame"
done
for role in a b; do
    frame withdrawn "$out/$role-withdrawal-plan.stdout"
    record 0 "$role-withdrawal" root_guest "$role" 'dotm __target --mode apply --json' < "$out/withdrawn.frame"
    credentials_payload=$(fixture_original_payload "$out/$role-first-apply.stdout" /home/runner/.git-credentials)
    record 0 "$role-check-backup-content" root_guest "$role" \
        "bash -ec 'dotm secret decrypt $credentials_payload | sha256sum'"
    [[ $(cut -d' ' -f1 "$out/$role-check-backup-content.stdout") == $(printf '%s\n' 'https://retired:fixture-retired@git.example.org' | sha256sum | cut -d' ' -f1) ]]
    record 0 "$role-decrypt-backup" restore_age_fixture "$role" runner .git-credentials
    config_report=$out/$role-first-apply.stdout
    [[ $role == b ]] || config_report=$out/a-previous-module.stdout
    git_payload=$(fixture_original_payload "$config_report" /home/runner/.gitconfig)
    record 0 "$role-copy-original" root_guest "$role" "bash -ec 'test ! -e /home/runner/.gitconfig; install -o runner -g runner -m 0600 $git_payload /home/runner/.gitconfig'"
    record 0 "$role-restored" remote "$role" 'bash -s'  <<'GUEST'
set -euo pipefail
umask 077
test "$(git config --global --get user.name)" = "Before dotm"
[[ $(stat -c '%a:%U' ~/.git-credentials) == 600:runner ]]
cmp ~/.git-credentials <(printf '%s\n' 'https://retired:fixture-retired@git.example.org')
pacman -Q git
GUEST
done
record 0 b-target-after target_only
if rg -aq 'fixture-(token|malformed|retired)' "$out"; then
    echo 'Sensitive fixture appeared in Git module evidence' >&2
    exit 1
fi

printf 'Git module acceptance passed on both Arch guests.\n'
