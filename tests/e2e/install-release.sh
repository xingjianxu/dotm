#!/usr/bin/env bash
set -euo pipefail

repo=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/../.." && pwd)
channel=$repo/scripts/release/channel.sh

scratch=$(mktemp -d)
trap 'rm -rf -- "$scratch"' EXIT
export GIT_CONFIG_NOSYSTEM=1 GIT_CONFIG_GLOBAL=/dev/null
export GIT_AUTHOR_NAME=Fixture GIT_AUTHOR_EMAIL=fixture@example.invalid
export GIT_COMMITTER_NAME=Fixture GIT_COMMITTER_EMAIL=fixture@example.invalid
export DOTM_RELEASE_FIXTURE=$scratch
mkdir -p "$scratch"/{bin,responses}

cat > "$scratch/bin/gh" <<'BASH'
#!/usr/bin/env bash
set -euo pipefail
case "$1 $2" in
    'api --paginate')
        [[ $* == 'api --paginate --slurp repos/xingjianxu/dotm/releases?per_page=100' ]]
        cat -- "$DOTM_RELEASE_FIXTURE/responses/formal-pages.json"
        exit ;;
    'release edit')
        printf '%s\n' "$*" >> "$DOTM_RELEASE_FIXTURE/release-edits"
        exit ;;
esac
printf 'fixture gh: unexpected invocation %s\n' "$*" >&2
exit 90
BASH

cat > "$scratch/bin/curl" <<'BASH'
#!/usr/bin/env bash
set -euo pipefail
output=
url=
while (($#)); do
    case $1 in
        --output|-o) output=$2; shift ;;
        https://*) url=$1 ;;
    esac
    shift
done
printf '%s\n' "$url" >> "$DOTM_RELEASE_FIXTURE/http.log"
case $url in
    https://xingjianxu.github.io/dotm/dotm-install-channel.json)
        response=latest.json ;;
    https://api.github.com/repos/xingjianxu/dotm/releases/latest)
        response=release.json ;;
    https://api.github.com/repos/xingjianxu/dotm/releases/tags/v1.2.3)
        response=tag.json ;;
    https://github.com/xingjianxu/dotm/releases/download/v1.2.3/dotm-install-channel.json)
        response=stable.json ;;
    *)
        printf 'fixture curl: unexpected URL %q\n' "$url" >&2
        exit 91 ;;
esac
input=$DOTM_RELEASE_FIXTURE/responses/$response
[[ -f $input ]] || exit 22
if [[ -n $output ]]; then
    cp -- "$input" "$output"
else
    cat -- "$input"
fi
BASH
chmod +x "$scratch/bin/"{gh,curl}
export PATH=$scratch/bin:$PATH

run_channel() {
    bash "$channel" "$@"
}

expect_failure() {
    local diagnostic=$1
    shift
    if run_channel "$@" > "$scratch/stdout" 2> "$scratch/stderr"; then
        printf 'Unexpected channel success for %s\n' "$*" >&2
        return 1
    fi
    if [[ -s $scratch/stdout ]] || ! grep -Eiq -- "$diagnostic" "$scratch/stderr"; then
        cat -- "$scratch/stdout" "$scratch/stderr" >&2
        printf 'Expected failure matching %q for %s\n' "$diagnostic" "$*" >&2
        return 1
    fi
}

make_index() {
    local sha=$1 tag=$2 version=$3 digest=$4 output=$5
    jq -cn --arg git_sha "$sha" --arg tag "$tag" --arg version "$version" \
        --arg sha256 "$digest" \
        --arg url "https://github.com/xingjianxu/dotm/releases/download/$tag/dotm-$version-2-x86_64.pkg.tar.zst" \
        '{schema:1,$git_sha,$tag,$version,pkgrel:2,$sha256,$url,arch:"x86_64",capabilities:["bundle-v1"]}' \
        > "$output"
}

git init -q --bare --initial-branch=master "$scratch/remote.git"
git init -q --initial-branch=master "$scratch/source"
cd "$scratch/source"
git -c core.hooksPath=/dev/null commit -qm older --allow-empty
older=$(git rev-parse HEAD)
git -c core.hooksPath=/dev/null commit -qm newer --allow-empty
newer=$(git rev-parse HEAD)
git push -q "$scratch/remote.git" master

responses=$scratch/responses
package=$scratch/dotm-1.2.3-2-x86_64.pkg.tar.zst
printf 'local package fixture\n' > "$package"
read -r digest _ < <(sha256sum -- "$package")
make_index "$older" "arch-master-$older" "0.1.0.r1.g${older:0:12}" "$digest" "$scratch/older.json"
make_index "$newer" "arch-master-$newer" "0.1.0.r2.g${newer:0:12}" "$digest" "$responses/latest.json"
make_index "$older" v1.2.3 1.2.3 "$digest" "$responses/stable.json"
printf '%s\n' '{"tag_name":"v1.2.3","draft":false,"prerelease":false}' > "$responses/release.json"
cp -- "$responses/release.json" "$responses/tag.json"

run_channel resolve latest --require bundle-v1 --index-out "$scratch/selected.json" |
    jq -e --arg sha "$newer" --arg digest "$digest" \
        '.git_sha == $sha and .sha256 == $digest and .arch == "x86_64" and .capabilities == ["bundle-v1"]'
cmp -- "$scratch/selected.json" "$responses/latest.json"
index_url=https://xingjianxu.github.io/dotm/dotm-install-channel.json
[[ $(<"$scratch/http.log") == "$index_url" ]]
: > "$scratch/http.log"
mv -- "$responses/latest.json" "$scratch/unavailable.json"
expect_failure 'no installation index' resolve latest --index-out "$scratch/selected.json"
[[ $(<"$scratch/http.log") == "$index_url" ]]
mv -- "$scratch/unavailable.json" "$responses/latest.json"
cmp -- "$scratch/selected.json" "$responses/latest.json"
for selector in stable v1.2.3; do
    run_channel resolve "$selector" |
        jq -e --arg sha "$older" '.tag == "v1.2.3" and .version == "1.2.3" and .git_sha == $sha'
done
run_channel verify v1.2.3 "$responses/stable.json" --package "$package" |
    jq -e --arg sha "$older" '.git_sha == $sha'
expect_failure 'capabilit' resolve latest --require install-v99 --index-out "$scratch/selected.json"
cmp -- "$scratch/selected.json" "$responses/latest.json"

# Local verification must stay offline and reject legacy envelopes, malformed fields, and digest mismatches.
: > "$scratch/http.log"
jq -n --rawfile manifest "$responses/stable.json" '{"manifest":$manifest,"bundle":"{}"}' > "$scratch/legacy-envelope.json"
expect_failure 'invalid|incompatible' verify stable "$scratch/legacy-envelope.json"
jq '.sha256 = "not-a-digest"' "$responses/stable.json" > "$scratch/bad-digest.json"
expect_failure 'invalid|incompatible' verify stable "$scratch/bad-digest.json"
jq '.url = "https://example.invalid/dotm-1.2.3-2-x86_64.pkg.tar.zst"' "$responses/stable.json" > "$scratch/bad-url.json"
expect_failure 'invalid|incompatible' verify stable "$scratch/bad-url.json"
expect_failure 'invalid|incompatible' verify v9.9.9 "$responses/stable.json"
printf 'changed bytes\n' >> "$package"
expect_failure 'digest|sha256|checksum' verify stable "$responses/stable.json" --package "$package"
[[ ! -s $scratch/http.log ]]

: > "$scratch/http.log"
printf '%s\n' '{"tag_name":"v1.2.3","draft":false,"prerelease":true}' > "$responses/release.json"
expect_failure 'stable|release|formal|prerelease' resolve stable
[[ $(cat "$scratch/http.log") == https://api.github.com/repos/xingjianxu/dotm/releases/latest ]]
rm -- "$responses/release.json"
expect_failure 'stable|release|fetch|download|curl' resolve stable

# Seed the remote index ref with a legacy wrapped manifest and verify advance-latest
# can fast-forward cleanly to the new flat manifest format.
index_ref=refs/heads/install-release-index
jq -n --rawfile manifest "$scratch/older.json" '{"manifest":$manifest,"bundle":"{}"}' > "$scratch/legacy-older.json"
legacy_blob=$(git --git-dir="$scratch/remote.git" hash-object -w -- "$scratch/legacy-older.json")
legacy_tree=$(printf '100644 blob %s\tdotm-install-channel.json\n' "$legacy_blob" | git --git-dir="$scratch/remote.git" mktree)
legacy_commit=$(git --git-dir="$scratch/remote.git" commit-tree "$legacy_tree" -m 'Legacy index fixture')
git --git-dir="$scratch/remote.git" update-ref "$index_ref" "$legacy_commit"

# Exercise both publishers against the same Pages branch.
dist=$scratch/source/docs/site/.vitepress/dist
mkdir -p scripts/release "$dist"
cp -- "$repo/scripts/release/deploy-docs.sh" scripts/release/
deploy_docs() {
    bash scripts/release/deploy-docs.sh --skip-build --remote "$scratch/remote.git"
}
pages_file() {
    git --git-dir="$scratch/remote.git" show "gh-pages:$1"
}
printf 'first site\n' > "$dist/index.html"
deploy_docs
# A Pages rejection must not advance the legacy index on its own.
cat > "$scratch/remote.git/hooks/update" <<'BASH'
#!/usr/bin/env bash
[[ $1 != refs/heads/gh-pages ]]
BASH
chmod +x "$scratch/remote.git/hooks/update"
expect_failure 'failed to update remote channel refs' advance-latest "$scratch/remote.git" "$responses/latest.json"
[[ $(git --git-dir="$scratch/remote.git" rev-parse "$index_ref") == "$legacy_commit" ]]
rm -- "$scratch/remote.git/hooks/update"
run_channel advance-latest "$scratch/remote.git" "$responses/latest.json"
latest_commit=$(git --git-dir="$scratch/remote.git" rev-parse "$index_ref")
git --git-dir="$scratch/remote.git" merge-base --is-ancestor "$legacy_commit" "$latest_commit"
git --git-dir="$scratch/remote.git" show "$index_ref:dotm-install-channel.json" > "$scratch/published.json"
cmp -- "$scratch/published.json" "$responses/latest.json"
pages_file index.html | cmp - "$dist/index.html"
pages_file dotm-install-channel.json | cmp - "$responses/latest.json"
printf 'second site\n' > "$dist/index.html"
deploy_docs
pages_file index.html | cmp - "$dist/index.html"
pages_file dotm-install-channel.json | cmp - "$responses/latest.json"
pages_commit=$(git --git-dir="$scratch/remote.git" rev-parse gh-pages)
cp -- "$scratch/older.json" "$dist/dotm-install-channel.json"
if deploy_docs; then
    printf 'Unexpected documentation deployment with a reserved release index\n' >&2
    exit 1
fi

# Replaying the older build later must preserve the exact remote index commit.
run_channel advance-latest "$scratch/remote.git" "$scratch/older.json"
[[ $(git --git-dir="$scratch/remote.git" rev-parse "$index_ref") == "$latest_commit" ]]
[[ $(git --git-dir="$scratch/remote.git" rev-parse gh-pages) == "$pages_commit" ]]

formal_pages=$responses/formal-pages.json
cat > "$formal_pages" <<'JSON'
[
  [
    {"tag_name":"v2.0.0","draft":true,"prerelease":false},
    {"tag_name":"v2.1.0","draft":false,"prerelease":true},
    {"tag_name":"v1.9.0","draft":false,"prerelease":false}
  ],
  [{"tag_name":"v1.10.0","draft":false,"prerelease":false}]
]
JSON
bash "$channel" publish-stable v1.9.1
bash "$channel" publish-stable v1.11.0
bash "$channel" publish-stable v1.10.0
[[ $(< "$scratch/release-edits") == 'release edit v1.9.1 --repo xingjianxu/dotm --draft=false --latest=false
release edit v1.11.0 --repo xingjianxu/dotm --draft=false --latest=true' ]]

printf '%s\n' '[[]]' > "$formal_pages"
bash "$channel" publish-stable v0.1.0
[[ $(tail -n 1 "$scratch/release-edits") == 'release edit v0.1.0 --repo xingjianxu/dotm --draft=false --latest=true' ]]
cp -- "$scratch/release-edits" "$scratch/expected-edits"
for invalid in '[]' '[{"tag_name":"v1.0.0"}]' '[[{"tag_name":"v1.0.0","draft":false}]]'; do
    printf '%s\n' "$invalid" > "$formal_pages"
    if bash "$channel" publish-stable v1.2.3; then
        printf 'Unexpected publish with malformed release list %s\n' "$invalid" >&2
        exit 1
    fi
    cmp -- "$scratch/release-edits" "$scratch/expected-edits"
done
rm -- "$formal_pages"
if bash "$channel" publish-stable v1.2.3; then
    printf '%s\n' 'Unexpected publish after API failure' >&2
    exit 1
fi
cmp -- "$scratch/release-edits" "$scratch/expected-edits"

printf '%s\n' 'Install release channel fixture passed.'
