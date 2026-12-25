#!/usr/bin/env bash
set -euo pipefail

source_root=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/../.." && pwd)

die() {
    printf 'dotm Arch release: %s\n' "$*" >&2
    exit 1
}

build() {
    local source_ref=$1 output=$2 sha crate_version version tag package pkginfo pkgrel digest count
    local staging work
    [[ $EUID != 0 ]] || die 'build the Arch package as an unprivileged user'
    sha=$(git -C "$source_root" rev-parse HEAD)
    crate_version=$(cargo metadata --manifest-path "$source_root/Cargo.toml" --locked --no-deps \
        --format-version 1 | jq -er '.packages[] | select(.name == "dotm") | .version')
    [[ "$crate_version" =~ ^(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)$ ]] ||
        die "unsupported Cargo release version: $crate_version"
    case "$source_ref" in
        refs/heads/master)
            [[ $(git -C "$source_root" rev-parse --is-shallow-repository) == false ]] ||
                die 'master packaging needs full Git history'
            count=$(git -C "$source_root" rev-list --count HEAD)
            version="$crate_version.r$count.g${sha:0:12}"
            tag="arch-master-$sha"
            ;;
        "refs/tags/v$crate_version")
            version=$crate_version
            tag="v$crate_version"
            [[ $(git -C "$source_root" rev-parse "$source_ref^{commit}") == "$sha" ]] ||
                die "checked out source differs from tag $tag"
            ;;
        *) die "ref $source_ref cannot release crate version $crate_version" ;;
    esac
    [[ ! -e "$output" && ! -L "$output" ]] || die "output already exists: $output"
    output=$(realpath -m -- "$output")
    staging=$(mktemp -d -- "$(dirname -- "$output")/.dotm-arch-package.XXXXXX")
    work=$(mktemp -d)
    (
        trap 'rm -rf -- "$staging" "$work"' EXIT
        cd "$source_root/packaging/arch"
        mkdir -- "$work/sources"
        export DOTM_ARCH_PKGVER="$version" PKGDEST="$staging" BUILDDIR="$work" SRCDEST="$work/sources"
        export SOURCE_DATE_EPOCH
        SOURCE_DATE_EPOCH=$(git -C "$source_root" log -1 --format=%ct)
        makepkg --cleanbuild --clean --noconfirm >&2
        local artifacts=("$staging"/*.pkg.tar.zst)
        [[ ${#artifacts[@]} == 1 && -f "${artifacts[0]}" ]] || die 'expected one .pkg.tar.zst package'
        package=${artifacts[0]}
        pkginfo=$(bsdtar -xOf "$package" .PKGINFO)
        pkgrel=$(awk -F ' = ' -v version="$version" '
            $1 == "pkgver" && index($2, version "-") == 1 { print substr($2, length(version) + 2) }
        ' <<<"$pkginfo")
        [[ "$pkgrel" =~ ^[1-9][0-9]*$ && "${package##*/}" == "dotm-$version-$pkgrel-x86_64.pkg.tar.zst" ]] ||
            die 'unexpected version, architecture or package archive filename'
        digest=$(sha256sum <"$package")
        jq -n --arg version "$version" --arg sha "$sha" --arg digest "${digest%% *}" \
            --arg tag "$tag" --argjson pkgrel "$pkgrel" --arg filename "${package##*/}" '
            {schema: 1, $version, $pkgrel, git_sha: $sha, sha256: $digest, $tag,
              arch: "x86_64", capabilities: ["bundle-v1", "bundle-v2", "install-apply-v1", "installed-workspace", "workspace-age-key", "secret-paths", "boot_systemd", "account_sudoers", "disks_fstab", "disks_directories"],
              url: "https://github.com/xingjianxu/dotm/releases/download/\($tag)/\($filename)"}
        ' >"$staging/manifest.json"
        mv -nT -- "$staging" "$output"
        [[ ! -d "$staging" ]] || die "output already exists: $output"
        printf '%s\n' "$output/${package##*/}"
    )
}

verify_fixed_resource() {
    local path=$1 expected=$2 owned=$3 sum
    [[ -f "$path" && ! -L "$path" ]] || die "missing or unsupported resource file: $path"
    [[ $(stat -c '%u:%g:%a' -- "$path") == 0:0:644 ]] || die "wrong resource owner or mode: $path"
    grep -Fxq -- "$path" <<<"$owned" || die "resource file is outside the package: $path"
    sum=$(sha256sum < "$path")
    [[ ${sum%% *} == "$expected" ]] || die "wrong resource SHA-256: $path"
}

verify_resources() (
    local directory=/usr/share/dotm owned path relative mode source_mode notice_digest
    # Read the same release pins makepkg used, with its variables and functions
    # scoped to this subshell.
    # shellcheck source=../../packaging/arch/PKGBUILD
    source "$source_root/packaging/arch/PKGBUILD"
    owned=$(pacman -Qlq dotm)
    diff -r --no-dereference -- "$source_root/builtin" "$directory/builtin" ||
        die 'installed built-in resources differ from the source checkout'
    while IFS= read -r relative; do
        path="$directory/$relative"
        if [[ ! -f "$path" || -L "$path" ]] || ! cmp -s -- "$source_root/$relative" "$path"; then
            die "installed runtime script differs from source: $path"
        fi
    done < "$source_root/packaging/arch/runtime-files"

    verify_fixed_resource "$directory/$_geo_seed_dir/geoip.dat" "$_geoip_sha256" "$owned"
    verify_fixed_resource "$directory/$_geo_seed_dir/geosite.dat" "$_geosite_sha256" "$owned"
    verify_fixed_resource "/$_geo_license_dir/LICENSE" "$_geo_license_sha256" "$owned"
    notice_digest=$(sha256sum < "$source_root/packaging/arch/loyalsoldier-v2ray-rules-dat.NOTICE")
    verify_fixed_resource "/$_geo_license_dir/NOTICE" "${notice_digest%% *}" "$owned"

    find "$directory" -print0 | while IFS= read -r -d '' path; do
        [[ $(stat -c '%u:%g' -- "$path") == 0:0 ]] || die "wrong resource owner: $path"
        if [[ -d "$path" && ! -L "$path" ]]; then
            mode=755
            grep -Fxq -- "$path/" <<<"$owned" || die "resource directory is outside the package: $path"
        else
            grep -Fxq -- "$path" <<<"$owned" || die "resource file is outside the package: $path"
            [[ -L "$path" ]] && continue
            [[ -f "$path" ]] || die "unsupported resource file: $path"
            relative=${path#"$directory/"}
            mode=644
            case "$relative" in
                "$_geo_seed_dir/geoip.dat" | "$_geo_seed_dir/geosite.dat") ;;
                *)
                    source_mode=$(stat -c '%a' -- "$source_root/$relative")
                    if (( 8#$source_mode & 0100 )); then
                        mode=755
                    fi
                    ;;
            esac
        fi
        [[ $(stat -c '%a' -- "$path") == "$mode" ]] || die "wrong resource mode: $path"
    done
    pacman -Qkk dotm
)

smoke_current_update() (
    local manifest scratch index_url pacman_log
    manifest=$(realpath -- "$1")
    scratch=$(mktemp -d)
    trap 'rm -rf -- "$scratch"' EXIT
    index_url=https://raw.githubusercontent.com/xingjianxu/dotm/install-release-index/dotm-install-channel.json
    cat >"$scratch/curl" <<'BASH'
#!/usr/bin/env bash
set -euo pipefail
output=
url=
while (( $# )); do
    case "$1" in
        --output) output=$2; shift ;;
        https://*) url=$1 ;;
    esac
    shift
done
printf '%s\n' "$url" >>"$DOTM_SMOKE_HTTP_LOG"
[[ "$url" == "$DOTM_SMOKE_INDEX_URL" && -n "$output" ]]
cp -- "$DOTM_SMOKE_MANIFEST" "$output"
BASH
    chmod +x "$scratch/curl"
    pacman_log=$(sha256sum /var/log/pacman.log)
    PATH="$scratch:$PATH" DOTM_SMOKE_MANIFEST="$manifest" DOTM_SMOKE_INDEX_URL="$index_url" \
        DOTM_SMOKE_HTTP_LOG="$scratch/http.log" /usr/bin/dotm update </dev/null
    [[ $(<"$scratch/http.log") == "$index_url" && $(sha256sum /var/log/pacman.log) == "$pacman_log" ]] ||
        die 'same-version update must only fetch the index'
)

smoke() {
    local package=$1 manifest=$2 installed state=/var/lib/dotm/state/state.db pkgver version git_sha digest pkginfo dependency
    [[ $EUID == 0 ]] || die 'run the package smoke check as root in an isolated Arch guest or container'
    if pacman -Q dotm >/dev/null 2>&1 || getent group dotm >/dev/null ||
        [[ -e /var/lib/dotm || -e /run/dotm || -e /usr/share/dotm || -L /usr/share/dotm ]]; then
        die 'the package smoke check needs an Arch environment with no existing dotm state'
    fi
    digest=$(sha256sum <"$package")
    [[ "${digest%% *}" == "$(jq -er '.sha256' "$manifest")" ]] || die 'package SHA-256 digest differs'
    pkgver=$(jq -er '"\(.version)-\(.pkgrel)"' "$manifest")
    version=$(jq -er '.version | split(".r")[0]' "$manifest")
    git_sha=$(jq -er '.git_sha' "$manifest")
    [[ "$git_sha" =~ ^[a-f0-9]{40}$ ]] || die 'manifest Git SHA must be a full commit ID'
    pkginfo=$(bsdtar -xOf "$package" .PKGINFO)
    for dependency in jq ruby ruby-erb; do
        grep -Fxq -- "depend = $dependency" <<<"$pkginfo" ||
            die "package lacks required dependency: $dependency"
    done
    pacman -U --noconfirm -- "$package"
    pacman -Q jq ruby ruby-erb
    installed=$(pacman -Q dotm)
    [[ "$installed" == "dotm $pkgver" && $(/usr/bin/dotm --version) == "dotm $version ($git_sha)" ]] ||
        die 'installed package or executable version differs from the manifest'
    verify_resources
    getent group dotm
    [[ $(stat -c '%U:%G %a' /usr/bin/dotm) == 'root:root 755' &&
        $(stat -c '%U:%G %a' /var/lib/dotm) == 'root:root 755' &&
        $(stat -c '%U:%G %a' /var/lib/dotm/state) == 'root:dotm 2775' &&
        $(stat -c '%U:%G %a' /var/lib/dotm/originals) == 'root:dotm 1770' &&
        $(stat -c '%U:%G %a' /run/dotm) == 'root:dotm 2775' &&
        $(stat -c '%U:%G %a' /run/dotm/apply.lock) == 'root:dotm 660' &&
        $(stat -c '%U:%G %a' "$state") == 'root:dotm 664' ]] || die 'sysusers, tmpfiles or state hook did not initialize expected paths'
    [[ $(sqlite3 -readonly -batch "$state" 'PRAGMA journal_mode; PRAGMA integrity_check; SELECT count(*) FROM host_binding; SELECT count(*) FROM apply_runs;') == $'delete\nok\n0\n0' ]] ||
        die 'initialized state database does not match an empty rollback-journal database'
    if [[ $(jq -er .tag "$manifest") == "arch-master-$git_sha" ]]; then
        smoke_current_update "$manifest"
    fi
    printf '%s\n' "$installed"
    /usr/bin/dotm --version
    stat -c '%n %U:%G %a' /var/lib/dotm /var/lib/dotm/state /run/dotm /run/dotm/apply.lock "$state"
}

[[ $# == 3 ]] || die 'usage: build-arch.sh build SOURCE_REF OUTPUT_DIR | smoke PACKAGE MANIFEST'
[[ $(uname -m) == x86_64 ]] || die 'the release package requires Arch Linux x86_64'
# shellcheck disable=SC1091
source /etc/os-release
[[ ${ID:-} == arch ]] || die 'the release package requires Arch Linux x86_64'
case "$1" in
    build) build "$2" "$3" ;;
    smoke) smoke "$2" "$3" ;;
    *) die "unsupported command: $1" ;;
esac
