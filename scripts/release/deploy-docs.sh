#!/usr/bin/env bash
set -euo pipefail

repo=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/../.." && pwd)
remote=origin
branch=gh-pages
skip_build=0
dry_run=0

die() {
    printf 'dotm docs: %s\n' "$*" >&2
    exit 1
}

while (($#)); do
    case "$1" in
        --remote) [[ $# -ge 2 ]] || die 'missing value for --remote'; remote=$2; shift ;;
        --branch) [[ $# -ge 2 ]] || die 'missing value for --branch'; branch=$2; shift ;;
        --skip-build) skip_build=1 ;;
        --dry-run) dry_run=1 ;;
        -h|--help)
            printf 'usage: %s [--remote REMOTE] [--branch BRANCH] [--skip-build] [--dry-run]\n' "$0"
            exit 0
            ;;
        *) die "unknown option: $1" ;;
    esac
    shift
done

dist=$repo/docs/site/.vitepress/dist
if (( ! skip_build )); then
    if [[ ! -d "$repo/docs/site/node_modules" ]]; then
        npm --prefix "$repo/docs/site" ci
    fi
    npm --prefix "$repo/docs/site" run build
fi
[[ -f "$dist/index.html" ]] || die "missing built documentation entry: $dist/index.html"
index_name=dotm-install-channel.json
[[ ! -e "$dist/$index_name" && ! -L "$dist/$index_name" ]] || die "$index_name is reserved for the release channel"
touch "$dist/.nojekyll"

scratch=$(mktemp -d)
ref="refs/dotm-pages/$(basename "$scratch")"
cleanup() {
    git -C "$repo" update-ref -d "$ref" 2>/dev/null || true
    rm -rf -- "$scratch"
}
trap cleanup EXIT

index_file=$scratch/index
tree=$(
    export GIT_INDEX_FILE=$index_file
    git -C "$repo" --work-tree="$dist" add --all -- .
    git -C "$repo" write-tree
)

if (( dry_run )); then
    printf 'Dry run succeeded. Built %s (tree %s) for %s %s.\n' "$dist" "$tree" "$remote" "$branch"
    exit 0
fi

parents=()
if observed=$(git -C "$repo" ls-remote --refs -- "$remote" "refs/heads/$branch") && [[ -n "$observed" ]]; then
    git -C "$repo" fetch --no-tags --no-write-fetch-head -- "$remote" "refs/heads/$branch:$ref"
    old_commit=$(git -C "$repo" rev-parse "$ref")
    # The release publisher owns the index on the same branch.
    git -C "$repo" ls-tree "$old_commit" -- "$index_name" |
        GIT_INDEX_FILE="$index_file" git -C "$repo" update-index --index-info
    tree=$(GIT_INDEX_FILE="$index_file" git -C "$repo" write-tree)
    old_tree=$(git -C "$repo" rev-parse "$old_commit^{tree}")
    if [[ "$old_tree" == "$tree" ]]; then
        printf 'dotm docs: %s/%s already matches built site (%s).\n' "$remote" "$branch" "$tree"
        exit 0
    fi
    parents=(-p "$old_commit")
fi

source_sha=$(git -C "$repo" rev-parse HEAD)
commit=$(git -C "$repo" -c user.name='dotm docs' -c user.email='dotm-docs@users.noreply.github.com' \
    commit-tree "$tree" "${parents[@]}" -m "Deploy documentation for $source_sha")
git -C "$repo" push -- "$remote" "$commit:refs/heads/$branch"
printf 'Deployed documentation %s to %s/%s (%s).\n' "$source_sha" "$remote" "$branch" "$commit"
