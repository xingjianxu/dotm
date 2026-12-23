#!/usr/bin/env bash
set -euo pipefail

scratch=$(mktemp -d)
trap 'rm -rf -- "$scratch"' EXIT
export HOME=$scratch/home XDG_CONFIG_HOME=$scratch/config XDG_DATA_HOME=$scratch/data
export XDG_CACHE_HOME=$scratch/cache TMPDIR=$scratch/tmp
export GIT_CONFIG_NOSYSTEM=1 GIT_CONFIG_GLOBAL=/dev/null
mkdir -p "$HOME" "$TMPDIR" "$scratch/workspace/hosts/nested"
cd "$scratch/workspace"
[[ $(ruby --disable-gems -rerb -e 'puts RUBY_VERSION') == 3.4.* ]]
git init -q
printf '/.current/\n' >.gitignore
cat >hosts/lab.rb <<'RUBY'
file "/etc/dotm-check-fixture", content: secret("@/secrets/used.age"), mode: 0o600
RUBY
cat >hosts/nested/host.rb <<'RUBY'
STDERR.puts "warning: check fixture belongs to nested"
file "/etc/dotm-check-nested", content: "nested\n", mode: 0o644
RUBY

step() {
    local expected=$1 name=$2 actual=0
    shift 2
    dotm check --json "$@" >"$scratch/$name.json" 2>"$scratch/$name.stderr" || actual=$?
    if [[ $actual != "$expected" ]]; then
        printf '%s: expected exit %s, got %s\n' "$name" "$expected" "$actual" >&2
        cat "$scratch/$name.json" "$scratch/$name.stderr" >&2
        return 1
    fi
    jq -e --argjson expected "$expected" '
      .schema_version == 1 and .command == "check" and .exit_code == $expected
    ' "$scratch/$name.json" >/dev/null
}

dotm secret key init --identity "$scratch/fixture-age.txt" >"$scratch/recipient"
printf 'fixture-plaintext-used\n' | dotm secret encrypt secrets/used.age
printf 'fixture-plaintext-orphan\n' | dotm secret encrypt secrets/orphan.age
rm -f "$scratch/fixture-age.txt"
git add .
index_before=$(sha256sum .git/index)

step 0 all
jq -e '
    ([.hosts[].host] == ["lab", "nested"])
    and all(.hosts[]; .exit_code == 0)
    and any(.hosts[]; .host == "nested" and (.warnings | tostring | contains("check fixture belongs to nested")))
    and all(.hosts[] | select(.host == "lab"); (.warnings | tostring | contains("check fixture belongs to nested") | not))
    and .secrets.total == 2 and .secrets.referenced == 1
    and .secrets.recipient_verification == "unverified"
    and .secrets.orphans == ["secrets/orphan.age"]
' "$scratch/all.json" >/dev/null
if grep -Fq 'check fixture belongs to nested' "$scratch/all.stderr" ||
    grep -Fq 'fixture-plaintext-' "$scratch/all.json"; then
    printf '%s\n' 'Workspace check exposed an unscoped warning or fixture plaintext.' >&2
    exit 1
fi
step 1 strict --strict
step 0 subset --host lab --strict
jq -e '([.hosts[].host] == ["lab"]) and ((.secrets.orphans // []) == [])' "$scratch/subset.json" >/dev/null
step 0 build --host lab --build
test ! -d "$XDG_CACHE_HOME/dotm"
test "$(sha256sum .git/index)" = "$index_before"

printf '# conflicts with hosts/nested/host.rb\n' >hosts/nested.rb
step 4 duplicate
rm hosts/nested.rb
printf 'file (\n' >hosts/broken.rb
step 2 ruby-syntax --host broken
rm hosts/broken.rb

cat >hosts/ports.rb <<'RUBY'
port :app, claim: 22
use_module "network/sshd"
RUBY
step 2 port-conflict --host ports
jq -e '.hosts[0].errors | any(contains("port 22 conflict"))' "$scratch/port-conflict.json" >/dev/null
rm hosts/ports.rb

mkdir modules
printf 'file "/etc/dotm-check-conflict", content: "first"\n' >modules/first.rb
printf 'file "/etc/dotm-check-conflict", content: "second"\n' >modules/second.rb
cat >hosts/declarations.rb <<'RUBY'
use_module "@/first"
use_module "@/second"
RUBY
step 4 resource-conflict --host declarations
rm hosts/declarations.rb

# An unresolved account name must not mask a conflict between known IDs.
for attribute in owner group; do
    printf 'file "/etc/dotm-check-identity", %s: force(101)\n' "$attribute" >modules/first.rb
    printf 'file "/etc/dotm-check-identity", %s: force(102)\n' "$attribute" >modules/second.rb
    printf 'file "/etc/dotm-check-identity", %s: force("root")\n' "$attribute" >modules/third.rb
    cat >hosts/identity.rb <<'RUBY'
use_module "@/first"
use_module "@/second"
use_module "@/third"
RUBY
    step 4 "mixed-$attribute" --host identity
    step 4 "mixed-$attribute-build" --host identity --build
    cat >hosts/unknown.rb <<'RUBY'
use_module "@/first"
use_module "@/third"
RUBY
    step 0 "unknown-$attribute" --host unknown
    step 0 "unknown-$attribute-build" --host unknown --build
done
rm hosts/identity.rb hosts/unknown.rb

touch .dotm-tree.json
step 4 legacy-tree --host lab
rm .dotm-tree.json

cat >hosts/source.rb <<'RUBY'
file "/etc/dotm-check-source", source: "@/missing.txt", mode: 0o644
RUBY
step 2 missing-source --host source --build
rm hosts/source.rb
printf 'malformed age fixture\n' >secrets/invalid.age
step 4 malformed --host lab
if grep -Fq 'malformed age fixture' "$scratch/malformed.json"; then
    printf '%s\n' 'Workspace check exposed the malformed ciphertext body.' >&2
    exit 1
fi
rm secrets/invalid.age

# Git ignores local deployment metadata while checking the rest of the workspace.
mkdir -p .current
printf 'workspace-sentinel\n' >.current/ignored
step 0 ignored --host lab
git add -f .current/ignored
step 4 tracked --host lab
if grep -Fq 'workspace-sentinel' "$scratch/tracked.json"; then
    printf '%s\n' 'Workspace check exposed the local deployment value.' >&2
    exit 1
fi
git rm --cached -fq .current/ignored

printf 'AGE-SECRET-KEY-1%s\n' "$(printf 'A%.0s' {1..80})" >suspicious
step 4 suspicious --host lab
if grep -Fq 'AGE-SECRET-KEY-1AAAA' "$scratch/suspicious.json" "$scratch/suspicious.stderr"; then
    printf '%s\n' 'Workspace check exposed the synthetic key value.' >&2
    exit 1
fi

(
    mkdir -p "$scratch/discovery/hosts/assets"
    cd "$scratch/discovery"
    printf '# valid entry\n' >hosts/lab.rb
    printf 'regular asset\n' >hosts/assets/logo.txt
    step 0 normal-assets --strict
    jq -e '.secrets.orphan_check == "complete"' "$scratch/normal-assets.json" >/dev/null

    for entry in flat nested; do
        broken=hosts/broken.rb
        if [[ $entry == nested ]]; then
            mkdir hosts/broken
            broken=hosts/broken/host.rb
        fi
        ln -s missing.rb "$broken"
        step 2 "dangling-$entry" --strict
        jq -e '
            .secrets.orphan_check == "skipped"
            and any(.hosts[]; .host == "lab" and .exit_code == 0)
            and any(.hosts[]; .host == "broken" and .exit_code == 2)
        ' "$scratch/dangling-$entry.json" >/dev/null
        rm "$broken"
    done
)

(
    workspace=$scratch/$'workspace-\xff'
    mkdir -p "$workspace/hosts"
    cd "$workspace"
    touch hosts/lab.rb
    step 0 non-utf8
    step 0 non-utf8-build --build
    for name in non-utf8 non-utf8-build; do
        jq -e '
            (.workspace | type == "string")
            and any(.hosts[]; .host == "lab" and .exit_code == 0)
            and .secrets.orphan_check == "complete"
        ' "$scratch/$name.json" >/dev/null
    done
)

printf '%s\n' 'Workspace check passed with Ruby 3.4 and without the fixture identity.'
