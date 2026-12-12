#!/usr/bin/env bash
set -euo pipefail
umask 077

if [[ $# != 1 || ! -f $1/current/ssh_config ]]; then
    echo 'Usage: gh-module.sh /data/dotm/runs/<fresh-dual-run>' >&2
    exit 2
fi

config=$1/current/ssh_config
out=$(mktemp -d "$1/gh-module.XXXXXXXX")
printf 'Evidence directory %s\n' "$out"

remote() { timeout 180 ssh -T -o BatchMode=yes -o ConnectTimeout=5 -F "$config" "$@"; }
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

workspace=$(remote a 'mktemp -d /var/tmp/dotm-gh.XXXXXXXX')
on_a() { remote a "cd '$workspace' && $1"; }
target_only() { remote b "! command -v ruby && test ! -e '$workspace' && ! findmnt -rn -t 9p,virtiofs"; }
apply_a() { on_a 'dotm apply --sudo --json'; }
apply_b() { on_a 'dotm apply --host lab --sudo --json'; }

record 0 b-target-before target_only
for role in a b; do
    record 0 "$role-version" remote "$role" 'sha256sum /usr/bin/dotm && uname -r && pacman -Q dotm'
    record 0 "$role-unconfigured" remote "$role" 'test ! -e ~/.config/gh && ! pacman -Qq github-cli'
    record 0 "$role-bind" remote "admin-$role" 'sudo -n dotm config set host lab'
done
diff <(head -n 1 "$out/a-version.stdout") <(head -n 1 "$out/b-version.stdout")

on_a 'mkdir -p hosts && cat > hosts/lab.rb' <<'RUBY'
default_user "runner"
use_module "dev/gh"
RUBY
record 0 a-install apply_a
record 0 b-install apply_b
for role in a b; do
    record 0 "$role-install-only" remote "$role" 'gh --version && test ! -e ~/.config/gh'
    record 0 "$role-old-config" remote "$role" 'bash -s' <<'GUEST'
set -euo pipefail
umask 077
mkdir -p ~/.config/gh
printf '%s\n' '{"github.com":{"user":"old","oauth_token":"gh-fixture-retired","users":{"old":{"oauth_token":"gh-fixture-retired"}}}}'     > ~/.config/gh/hosts.yml
GUEST
done

on_a 'mkdir -p hosts/lab/keys/users keys/admins && dotm key init > hosts/lab/keys/users/runner.pub'
remote b 'dotm key init' | on_a 'cat > keys/admins/target-b.pub'

write_host() {
    local mode=$1
    on_a 'cat > hosts/lab.rb' <<'RUBY'
default_user "runner"
age_key user: "runner"
age_recipient "gh.cloud", user: "runner", admin: "target-b"
age_recipient "gh.server", user: "runner", admin: "target-b"
RUBY
    if [[ $mode == withdrawn ]]; then
        return
    fi
    on_a 'cat >> hosts/lab.rb' <<'RUBY'
use_module "dev/gh", credentials: {
  "github.com" => { username: "runner", token_secret: "gh.cloud" },
RUBY
    if [[ $mode == full ]]; then
        on_a 'cat >> hosts/lab.rb' <<'RUBY'
  "github.example.org" => { username: "enterprise-runner", token_secret: "gh.server" }
RUBY
    fi
    on_a 'cat >> hosts/lab.rb' <<'RUBY'
}, extra_config: { editor: "nvim -f", pager: "cat", browser: "firefox" }
RUBY
}

secret_set() { on_a "dotm secret set --host lab --user runner $1"; }

snapshot() {
    remote "$1" 'cd ~/.config/gh && stat -c "%a %U:%G %i %n" hosts.yml'
}

probe() {
    remote "$1" "bash -s -- '$2'" <<'GUEST'
set -euo pipefail
unset GH_CONFIG_DIR XDG_CONFIG_HOME GH_HOST GH_TOKEN GITHUB_TOKEN GH_ENTERPRISE_TOKEN GITHUB_ENTERPRISE_TOKEN
export GH_TELEMETRY=false GH_NO_UPDATE_NOTIFIER=1
case $1 in
    initial) token=gh-fixture-cloud ;;
    rotated|single) token=gh-fixture-rotated ;;
    restored) token=gh-fixture-retired ;;
esac
[[ $(gh auth token --hostname github.com) == "$token" ]]
if [[ $1 == restored ]]; then
    test ! -e ~/.config/gh/config.yml
    exit
fi
[[ $(gh config get editor) == "nvim -f" ]]
[[ $(gh config get pager) == cat ]]
[[ $(gh config get browser) == firefox ]]
[[ $(stat -c '%a:%U' ~/.config/gh) == 700:runner ]]
[[ $(stat -c '%a:%U' ~/.config/gh/hosts.yml) == 600:runner ]]
[[ $(stat -c '%a:%U' ~/.config/gh/config.yml) == 600:runner ]]
if [[ $1 == single ]]; then
    ! gh auth token --hostname github.example.org >/dev/null 2>&1
else
    [[ $(gh auth token --hostname github.example.org) == 'gh-fixture-server:"\' ]]
fi
[[ $(GH_TOKEN=gh-fixture-env gh auth token --hostname github.com) == gh-fixture-env ]]
unset token
GUEST
}

write_host full
printf 'gh-fixture-server:"\\\r\n' | record 0 seed-server secret_set gh.server
record 0 b-before-invalid snapshot b
for invalid in empty whitespace newline control; do
    case $invalid in
        empty) value='' ;;
        whitespace) value='gh-fixture-bad token' ;;
        newline) value=$'gh-fixture-bad\nline' ;;
        control) value=$'gh-fixture-bad\177' ;;
    esac
    printf '%s' "$value" | record 0 "seed-invalid-$invalid" secret_set gh.cloud
    record 1 "b-invalid-$invalid" apply_b
    rg -q 'output redacted for sensitive file' "$out/b-invalid-$invalid.stderr"
    record 0 "b-after-invalid-$invalid" snapshot b
    cmp "$out/b-before-invalid.stdout" "$out/b-after-invalid-$invalid.stdout"
done
record 0 b-no-invalid-backup remote b 'bash -s' <<'GUEST'
set -euo pipefail
test ! -e ~/.config/gh/hosts.yml.bak
test "$(gh auth token --hostname github.com)" = gh-fixture-retired
GUEST

printf '%s\n' gh-fixture-cloud | record 0 seed-cloud secret_set gh.cloud
build_bundle() {
    local label=$1 path
    record 0 "$label-build" on_a 'dotm build --host lab'
    path=$(jq -er '.path' "$out/$label-build.stdout")
    on_a "cat -- $(printf '%q' "$path")" > "$out/$label.bundle"
}

build_bundle initial
digest=$(jq -er '.sha256' "$out/initial-build.stdout")
printf '%s  %s\n' "$digest" "$out/initial.bundle" | sha256sum --check --status
record 0 a-plan on_a 'dotm plan --sudo --json'
record 0 b-plan on_a 'dotm plan --host lab --sudo --json'
record 0 a-apply apply_a
record 0 b-apply apply_b
for role in a b; do
    jq -es --arg sha "$digest" 'length == 2 and all(.[]; .hosts[0].bundle_sha256 == $sha)' \
        "$out/$role-apply.stdout" "$out/$role-plan.stdout" >/dev/null
    jq -e '.hosts[0].changes[] | select(.path | endswith("/hosts.yml")) |
        .encrypted_backup and any(.diff[];
            .attribute == "content" and .before == "redacted" and .after == "redacted")' \
        "$out/$role-plan.stdout" >/dev/null
    record 0 "$role-effective" probe "$role" initial
    record 1 "$role-backup" remote "$role" 'grep -aFq gh-fixture-retired ~/.config/gh/hosts.yml.bak'
    record 0 "$role-redacted-state" remote "admin-$role" 'sudo -n bash -s' <<'GUEST'
status=0
grep -aqF gh-fixture- /var/lib/dotm/state.db || status=$?
test "$status" -eq 1
GUEST
    record 0 "$role-initial-snapshot" snapshot "$role"
done

record 0 a-repeat apply_a
record 0 b-repeat apply_b
for role in a b; do
    record 0 "$role-repeat-snapshot" snapshot "$role"
    cmp "$out/$role-initial-snapshot.stdout" "$out/$role-repeat-snapshot.stdout"
done

printf '%s\n' gh-fixture-rotated | record 0 seed-rotation secret_set gh.cloud
record 0 a-rotate apply_a
record 0 b-rotate apply_b
for role in a b; do
    record 0 "$role-rotated" probe "$role" rotated
    record 0 "$role-single-backup" remote "$role" 'test ! -e ~/.config/gh/hosts.yml.bak.1'
done

write_host single
record 0 a-drop-site apply_a
record 0 b-drop-site apply_b
for role in a b; do
    record 0 "$role-single" probe "$role" single
done

write_host withdrawn
record 0 a-withdraw-plan on_a 'dotm plan --sudo --json'
record 0 b-withdraw-plan on_a 'dotm plan --host lab --sudo --json'
build_bundle withdrawn

for role in a b; do
    python3 - "$out/withdrawn.bundle" "$out/$role-withdraw-plan.stdout" > "$out/$role-withdrawn.frame" <<'PY'
import hashlib
import json
import sys
from pathlib import Path

bundle = Path(sys.argv[1]).read_bytes()
host, = json.loads(Path(sys.argv[2]).read_text())["hosts"]
digest = hashlib.sha256(bundle).hexdigest()
assert host["bundle_sha256"] == digest
items = host["delete_candidates"]
assert {Path(item["path"]).name for item in items} == {"config.yml", "hosts.yml"}
decisions = [
    dict(path=item["path"], fingerprint=item["fingerprint"], action="delete")
    for item in items
]
header = dict(frame_version=1, expect_sha256=digest, bundle_size=len(bundle), delete_decisions=decisions)
sys.stdout.buffer.write(json.dumps(header).encode() + b"\n" + bundle)
PY
    record 0 "$role-withdrawn" remote "admin-$role" 'sudo -n dotm apply --bundle - --json' < "$out/$role-withdrawn.frame"
    record 0 "$role-restored-backup" remote "$role" 'bash -s' <<'GUEST'
set -euo pipefail
test ! -e ~/.config/gh/hosts.yml
test ! -e ~/.config/gh/config.yml
dotm decrypt ~/.config/gh/hosts.yml.bak -o ~/.config/gh/hosts.yml
test "$(stat -c '%a:%U' ~/.config/gh/hosts.yml)" = 600:runner
pacman -Q github-cli
GUEST
    record 0 "$role-restored-login" probe "$role" restored
done

record 0 b-target-after target_only
zstd -dc -- "$out/initial.bundle" > "$out/initial.tar"
scan_status=0
rg -aq 'gh-fixture-(retired|cloud|server|bad|rotated|env)' "$out" || scan_status=$?
if (( scan_status != 1 )); then
    echo 'GitHub CLI module evidence failed the plaintext scan' >&2
    exit 1
fi
printf 'GitHub CLI module acceptance passed on both Arch guests.\n'
