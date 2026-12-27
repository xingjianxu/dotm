#!/usr/bin/env bash
set -euo pipefail

repository=xingjianxu/dotm
download_base="https://github.com/$repository/releases/download"
release_api="https://api.github.com/repos/$repository/releases"
index_ref=refs/heads/install-release-index
pages_ref=refs/heads/gh-pages
index_name=dotm-install-channel.json
formal_tag='^v(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)$'

die() {
    printf 'dotm release: %s\n' "$*" >&2
    exit 1
}

usage() {
    die 'usage: channel.sh resolve <latest|stable|vX.Y.Z> [--require CAP] [--index-out FILE]
       channel.sh verify <latest|stable|vX.Y.Z> INDEX [--require CAP] [--package FILE]
       channel.sh install-latest
       channel.sh publish-stable TAG
       channel.sh advance-latest REMOTE INDEX'
}

select_channel() {
    case "$1" in
        latest|stable) ;;
        *) [[ "$1" =~ $formal_tag ]] || die "unsupported channel: $1" ;;
    esac
}

require_tool() {
    command -v "$1" >/dev/null || die "missing $1"
}

fetch() {
    local max_filesize=${3:-4194304} max_time=${4:-120}
    curl --disable --fail --silent --show-error --location --proto '=https' \
        --proto-redir '=https' --connect-timeout 15 --max-time "$max_time" --max-filesize "$max_filesize" \
        --output "$2" "$1"
}

verify_index() {
    local selector=$1 index=$2
    local data digest capability
    data=$(jq -ces --arg selector "$selector" --arg tag_pattern "$formal_tag" \
        --arg download "$download_base" '
        if length == 1 then .[0] else error("expected one manifest") end |
        select(type == "object") |
        select(.schema == 1 and .arch == "x86_64") |
        select(.git_sha | type == "string" and test("^[a-f0-9]{40}$")) |
        select(.sha256 | type == "string" and test("^[a-f0-9]{64}$")) |
        select(.pkgrel | type == "number" and . > 0 and . == floor) |
        select(.capabilities | type == "array" and
            all(.[]; type == "string" and test("^[a-z0-9][a-z0-9._-]*$")) and
            length == (unique | length)) |
        if $selector == "latest" then
            select(.tag == "arch-master-\(.git_sha)" and
                (.version | type == "string" and test("^[0-9]+\\.[0-9]+\\.[0-9]+\\.r[1-9][0-9]*\\.g[a-f0-9]{12}$")) and
                (. as $manifest | .version | endswith($manifest.git_sha[:12])))
        else
            select((.tag | type == "string" and test($tag_pattern)) and .tag == "v\(.version)" and
                ($selector == "stable" or .tag == $selector))
        end |
        select(.url == "\($download)/\(.tag)/dotm-\(.version)-\(.pkgrel)-\(.arch).pkg.tar.zst")
    ' "$index") || die 'invalid or incompatible release manifest (channel, version, architecture or digest)'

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

extract_legacy_manifest() {
    local index=$1 output=$2
    if jq -es 'length == 1 and (.[0] | type == "object" and has("manifest") and has("bundle") and
        (.manifest | type == "string" and length > 0) and (.bundle | type == "string"))' "$index" >/dev/null 2>&1; then
        jq -jes '.[0].manifest' "$index" >"$output"
    else
        cp -- "$index" "$output"
    fi
}

resolve_index() {
    local selector=$1 tag="$1" endpoint url
    if [[ "$selector" == latest ]]; then
        url="https://xingjianxu.github.io/dotm/$index_name"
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
    fetch "$url" "$scratch/index" || die "no installation index for $selector"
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

install_latest() {
    [[ -x /usr/bin/pacman && $(uname -sm) == 'Linux x86_64' ]] ||
        die 'dotm update requires an x86_64 Arch Linux host with /usr/bin/pacman'
    require_tool curl
    require_tool jq

    local data url latest_version installed
    local install_cmd=(/usr/bin/pacman)
    scratch=$(mktemp -d)
    (
        trap cleanup EXIT
        data=$(resolve_index latest) || return 1
        latest_version=$(jq -er '"\(.version)-\(.pkgrel)"' <<<"$data")
        if installed=$(/usr/bin/pacman -Q -- dotm 2>/dev/null) &&
            [[ "$installed" == "dotm $latest_version" ]]; then
            printf 'dotm release: dotm %s is already up to date\n' "$latest_version"
            return 0
        fi

        require_tool sha256sum
        if (( EUID != 0 )); then
            [[ -x /usr/bin/sudo ]] || die 'missing /usr/bin/sudo'
            install_cmd=(/usr/bin/sudo -- "${install_cmd[@]}")
        fi
        url=$(jq -er '.url' <<<"$data")
        package=$scratch/${url##*/}
        printf 'dotm release: downloading %s\n' "${url##*/}" >&2
        fetch "$url" "$package" 268435456 600 || die 'could not download the Arch package'
        verify_index latest "$scratch/index" >/dev/null
        "${install_cmd[@]}" -U --needed -- "$package"
    )
}

publish_stable() {
    local tag=$1 releases published_tags newest make_latest=false
    [[ "$tag" =~ $formal_tag ]] || die "invalid formal release tag: $tag"
    require_tool gh
    require_tool jq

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
    local pages_tree pages_next updated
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
        observed=$(git ls-remote --refs -- "$remote" "$index_ref" "$pages_ref") || die 'cannot read remote channel refs'
        local parents=() pages_parents=()
        if [[ "$observed" == *"$index_ref"* ]]; then
            git fetch --no-tags --no-write-fetch-head -- "$remote" "$index_ref:$ref_prefix/index"
            old=$(git rev-parse "$ref_prefix/index")
            git show "$old:$index_name" >"$scratch/current-raw" || die 'published channel ref lacks its index'
            extract_legacy_manifest "$scratch/current-raw" "$scratch/current"
            current_data=$(verify_index latest "$scratch/current") || return 1
            current=$(jq -r '.git_sha' <<<"$current_data")
            if git merge-base --is-ancestor "$candidate" "$current"; then
                printf 'dotm release: stale or already published master commit %s\n' "$candidate" >&2
                return 0
            fi
            git merge-base --is-ancestor "$current" "$candidate" || die 'candidate diverges from published master history'
            parents=(-p "$old")
        fi
        next=$(git -c user.name='dotm release' -c user.email='dotm-release@users.noreply.github.com' \
            commit-tree "$tree" "${parents[@]}" -m "Publish Arch package for $candidate")
        # Replace only the channel file, keeping the deployed site intact.
        if [[ "$observed" == *"$pages_ref"* ]]; then
            git fetch --no-tags --no-write-fetch-head -- "$remote" "$pages_ref:$ref_prefix/pages"
            pages_parents=(-p "$ref_prefix/pages")
            GIT_INDEX_FILE="$scratch/pages" git read-tree "$ref_prefix/pages"
        else
            GIT_INDEX_FILE="$scratch/pages" git read-tree --empty
        fi
        GIT_INDEX_FILE="$scratch/pages" git update-index --add --cacheinfo "100644,$blob,$index_name"
        pages_tree=$(GIT_INDEX_FILE="$scratch/pages" git write-tree)
        pages_next=$(git -c user.name='dotm release' -c user.email='dotm-release@users.noreply.github.com' \
            commit-tree "$pages_tree" "${pages_parents[@]}" -m "Publish latest index for $candidate")
        if git push --atomic -- "$remote" "$next:$index_ref" "$pages_next:$pages_ref"; then
            return 0
        fi
        updated=$(git ls-remote --refs -- "$remote" "$index_ref" "$pages_ref") || die 'cannot recheck remote channel refs'
        [[ "$updated" != "$observed" ]] || die 'failed to update remote channel refs'
        printf 'dotm release: channel changed during update (attempt %s), retrying\n' "$attempt" >&2
    done
    die 'could not advance latest after concurrent updates'
}

cleanup() {
    if [[ -n "${ref_prefix:-}" ]]; then
        git update-ref -d "$ref_prefix/master"
        git update-ref -d "$ref_prefix/index"
        git update-ref -d "$ref_prefix/pages"
    fi
    rm -rf -- "$scratch"
}

main() {
    local command=${1:-} selector='' index='' remote='' package='' index_out='' scratch='' ref_prefix=''
    local requirements=()
    case "$command" in
        install-latest) [[ $# == 1 ]] || usage; install_latest; return ;;
        publish-stable) [[ $# == 2 ]] || usage; publish_stable "$2"; return ;;
        resolve) [[ $# -ge 2 ]] || usage; selector=$2; shift 2 ;;
        verify) [[ $# -ge 3 ]] || usage; selector=$2; index=$3; shift 3 ;;
        advance-latest) [[ $# -ge 3 ]] || usage; remote=$2; index=$3; shift 3 ;;
        *) usage ;;
    esac
    while [[ $# -gt 0 ]]; do
        [[ $# -ge 2 && -n "$2" ]] || usage
        case "$1:$command" in
            --require:resolve|--require:verify) requirements+=("$2") ;;
            --package:verify) package=$2 ;;
            --index-out:resolve) index_out=$2 ;;
            *) usage ;;
        esac
        shift 2
    done
    [[ -z "$selector" ]] || select_channel "$selector"
    require_tool jq
    scratch=$(mktemp -d)
    (
        trap cleanup EXIT
        case "$command" in
            resolve) require_tool curl; resolve_index "$selector" ;;
            verify) cp -- "$index" "$scratch/index"; verify_index "$selector" "$scratch/index" ;;
            advance-latest) advance_latest "$remote" "$index" ;;
        esac
    )
}

main "$@"
