#!/usr/bin/env bash
set -Eeuo pipefail
umask 077
export LC_ALL=C

[[ ${1:-} == disposable-arch-vm && $# == 1 && $EUID == 0 && -f /etc/arch-release &&
   $(systemd-detect-virt --vm) == kvm && $(</proc/sys/kernel/hostname) == dotm-control ]] || {
    echo "Run as root on a fresh Arch VM-A with the candidate package: $0 disposable-arch-vm" >&2
    exit 2
}
# This test owns the four image files, all /mnt paths below and the temporary unit
# override. The disposable guest is discarded after copying the evidence out.
evidence=$(mktemp -d /var/tmp/dotm-511.XXXXXXXX)
printf 'Evidence: %s\n' "$evidence"
trap 'printf "Failed at line %s; evidence: %s\n" "$LINENO" "$evidence" >&2' ERR
dotm --version
ruby --disable-gems -rerb -e 'abort unless RUBY_VERSION.start_with?("3.4."); puts RUBY_VERSION'
sha256sum /usr/bin/dotm

workspace=$evidence/workspace
base=/mnt/dotm-511
ext4=$base-ext4
xfs=$base-xfs
single=$base-single
multi=$base-multi
backup=$base-backup
scratch=$evidence/scratch
host=disk-directories
disk_file=$workspace/hosts/$host/disks.rb
mkdir -p -- "$workspace/hosts/$host" "$scratch"
cd "$workspace"
[[ ! -e /var/lib/dotm/disk-binding.json ]]
[[ -z $(sqlite3 -readonly /var/lib/dotm/state/state.db 'select host from host_binding') ]]
for path in "$ext4" "$xfs" "$single" "$multi" "$backup"; do
    [[ ! -e $path && ! -L $path ]]
done

record() {
    local case_name=$1 expected=$2 code=0
    shift 2
    "$@" >"$evidence/$case_name.out" 2>"$evidence/$case_name.err" || code=$?
    printf '%s\t%s\n' "$case_name" "$code" | tee -a "$evidence/exits.tsv"
    if [[ $code != "$expected" && ! ( $expected == fail && $code != 0 ) ]]; then
        cat "$evidence/$case_name.out" "$evidence/$case_name.err" >&2
        return 1
    fi
}

layout() {
    cat <<RUBY
disk :data, device: :runtime do
  gpt do
    partition :ext, size: '384MiB' do
      filesystem :ext4, label: 'DOTM511EXT4', mountpoint: '$ext4'$1
    end
    partition :xfs, size: '384MiB' do
      filesystem :xfs, label: 'DOTM511XFS', mountpoint: '$xfs' do
        directory 'reports', mode: 0o740
      end
    end
    partition :single, size: '384MiB' do
      filesystem :btrfs, label: 'DOTM511SINGLE', mountpoint: '$single' do
        directory 'compile'
      end
    end
    partition :multi, size: :remaining do
      filesystem :btrfs, label: 'DOTM511MULTI' do
        subvolume '@work', mountpoint: '$multi' do
          directory 'cache/ready'
        end
        subvolume '@backup', mountpoint: '$backup' do
          directory '.', mode: 0o700
          directory 'weekly'
        end
      end
    end
  end
end
RUBY
}

ext4_directories=$' do\n        directory ".", mode: 0o750, owner: "dotm511owner", group: 0\n        directory "jobs/ready", mode: 0o700, owner: "dotm511owner"\n        directory "keep"\n      end'
printf "account 'dotm511owner', uid: 29151, primary_group: \"users\", create_home: false\n" >"$workspace/hosts/$host/host.rb"
layout "$ext4_directories" >"$disk_file"
record check 0 dotm check --build -H "$host"
cp -- /etc/fstab "$evidence/original.fstab"

# Each loop device comes from a new private image file. Labels are unique in the guest.
for disk in ext4 xfs single multi; do
    truncate -s 384M -- "$evidence/$disk.img"
done
dev_ext4=$(losetup --find --show -- "$evidence/ext4.img")
dev_xfs=$(losetup --find --show -- "$evidence/xfs.img")
dev_single=$(losetup --find --show -- "$evidence/single.img")
dev_multi=$(losetup --find --show -- "$evidence/multi.img")
mkfs.ext4 -q -L DOTM511EXT4 -- "$dev_ext4"
mkfs.xfs -q -L DOTM511XFS -- "$dev_xfs"
mkfs.btrfs -q -L DOTM511SINGLE -- "$dev_single"
mkfs.btrfs -q -L DOTM511MULTI -- "$dev_multi"
mount "$dev_ext4" "$scratch"
install -d -m 0711 -- "$scratch/keep"
printf 'persist\n' >"$scratch/keep/data"
umount "$scratch"
mount "$dev_single" "$scratch"
btrfs subvolume create "$scratch/@single"
umount "$scratch"
mount "$dev_multi" "$scratch"
btrfs subvolume create "$scratch/@work"
btrfs subvolume create "$scratch/@backup"
umount "$scratch"
udevadm settle

dotm config set host "$host"
record preview 0 dotm plan --json
jq -e --arg path "$ext4/jobs/ready" '
  any(.hosts[0].disks.directories[];
      .path == $path and .status == "mount_pending" and .mode == 448 and .owner == "dotm511owner")
' "$evidence/preview.out"
for path in "$ext4" "$xfs" "$single" "$multi" "$backup"; do
    [[ ! -e $path ]]
done
cmp /etc/fstab "$evidence/original.fstab"

# An unrelated mount must be rejected even though it has a writable directory.
mkdir -- "$ext4"
mount -t tmpfs none "$ext4"
record wrong-mount fail dotm apply --json
[[ ! -e $ext4/jobs && ! -e $ext4/keep ]]
umount "$ext4"
rmdir "$ext4"

# Make the generated unit skip activation once. An empty root-owned mountpoint
# may be created, but none of the directory declarations may apply to it.
unit=$(systemd-escape --path --suffix=mount "$ext4")
dropin=/etc/systemd/system/$unit.d
mkdir -- "$dropin"
printf '[Unit]\nConditionPathExists=/run/dotm-511-allow-mount\n' >"$dropin/50-fixture.conf"
record failed-activation fail dotm apply --json
record still-unmounted 1 findmnt -n -M "$ext4"
[[ $(stat -c '%u:%g %a' "$ext4") == '0:0 755' && -z $(ls -A "$ext4") ]]
unlink "$dropin/50-fixture.conf"
rmdir "$dropin"
systemctl daemon-reload

record apply 0 dotm apply --json
[[ $(findmnt -n -M "$ext4" -o FSTYPE) == ext4 ]]
[[ $(findmnt -n -M "$xfs" -o FSTYPE) == xfs ]]
[[ $(findmnt -n -M "$single" -o FSTYPE,FSROOT) == 'btrfs /@single' ]]
[[ $(findmnt -n -M "$multi" -o FSTYPE,FSROOT) == 'btrfs /@work' ]]
[[ $(findmnt -n -M "$backup" -o FSTYPE,FSROOT) == 'btrfs /@backup' ]]
[[ $(stat -c '%u:%g %a' "$ext4") == '29151:0 750' ]]
[[ $(stat -c '%u:%g %a' "$ext4/jobs") == '0:0 755' ]]
[[ $(stat -c '%u:%g %a' "$ext4/jobs/ready") == '29151:0 700' ]]
[[ $(stat -c %a "$ext4/keep") == 711 && $(<"$ext4/keep/data") == persist ]]
[[ $(stat -c %a "$xfs/reports") == 740 && $(stat -c %a "$backup") == 700 ]]
[[ -d $single/compile && -d $multi/cache/ready && -d $backup/weekly ]]

record idle 0 dotm plan --json
python - "$evidence/idle.out" <<'PY'
import json
import sys
with open(sys.argv[1]) as source:
    host, = json.load(source)["hosts"]
assert all(change["change"] == "unchanged" for change in host["changes"]), host
assert host["disks"]["activations"] == [], host
assert not host["disks"].get("directories"), host
PY
chmod 0755 -- "$ext4/jobs/ready"
chown 0 -- "$ext4/jobs/ready"
chgrp 1 -- "$ext4/jobs/ready"
record drift 0 dotm plan --json
jq -e --arg path "$ext4/jobs/ready" '
  .hosts[0].disks.directories as $dirs |
  ($dirs | length) == 1 and $dirs[0].path == $path and
  ($dirs[0].diff | map(.attribute) | sort) == ["mode", "owner"]
' "$evidence/drift.out"
record repair 0 dotm apply --json
[[ $(stat -c '%u:%g %a' "$ext4/jobs/ready") == '29151:1 700' ]]

mkdir -- "$evidence/elsewhere"
ln -s -- "$evidence/elsewhere" "$ext4/traps"
layout "${ext4_directories%$'\n      end'}"$'\n        directory "traps/unsafe"\n      end' >"$disk_file"
record symlink fail dotm apply --json
[[ ! -e $evidence/elsewhere/unsafe && -L $ext4/traps ]]
unlink "$ext4/traps"
mkdir "$ext4/traps"
mount --bind "$evidence/elsewhere" "$ext4/traps"
record bind-mount fail dotm apply --json
[[ ! -e $evidence/elsewhere/unsafe ]]
umount "$ext4/traps"
rmdir "$ext4/traps"

layout '' >"$disk_file"
record withdrawal 0 dotm apply --json
[[ $(stat -c '%u:%g %a' "$ext4/jobs/ready") == '29151:1 700' ]]
[[ $(<"$ext4/keep/data") == persist ]]
echo 'Verified disk directories on ext4, XFS, Btrfs single, and Btrfs multi.'
