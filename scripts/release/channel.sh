#!/usr/bin/env bash
set -euo pipefail

repository=xingjianxu/dotm
repository_id=1488475180
signer="https://github.com/$repository/.github/workflows/install-release.yml@refs/heads/master"
download_base="https://github.com/$repository/releases/download"
release_api="https://api.github.com/repos/$repository/releases"
index_ref=refs/heads/install-release-index
index_name=dotm-install-channel.json
formal_tag='^v(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)$'

die() {
    printf 'dotm release: %s\n' "$*" >&2
    exit 1
}

usage() {
    die 'usage: channel.sh resolve <latest|stable|vX.Y.Z> [--require CAP] [--trusted-root FILE] [--index-out FILE]
       channel.sh verify <latest|stable|vX.Y.Z> INDEX --trusted-root FILE [--require CAP] [--package FILE]
       channel.sh trusted-root
       channel.sh publish-stable TAG
       channel.sh advance-latest REMOTE INDEX --trusted-root FILE'
}

select_channel() {
    case "$1" in
        latest|stable) ;;
        *) [[ "$1" =~ $formal_tag ]] || die "unsupported channel: $1" ;;
    esac
}

require_tool() {
    command -v "$1" >/dev/null || die "missing $1 (Arch verifier packages: github-cli and jq)"
}

trusted_root() {
    require_tool gh
    GH_NO_UPDATE_NOTIFIER=1 gh attestation trusted-root --hostname github.com
}

fetch() {
    curl --disable --fail --silent --show-error --location --proto '=https' \
        --proto-redir '=https' --connect-timeout 15 --max-time 120 --max-filesize 4194304 \
        --output "$2" "$1"
}

verify_index() {
    local selector=$1 index=$2 manifest=$scratch/manifest bundle=$scratch/bundle.json
    local data source_ref source_sha digest capability
    if ! jq -jes 'if length == 1 then .[0] else error("expected one index") end |
        .manifest | select(type == "string" and length > 0)' "$index" >"$manifest" ||
        ! jq -jes '.[0].bundle | select(type == "string" and length > 0)' "$index" >"$bundle"; then
        die 'invalid release index envelope'
    fi

    data=$(jq -ces --arg selector "$selector" --arg tag_pattern "$formal_tag" \
        --arg download "$download_base" '
        if length == 1 then .[0] else error("expected one manifest") end |
        select(.schema == 1 and .arch == "x86_64") |
        select(.git_sha | test("^[a-f0-9]{40}$")) |
        select(.sha256 | test("^[a-f0-9]{64}$")) |
        select(.pkgrel | type == "number" and . > 0 and . == floor) |
        select(.capabilities | type == "array" and
            all(.[]; type == "string" and test("^[a-z0-9][a-z0-9._-]*$")) and
            length == (unique | length)) |
        if $selector == "latest" then
            select(.tag == "arch-master-\(.git_sha)" and
                (.version | test("^[0-9]+\\.[0-9]+\\.[0-9]+\\.r[1-9][0-9]*\\.g[a-f0-9]{12}$")) and
                (. as $manifest | .version | endswith($manifest.git_sha[:12])))
        else
            select((.tag | test($tag_pattern)) and .tag == "v\(.version)" and
                ($selector == "stable" or .tag == $selector))
        end |
        select(.url == "\($download)/\(.tag)/dotm-\(.version)-\(.pkgrel)-\(.arch).pkg.tar.zst")
    ' "$manifest") || die 'invalid or incompatible release manifest (channel, version, architecture or digest)'

    source_sha=$(jq -r '.git_sha' <<<"$data")
    source_ref=refs/heads/master
    if [[ "$selector" != latest ]]; then
        source_ref="refs/tags/$(jq -r '.tag' <<<"$data")"
    fi
    if ! GH_NO_UPDATE_NOTIFIER=1 gh attestation verify "$manifest" --hostname github.com \
        --repo "$repository" --cert-identity "$signer" --deny-self-hosted-runners \
        --source-ref "$source_ref" --source-digest "$source_sha" \
        --bundle "$bundle" --custom-trusted-root "$root" --format json >"$scratch/verification"; then
        die 'release manifest attestation failed'
    fi
    jq -e --arg repo_id "$repository_id" 'any(.[];
        .verificationResult.signature.certificate.sourceRepositoryIdentifier == $repo_id)' \
        "$scratch/verification" >/dev/null || die 'release attestation repository ID differs'

    for capability in "${requirements[@]}"; do
        jq -e --arg cap "$capability" '.capabilities | index($cap) != null' <<<"$data" >/dev/null ||
            die "release lacks required capability: $capability"
    done
    if [[ -n "$package" ]]; then
        [[ -f "$package" ]] || die "package is not a regular file: $package"
        digest=$(sha256sum <"$package") || die "cannot hash package: $package"
        [[ "${digest%% *}" == "$(jq -r '.sha256' <<<"$data")" ]] || die 'package SHA-256 digest differs'
    fi
    printf '%s\n' "$data"
}

resolve_index() {
    local selector=$1 tag="$1" endpoint url
    if [[ "$selector" == latest ]]; then
        url="https://raw.githubusercontent.com/$repository/install-release-index/$index_name"
    else
        endpoint="$release_api/tags/$selector"
        [[ "$selector" != stable ]] || endpoint="$release_api/latest"
        fetch "$endpoint" "$scratch/release" || die "no published formal release for $selector"
        tag=$(jq -er 'select(.draft == false and .prerelease == false) | .tag_name' "$scratch/release") ||
            die "no published formal release for $selector"
        [[ "$tag" =~ $formal_tag && ( "$selector" == stable || "$selector" == "$tag" ) ]] ||
            die "unexpected formal release tag: $tag"
        url="$download_base/$tag/$index_name"
    fi
    fetch "$url" "$scratch/index" || die "no signed installation index for $selector"
    local data output_tmp
    data=$(verify_index "$tag" "$scratch/index") || return 1
    if [[ -n "$index_out" ]]; then
        output_tmp=$(mktemp "$(dirname -- "$index_out")/.dotm-index.XXXXXX")
        if ! cp -- "$scratch/index" "$output_tmp" || ! mv -T -- "$output_tmp" "$index_out"; then
            rm -f -- "$output_tmp"
            die "cannot save verified index: $index_out"
        fi
    fi
    printf '%s\n' "$data"
}

publish_stable() {
    local tag=$1 releases published_tags newest make_latest=false
    [[ "$tag" =~ $formal_tag ]] || die "invalid formal release tag: $tag"
    require_tool gh
    require_tool jq

    # The workflow serializes formal publishers across the read and the edit.
    releases=$(gh api --paginate --slurp "repos/$repository/releases?per_page=100") ||
        die 'cannot read published formal releases'
    published_tags=$(jq -ers --arg pattern "$formal_tag" '
        if length == 1 then .[0] else error("expected one release listing") end |
        if type == "array" and length > 0 and all(.[]; type == "array") then .
        else error("expected release listing pages") end |
        [ .[][] | if (.draft | type) != "boolean" or (.prerelease | type) != "boolean" then
            error("invalid release state")
        elif .draft or .prerelease then empty
        elif (.tag_name | type == "string" and test($pattern; "s")) then .tag_name
        else error("invalid formal release tag") end ] |
        join("\n")
    ' <<<"$releases") || die 'cannot determine current formal release version'

    if grep -Fxq -- "$tag" <<<"$published_tags"; then
        printf 'dotm release: formal release %s is already published\n' "$tag" >&2
        return 0
    fi
    newest=$(printf '%s\n' "$published_tags" "$tag" | LC_ALL=C sort -V | tail -n 1)
    if [[ "$newest" == "$tag" ]]; then
        make_latest=true
    fi
    gh release edit "$tag" --repo "$repository" --draft=false "--latest=$make_latest"
}

advance_latest() {
    local remote=$1 index=$2 data candidate master old current_data current next tree blob attempt observed
    require_tool git
    cp -- "$index" "$scratch/candidate"
    data=$(verify_index latest "$scratch/candidate") || return 1
    candidate=$(jq -r '.git_sha' <<<"$data")

    ref_prefix="refs/dotm-release/$(basename "$scratch")"
    git fetch --no-tags --no-write-fetch-head -- "$remote" "refs/heads/master:$ref_prefix/master"
    master=$(git rev-parse "$ref_prefix/master")
    git merge-base --is-ancestor "$candidate" "$master" || die 'candidate is outside master history'
    blob=$(git hash-object -w -- "$scratch/candidate")
    tree=$(printf '100644 blob %s\t%s\n' "$blob" "$index_name" | git mktree)

    for attempt in {1..5}; do
        observed=$(git ls-remote --refs -- "$remote" "$index_ref") || die 'cannot read remote channel ref'
        old=
        local parents=()
        if [[ -n "$observed" ]]; then
            git fetch --no-tags --no-write-fetch-head -- "$remote" "$index_ref:$ref_prefix/index"
            old=$(git rev-parse "$ref_prefix/index")
            git show "$old:$index_name" >"$scratch/current" || die 'published channel ref lacks its index'
            current_data=$(verify_index latest "$scratch/current") || return 1
            current=$(jq -r '.git_sha' <<<"$current_data")
            if git merge-base --is-ancestor "$candidate" "$current"; then
                printf 'dotm release: stale or already published master commit %s\n' "$candidate" >&2
                return 0
            fi
            git merge-base --is-ancestor "$current" "$candidate" || die 'candidate diverges from published master history'
            parents=(-p "$old")
        fi
        next=$(git -c user.name='dotm release' -c user.email='github-actions[bot]@users.noreply.github.com' \
            commit-tree "$tree" "${parents[@]}" -m "Publish Arch package for $candidate")
        if git push -- "$remote" "$next:$index_ref"; then
            return 0
        fi
        observed=$(git ls-remote --refs -- "$remote" "$index_ref") || die 'cannot recheck remote channel ref'
        [[ "${observed%%$'\t'*}" != "$old" ]] || die 'failed to update remote channel ref'
        printf 'dotm release: channel changed during update (attempt %s), retrying\n' "$attempt" >&2
    done
    die 'could not advance latest after concurrent updates'
}

cleanup() {
    if [[ -n "${ref_prefix:-}" ]]; then
        git update-ref -d "$ref_prefix/master"
        git update-ref -d "$ref_prefix/index"
    fi
    rm -rf -- "$scratch"
}

main() {
    local command=${1:-} selector='' index='' remote='' root='' package='' index_out='' scratch='' ref_prefix=''
    local requirements=()
    case "$command" in
        trusted-root) [[ $# == 1 ]] || usage; trusted_root; return ;;
        publish-stable) [[ $# == 2 ]] || usage; publish_stable "$2"; return ;;
        resolve) [[ $# -ge 2 ]] || usage; selector=$2; shift 2 ;;
        verify) [[ $# -ge 3 ]] || usage; selector=$2; index=$3; shift 3 ;;
        advance-latest) [[ $# -ge 3 ]] || usage; remote=$2; index=$3; shift 3 ;;
        *) usage ;;
    esac
    while [[ $# -gt 0 ]]; do
        [[ $# -ge 2 && -n "$2" ]] || usage
        case "$1:$command" in
            --trusted-root:*) root=$2 ;;
            --require:resolve|--require:verify) requirements+=("$2") ;;
            --package:verify) package=$2 ;;
            --index-out:resolve) index_out=$2 ;;
            *) usage ;;
        esac
        shift 2
    done
    [[ -z "$selector" ]] || select_channel "$selector"
    require_tool jq
    require_tool gh
    scratch=$(mktemp -d)
    # A subshell keeps the cleanup trap and command state out of the caller.
    (
        trap cleanup EXIT
        if [[ -z "$root" ]]; then
            [[ "$command" == resolve ]] || die 'offline verification requires --trusted-root'
            require_tool curl
            root=$scratch/trusted-root.jsonl
            trusted_root >"$root" || die 'cannot obtain Sigstore trusted root'
        fi
        [[ -f "$root" && -s "$root" ]] || die "missing or empty trusted root: $root"
        case "$command" in
            resolve) require_tool curl; resolve_index "$selector" ;;
            verify) cp -- "$index" "$scratch/index"; verify_index "$selector" "$scratch/index" ;;
            advance-latest) advance_latest "$remote" "$index" ;;
        esac
    )
}

main "$@"
