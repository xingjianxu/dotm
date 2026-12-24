#!/usr/bin/env bash
# Run on fresh Arch overlays with the same dotm package installed on both guests.
set -euo pipefail
source "$(dirname "$0")/original-fixture.sh"
umask 077

if [[ $# != 1 || ! -f $1/current/ssh_config ]]; then
    echo 'Usage: dev-feature.sh /data/dotm/runs/<fresh-dual-run>' >&2
    exit 2
fi
config=$1/current/ssh_config
out=$(mktemp -d "$1/dev-feature.XXXXXXXX")
echo "Evidence directory $out"

remote() { timeout 35m ssh -T -o BatchMode=yes -o ConnectTimeout=5 -F "$config" "$@"; }
source "$(dirname "$0")/age-fixture.sh"
record() {
    local expected=$1 label=$2 actual=0
    shift 2
    "$@" > "$out/$label.stdout" 2> "$out/$label.stderr" || actual=$?
    printf '%s\t%s\t%s\n' "$label" "$expected" "$actual" | tee -a "$out/status"
    if (( actual != expected )); then
        echo "Unexpected exit status. Inspect $out/$label.{stdout,stderr}" >&2
        return 1
    fi
}

workspace=$(remote a 'mktemp -d /var/tmp/dotm-dev.XXXXXXXX')
on_a() { remote a "cd '$workspace' && $1"; }
target_only() { remote b "test ! -e '$workspace' && ! findmnt -rn -t 9p,virtiofs"; }
run_dotm() {
    local target=''
    if [[ $1 == b ]]; then target='--host lab'; fi
    on_a "dotm $2 $target --json"
}

record 0 b-before target_only
for role in a b; do
    record 0 "$role-version" remote "$role" 'sha256sum /usr/bin/dotm && pacman -Q dotm && uname -r'
    record 0 "$role-bind" remote "admin-$role" 'sudo -n dotm config set host lab'
    record 0 "$role-fixture" remote "$role" 'bash -s' <<'GUEST'
set -euo pipefail
umask 077
[[ ! -e ~/.gitconfig && ! -e ~/.config/gh && ! -e ~/.rustup && ! -e ~/.cargo ]]
printf '[user]\n\tname = Previous\n' > ~/.gitconfig
mkdir -p ~/.config/gh
echo '{"github.com":{"user":"old","oauth_token":"dev-fixture-old"}}' > ~/.config/gh/hosts.yml
GUEST
done
diff <(head -1 "$out/a-version.stdout") <(head -1 "$out/b-version.stdout")

record 0 age-fixture seed_age_fixture "$workspace" a b
on_a 'cat > hosts/lab.rb' <<'RUBY'
default_user "runner"
RUBY
on_a 'cp hosts/lab.rb withdrawn && cat >> hosts/lab.rb' <<'RUBY'
use_feature "builtin/dev",
  git: { name: "Dev", email: "dev@example.org", aliases: { st: "status" },
         extra_config: "[fetch]\nprune = true" },
  gh: { credentials: { "github.com" => { username: "runner", token_secret: "@/secrets/gh.token.age" } },
        extra_config: { editor: "vim", pager: "cat" } }
RUBY

printf 'dev-fixture-new' | record 0 seed on_a 'dotm secret encrypt secrets/gh.token.age'
record 0 build on_a 'dotm build --json --host lab'
digest=$(jq -er '.hosts[0].sha256' "$out/build.stdout")
bundle=$(jq -er '.hosts[0].path' "$out/build.stdout")
on_a "cat -- $(printf '%q' "$bundle")" | zstd -dc > "$out/content.tar"
for role in a b; do
    record 0 "$role-plan" run_dotm "$role" plan
    jq -e '.hosts[0].changes[] | select(.path | endswith("/gh/hosts.yml")) |
        .encrypted_backup and any(.diff[]; .attribute == "content" and
        .before == "redacted" and .after == "redacted")' "$out/$role-plan.stdout" >/dev/null
done

record 0 a-install run_dotm a apply </dev/null &
first=$!
failed=0
record 0 b-install run_dotm b apply </dev/null || failed=1
wait "$first" || failed=1
(( failed == 0 ))
jq -es --arg sha "$digest" 'length == 4 and all(.[]; .hosts[0].bundle_sha256 == $sha)' \
    "$out"/{a,b}-{plan,install}.stdout >/dev/null

for role in a b; do
    record 0 "$role-develop" remote "$role" 'dotm env exec -- bash -s' <<'GUEST'
set -euo pipefail
pacman -Q rustup base-devel nodejs npm typescript typescript-language-server biome pnpm node-gyp \
    git github-cli cmake ninja just jq shellcheck shfmt uv
for tool in cmake ninja just jq shellcheck shfmt uv cargo rustc rust-analyzer node tsc; do
    "$tool" --version
done
[[ $(git config --global user.email) == dev@example.org ]]
[[ $(git config --global alias.st) == status ]]
[[ $(git config --global --bool fetch.prune) == true ]]
export GH_NO_UPDATE_NOTIFIER=1 GH_TELEMETRY=false
[[ $(gh config get editor) == vim && $(gh config get pager) == cat ]]
[[ $(gh auth token --hostname github.com) == dev-fixture-new ]]
for file in ~/.gitconfig ~/.config/gh/{config,hosts}.yml; do
    [[ $(stat -c '%a:%U' "$file") == 600:runner ]]
done
cd "$(mktemp -d)"
echo 'fn main() { println!("42"); }' > probe.rs
rustc probe.rs
[[ $(./probe) == 42 ]]
echo 'const v: number = 42; console.log(v);' > probe.ts
tsc --target es2022 probe.ts
[[ $(node probe.js) == 42 ]]
GUEST
    payload=$(fixture_original_payload "$out/$role-install.stdout" /home/runner/.config/gh/hosts.yml)
    record 1 "$role-backup" remote "admin-$role" "sudo -n grep -aqF dev-fixture- '$payload'"
    record 1 "$role-state" remote "admin-$role" 'sudo -n grep -aqF dev-fixture- /var/lib/dotm/state/state.db'
    record 0 "$role-repeat" run_dotm "$role" apply
    jq -e '.hosts[0] | .actions == [] and all(.changes[]; .change == "unchanged")' \
        "$out/$role-repeat.stdout" >/dev/null
done

# A malformed Git section reaches Git's offline validation, leaving the old file intact.
on_a 'sed -i "s/fetch]/fetch/" hosts/lab.rb'
git_backup=$(fixture_original_payload "$out/b-install.stdout" /home/runner/.gitconfig)
record 0 b-original remote admin-b "sudo -n sha256sum /home/runner/.gitconfig '$git_backup'"
record 1 b-invalid run_dotm b apply
grep -Eq 'validat|bad config' "$out"/b-invalid.{stdout,stderr}
record 0 b-preserved remote admin-b "sudo -n sha256sum /home/runner/.gitconfig '$git_backup'"
cmp "$out/b-original.stdout" "$out/b-preserved.stdout"

on_a 'mv withdrawn hosts/lab.rb'
record 0 withdrawal on_a 'dotm build --host lab --json'
bundle=$(jq -er '.hosts[0].path' "$out/withdrawal.stdout")
on_a "cat -- $(printf '%q' "$bundle")" > "$out/withdraw.bundle"
for role in a b; do
    record 0 "$role-withdraw-plan" run_dotm "$role" plan
    python3 - "$out/withdraw.bundle" "$out/$role-withdraw-plan.stdout" > "$out/$role.frame" <<'PY'
import hashlib, json, sys
from pathlib import Path

bundle = Path(sys.argv[1]).read_bytes()
host, = json.loads(Path(sys.argv[2]).read_text())["hosts"]
digest = hashlib.sha256(bundle).hexdigest()
assert digest == host["bundle_sha256"]
items = host["delete_candidates"]
assert {i["path"] for i in items} == {
    "/home/runner/.gitconfig", "/home/runner/.config/gh/hosts.yml",
    "/home/runner/.config/gh/config.yml", "/home/runner/.cargo/config.toml",
    "/home/runner/.config/dotm/rust-toolchains.json"
}, items
decisions = [dict(path=i["path"], fingerprint=i["fingerprint"], action="delete") for i in items]
header = dict(frame_version=1, expect_sha256=digest, bundle_size=len(bundle), delete_decisions=decisions)
sys.stdout.buffer.write(json.dumps(header).encode() + b"\n" + bundle)
PY
    record 0 "$role-withdraw" remote "admin-$role" 'sudo -n dotm __target --mode apply --json' < "$out/$role.frame"
    record 0 "$role-decrypt-backup" restore_age_fixture "$role" runner .config/gh/hosts.yml
    git_backup=$(fixture_original_payload "$out/$role-install.stdout" /home/runner/.gitconfig)
    record 0 "$role-copy-original" remote "admin-$role" "sudo -n bash -ec 'test ! -e /home/runner/.gitconfig; install -o runner -g runner -m 0600 $git_backup /home/runner/.gitconfig'"
    record 0 "$role-restore" remote "$role" 'bash -s'  <<'GUEST'
set -euo pipefail
[[ ! -e ~/.config/gh/config.yml ]]
[[ ! -e ~/.cargo/config.toml && ! -e ~/.config/dotm/rust-toolchains.json ]]
[[ $(git config --global user.name) == Previous ]]
[[ $(gh auth token --hostname github.com) == dev-fixture-old ]]
pacman -Q git github-cli rustup typescript cmake ninja just jq shellcheck shfmt uv
rustc +stable -V
GUEST
done
record 0 b-after target_only
status=0
grep -arqF dev-fixture- "$out" || status=$?
[[ $status == 1 ]]
echo 'dev feature acceptance passed on both Arch guests.'
