#!/usr/bin/env bash
set -Eeuo pipefail
export LC_ALL=C

# Run after first boot of either installed fixture. For an image, wait until its
# generated first-boot service has been started before running this check.
[[ $EUID == 0 && -f /etc/arch-release && $(systemd-detect-virt --vm) == kvm &&
   $(</proc/sys/kernel/hostname) == dotm511install && ! -e /run/archiso ]]
dotm --version
sha256sum /usr/bin/dotm
device=$(findmnt -en -M /archive -o SOURCE)
partuuid=$(blkid -c /dev/null -s PARTUUID -o value -- "$device")
[[ -n $partuuid && $(findmnt -n -M /archive -o FSTYPE) == ext4 ]]
jq -e --arg partuuid "$partuuid" '
  .host == "dotm511install" and
  any(.partitions[];
    .disk == "system" and .partition == "archive" and .fs == "ext4" and .partuuid == $partuuid)
' /var/lib/dotm/disk-binding.json
[[ $(stat -c '%u:%g %a' /var/lib/dotm511-system) == '0:0 700' ]]
[[ $(stat -c '%u:%g %a' /archive) == '29151:0 770' ]]
[[ $(stat -c '%u:%g %a' /archive/jobs) == '0:0 755' ]]
[[ $(stat -c '%u:%g %a' /archive/jobs/ready) == '29151:0 700' ]]

# Look through a non-recursive root bind to ensure the underlying mount
# directory never received jobs/ready. Isolate the temporary mount namespace.
unshare --mount --propagation private /usr/bin/bash -ec '
    root_view=$(mktemp -d /var/tmp/dotm511-root-view.XXXXXXXX)
    trap '\''umount "$root_view"; rmdir -- "$root_view"'\'' EXIT
    mount --bind / "$root_view"
    [[ ! -e $root_view/archive/jobs ]]
'
echo 'Verified installed filesystem identity, directory attributes, and the untouched mountpoint.'
