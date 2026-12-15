#!/usr/bin/env bash
# Runs on VM-A with the verified package and a private working directory.
set +x
set -euo pipefail
umask 077

dir=$1 case=$2 component=$3 version=$4 binary_sha=$5 cli=$6
export DOTM_LIVECD_PRODUCT_SHA=$7 DOTM_ARCH_SNAPSHOT=$8 DOTM_ARCH_AUR_CACHE=$9
package_sha=${10}
export DOTM_LIVECD_EXPECTED_VERSION=$version
cd -- "$dir"
[[ $(id -u) != 0 && -f /etc/arch-release && -O $dir && ! -e output ]]
systemd-detect-virt --vm --quiet
sudo -n true
ruby_version=$(ruby --disable-gems -rerb -e 'puts RUBY_VERSION')
[[ $ruby_version == 3.4.* ]] || {
    printf 'VM-A requires Ruby 3.4.x with ERB, found %s\n' "$ruby_version" >&2
    exit 1
}
printf 'VM-A Ruby %s with ERB\n' "$ruby_version"
if [[ $case != offline ]]; then
    unset DOTM_ARCH_AUR_CACHE
fi

printf '%s  dotm.pkg.tar.zst\n' "$package_sha" | sha256sum -c -
metadata=$(pacman -Qp -- dotm.pkg.tar.zst)
[[ $metadata == "dotm $version" ]] || {
    printf '%s\n' 'VM-A package metadata differs from the verified release' >&2
    exit 1
}
dotm=/usr/bin/dotm
sudo -n pacman -U --noconfirm -- dotm.pkg.tar.zst </dev/null
sudo -n pacman -Qkk dotm
printf '%s  %s\n' "$binary_sha" "$dotm" | sha256sum -c -
[[ $(pacman -Q dotm) == "$metadata" && $("$dotm" --version) == "dotm $cli" ]] || {
    printf '%s\n' 'VM-A installed dotm package or CLI version differs from the verified product' >&2
    exit 1
}
printf 'VM-A package %s, product SHA %s, CLI dotm %s\n' \
    "$metadata" "$DOTM_LIVECD_PRODUCT_SHA" "$cli"
bash "$dir/$component.sh" prepare "$case" "$dotm" "$dir/output"
[[ -d output && ! -L output ]]
