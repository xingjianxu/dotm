#!/usr/bin/env bash
set -euo pipefail

repo=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/../.." && pwd)
source_ref=refs/heads/master
skip_checks=0
dry_run=0
arch_image=${DOTM_ARCH_IMAGE:-docker.io/library/archlinux@sha256:4ae23828f35c51930f5c86bb48832100e371907cd9762bd1a1ff5dcee6dae062}
pacman_mirror=${DOTM_ARCH_PACMAN_MIRROR:-'https://mirrors.tuna.tsinghua.edu.cn/archlinux/$repo/os/$arch'}
pacman_volume=${DOTM_RELEASE_PACMAN_CACHE:-dotm-release-pacman-cache}
cargo_volume=${DOTM_RELEASE_CARGO_CACHE:-dotm-release-cargo-cache}
formal_tag='^refs/tags/v(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)$'

die() {
    printf 'dotm publish: %s\n' "$*" >&2
    exit 1
}

usage() {
    printf 'usage: %s [REF] [--skip-checks] [--dry-run]\n' "$0" >&2
    exit 2
}

pick_runtime() {
    if [[ -n "${DOTM_CONTAINER_RUNTIME:-}" ]]; then
        command -v "$DOTM_CONTAINER_RUNTIME" >/dev/null || die "missing container runtime: $DOTM_CONTAINER_RUNTIME"
        printf '%s\n' "$DOTM_CONTAINER_RUNTIME"
        return
    fi
    if command -v podman >/dev/null; then
        printf '%s\n' podman
    elif command -v docker >/dev/null; then
        printf '%s\n' docker
    else
        die 'missing container runtime (install podman or docker)'
    fi
}

while (($#)); do
    case "$1" in
        --skip-checks) skip_checks=1 ;;
        --dry-run) dry_run=1 ;;
        -h|--help)
            printf 'usage: %s [REF] [--skip-checks] [--dry-run]\n' "$0"
            exit 0
            ;;
        -*) usage ;;
        *)
            case "$1" in
                master) source_ref=refs/heads/master ;;
                refs/heads/master|refs/tags/v*) source_ref=$1 ;;
                v*) source_ref="refs/tags/$1" ;;
                *) die "unsupported release ref: $1" ;;
            esac
            ;;
    esac
    shift
done

for tool in git jq sha256sum; do
    command -v "$tool" >/dev/null || die "missing $tool"
done
if (( ! dry_run )); then
    command -v gh >/dev/null || die 'missing gh'
fi
runtime=$(pick_runtime)

git -C "$repo" fetch --no-tags origin '+refs/heads/master:refs/remotes/origin/master'
if [[ "$source_ref" == refs/heads/master ]]; then
    sha=$(git -C "$repo" rev-parse --verify 'refs/remotes/origin/master^{commit}')
    selector=latest
    prerelease=true
else
    [[ "$source_ref" =~ $formal_tag ]] || die "invalid formal release tag ref: $source_ref"
    git -C "$repo" fetch --no-tags origin "$source_ref"
    sha=$(git -C "$repo" rev-parse --verify 'FETCH_HEAD^{commit}')
    git -C "$repo" merge-base --is-ancestor "$sha" refs/remotes/origin/master ||
        die "tag $source_ref ($sha) is outside origin/master history"
    selector=${source_ref#refs/tags/}
    prerelease=false
fi

scratch=$(mktemp -d)
cleanup() {
    if (( ! dry_run )) || [[ -z "${artifacts:-}" ]]; then
        rm -rf -- "$scratch"
    fi
}
trap cleanup EXIT

checkout=$scratch/source
artifacts=$scratch/artifacts
staging=$scratch/staging
mkdir -m 0755 "$artifacts" "$staging"

printf '==> Checking out %s (%s)\n' "$source_ref" "$sha"
git clone --no-hardlinks --quiet "$repo" "$checkout"
git -C "$checkout" checkout --quiet --detach "$sha"
if [[ "$source_ref" != refs/heads/master ]]; then
    git -C "$checkout" update-ref "$source_ref" "$sha"
fi

if (( ! skip_checks )); then
    printf '==> Running local checks\n'
    bash "$checkout/scripts/check.sh" --skip-docs
fi

printf '==> Building and smoke-testing Arch package in %s (%s)\n' "$runtime" "$arch_image"
"$runtime" volume exists "$pacman_volume" >/dev/null 2>&1 || "$runtime" volume create "$pacman_volume" >/dev/null
"$runtime" volume exists "$cargo_volume" >/dev/null 2>&1 || "$runtime" volume create "$cargo_volume" >/dev/null

"$runtime" run --rm \
    -v "$checkout:/src:ro" \
    -v "$artifacts:/out" \
    -v "$pacman_volume:/var/cache/pacman/pkg" \
    -v "$cargo_volume:/cargo-cache" \
    -e "SOURCE_REF=$source_ref" \
    -e "EXPECTED_SHA=$sha" \
    -e "PACMAN_MIRROR=$pacman_mirror" \
    "$arch_image" \
    bash -euo pipefail -c '
        printf "Server = %s\n" "$PACMAN_MIRROR" > /etc/pacman.d/mirrorlist
        pacman -Syu --needed --noconfirm git rust jq ruby ruby-erb sqlite sudo
        useradd -m -s /bin/bash dotm-build
        cp -a /src /work
        chown -R dotm-build:dotm-build /work /cargo-cache
        checked_out_sha=$(runuser -u dotm-build -- git -C /work rev-parse HEAD)
        test "$checked_out_sha" = "$EXPECTED_SHA"
        package=$(runuser -u dotm-build -- env CARGO_HOME=/cargo-cache HOME=/home/dotm-build \
            /work/scripts/release/build-arch.sh build "$SOURCE_REF" /tmp/artifacts)
        # Ruby and rubygems depend on each other. Drop Ruby and its dependents
        # from this disposable container so the smoke install must restore them.
        pacman -Rc --noconfirm ruby
        /work/scripts/release/build-arch.sh smoke "$package" /tmp/artifacts/manifest.json
        install -m 0644 "$package" /tmp/artifacts/manifest.json /out/
    '

index=dotm-install-channel.json
manifest=$artifacts/manifest.json
[[ -s "$manifest" ]] || die 'container build did not produce manifest.json'
cp -- "$manifest" "$artifacts/$index"
tag=$(jq -er .tag "$manifest")
package=$(jq -er '.url | split("/") | last' "$manifest")
[[ -f "$artifacts/$package" ]] || die "container build did not produce $package"

printf '==> Verifying package and channel index\n'
verified=$(bash "$checkout/scripts/release/channel.sh" verify "$selector" "$artifacts/$index" \
    --package "$artifacts/$package")
[[ $(jq -er .git_sha <<<"$verified") == "$sha" ]] || die 'verified manifest git_sha differs'

if (( dry_run )); then
    printf 'Dry run succeeded. Artifacts kept at %s\n' "$artifacts"
    printf '%s\n' "$verified"
    exit 0
fi

create_options=(--verify-tag --generate-notes)
if [[ "$selector" == latest ]]; then
    create_options=(--target "$sha" --prerelease --notes "Tested Arch package for master commit $sha.")
fi

printf '==> Publishing GitHub Release %s\n' "$tag"
if ! gh release view "$tag" --repo xingjianxu/dotm --json isDraft,isPrerelease > "$staging/release.json" 2>/dev/null; then
    gh release create "$tag" --repo xingjianxu/dotm --draft --latest=false --title "$tag" "${create_options[@]}"
    gh release view "$tag" --repo xingjianxu/dotm --json isDraft,isPrerelease > "$staging/release.json"
fi
jq -e --argjson prerelease "$prerelease" \
    '.isPrerelease == $prerelease and (.isDraft | type == "boolean")' "$staging/release.json" >/dev/null ||
    die "existing release $tag has unexpected prerelease/draft state"

if jq -e '.isDraft' "$staging/release.json" >/dev/null; then
    gh release upload "$tag" "$artifacts/$package" "$artifacts/$index" --repo xingjianxu/dotm --clobber
fi

gh release download "$tag" --repo xingjianxu/dotm --pattern "$index" --pattern "$package" --dir "$staging"
published=$(bash "$checkout/scripts/release/channel.sh" verify "$selector" "$staging/$index" \
    --package "$staging/$package")
[[ $(jq -er .git_sha <<<"$published") == "$sha" ]] || die 'published release git_sha differs'

if jq -e '.isDraft' "$staging/release.json" >/dev/null; then
    if [[ "$selector" == latest ]]; then
        gh release edit "$tag" --repo xingjianxu/dotm --draft=false --latest=false
    else
        bash "$checkout/scripts/release/channel.sh" publish-stable "$tag"
    fi
fi

if [[ "$selector" == latest ]]; then
    printf '==> Publishing latest index to gh-pages and install-release-index\n'
    bash "$checkout/scripts/release/channel.sh" advance-latest origin "$staging/$index"
fi

printf 'Published %s (%s).\n' "$tag" "$package"
