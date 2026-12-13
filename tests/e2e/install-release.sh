#!/usr/bin/env bash
set -euo pipefail

repo=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/../.." && pwd)
channel=$repo/scripts/release/channel.sh

scratch=$(mktemp -d)
trap 'rm -r -- "$scratch"' EXIT
export GIT_CONFIG_NOSYSTEM=1 GIT_CONFIG_GLOBAL=/dev/null
export GIT_AUTHOR_NAME=Fixture GIT_AUTHOR_EMAIL=fixture@example.invalid
export GIT_COMMITTER_NAME=Fixture GIT_COMMITTER_EMAIL=fixture@example.invalid
export DOTM_RELEASE_FIXTURE=$scratch
mkdir -p "$scratch"/{bin,responses}

# The fixture cryptographically verifies the exact manifest bytes. Online
# GitHub attestations, release metadata and downloads are exercised separately.
openssl genpkey -algorithm ED25519 -out "$scratch/signing.pem"
openssl pkey -in "$scratch/signing.pem" -pubout -out "$scratch/trusted.pem"
trust=(--trusted-root "$scratch/trusted.pem")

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
[[ $1 == attestation && $2 == verify ]]
manifest=$3
shift 3
args=("$@")
value() {
    local key=$1 i
    for i in "${!args[@]}"; do
        if [[ ${args[i]} == "$key" ]]; then
            printf '%s\n' "${args[i+1]}"
            return
        fi
    done
    printf 'fixture gh: missing option %s\n' "$key" >&2
    return 1
}
sha=$(jq -er .git_sha "$manifest")
tag=$(jq -er .tag "$manifest")
ref=refs/tags/$tag
if [[ $tag == "arch-master-$sha" ]]; then
    ref=refs/heads/master
fi
[[ $(value --source-digest) == "$sha" ]]
[[ $(value --source-ref) == "$ref" ]]
[[ $(value --cert-identity) == https://github.com/xingjianxu/dotm/.github/workflows/install-release.yml@refs/heads/master ]]
[[ $(value --custom-trusted-root) == "$DOTM_RELEASE_FIXTURE/trusted.pem" ]]
signature=$(mktemp "$DOTM_RELEASE_FIXTURE/signature.XXXXXX")
trap 'rm -- "$signature"' EXIT
bundle=$(value --bundle)
[[ $bundle == *.json || $bundle == *.jsonl ]]
jq -er .signature "$bundle" | base64 -d > "$signature"
openssl pkeyutl -verify -rawin -pubin -inkey "$(value --custom-trusted-root)" \
    -in "$manifest" -sigfile "$signature" >&2
jq -n --arg id "${DOTM_FIXTURE_SIGNER_ID:-1488475180}" \
    '[{verificationResult:{signature:{certificate:{sourceRepositoryIdentifier:$id}}}}]'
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
    https://raw.githubusercontent.com/xingjianxu/dotm/install-release-index/dotm-install-channel.json)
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
    bash "$channel" "$@" "${trust[@]}"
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
        > "$scratch/manifest.json"
    openssl pkeyutl -sign -rawin -inkey "$scratch/signing.pem" \
        -in "$scratch/manifest.json" -out "$scratch/signature"
    jq -cn --arg signature "$(base64 -w0 "$scratch/signature")" '{$signature}' > "$scratch/bundle.json"
    jq -n --rawfile manifest "$scratch/manifest.json" --rawfile bundle "$scratch/bundle.json" \
        '{$manifest,$bundle}' > "$output"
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
for selector in stable v1.2.3; do
    run_channel resolve "$selector" |
        jq -e --arg sha "$older" '.tag == "v1.2.3" and .version == "1.2.3" and .git_sha == $sha'
done
run_channel verify v1.2.3 "$responses/stable.json" --package "$package" |
    jq -e --arg sha "$older" '.git_sha == $sha'
expect_failure 'capabilit' resolve latest --require install-v99 --index-out "$scratch/selected.json"
cmp -- "$scratch/selected.json" "$responses/latest.json"

# A valid signature is insufficient when the attested numeric repository ID differs.
: > "$scratch/http.log"
DOTM_FIXTURE_SIGNER_ID=0 expect_failure 'repository|signer|attestation' \
    verify stable "$responses/stable.json"
jq --arg digest "$(printf '%064d' 1)" \
    '.manifest |= (fromjson | .sha256 = $digest | tojson)' \
    "$responses/stable.json" > "$scratch/tampered.json"
expect_failure 'signature|attestation|verification' verify stable "$scratch/tampered.json"
printf 'changed bytes\n' >> "$package"
expect_failure 'digest|sha256|checksum' verify stable "$responses/stable.json" --package "$package"
[[ ! -s $scratch/http.log ]]

: > "$scratch/http.log"
printf '%s\n' '{"tag_name":"v1.2.3","draft":false,"prerelease":true}' > "$responses/release.json"
expect_failure 'stable|release|formal|prerelease' resolve stable
[[ $(cat "$scratch/http.log") == https://api.github.com/repos/xingjianxu/dotm/releases/latest ]]
rm -- "$responses/release.json"
expect_failure 'stable|release|fetch|download|curl' resolve stable

# The newer publish finishes first. Replaying the older validated build later
# must preserve the exact remote index commit and its selected version.
run_channel advance-latest "$scratch/remote.git" "$responses/latest.json"
index_ref=refs/heads/install-release-index
latest_commit=$(git --git-dir="$scratch/remote.git" rev-parse "$index_ref")
git --git-dir="$scratch/remote.git" show "$index_ref:dotm-install-channel.json" > "$scratch/published.json"
cmp -- "$scratch/published.json" "$responses/latest.json"
run_channel advance-latest "$scratch/remote.git" "$scratch/older.json"
[[ $(git --git-dir="$scratch/remote.git" rev-parse "$index_ref") == "$latest_commit" ]]

formal_pages=$responses/formal-pages.json
# The current highest published formal tag is on a later API page.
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
