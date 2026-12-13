#!/usr/bin/env bash
set -euo pipefail

# The reserved Arch guest exposes these disposable disks under fixed QEMU serials.
if [[ $# != 1 || $EUID != 0 ]]; then
    printf 'Usage inside the reserved Arch KVM guest: sudo bash %s /path/to/dotm\n' "$0" >&2
    exit 2
fi
[[ $(systemd-detect-virt) == kvm ]]
[[ $(findmnt -n -o FSTYPE --mountpoint /run) == tmpfs ]]
dotm=$(realpath -e -- "$1")
[[ -f $dotm && -x $dotm ]]
ruby_version=$(ruby --disable-gems -rerb -e 'puts RUBY_VERSION')
[[ $ruby_version == 3.4.* ]]

xfs=/dev/vdb
ext4=/dev/vdc
btrfs=/dev/vdd
archive=/dev/vde
for device in "$xfs" "$ext4" "$btrfs" "$archive"; do
    read -r kind serial capacity < <(lsblk -bdno TYPE,SERIAL,SIZE -- "$device")
    [[ $kind == disk && $serial == "DOTMTEST${device: -1}" && $capacity == 10737418240 ]] || {
        printf 'Unexpected identity for disposable disk %s\n' "$device" >&2
        exit 2
    }
    if lsblk -nr -o MOUNTPOINTS -- "$device" | grep -q '[^[:space:]]'; then
        printf 'A partition of %s is already mounted\n' "$device" >&2
        exit 2
    fi
done
if [[ $(readlink "/proc/$$/ns/mnt") == "$(readlink /proc/1/ns/mnt)" ]]; then
    exec unshare --mount --propagation private bash "$0" "$dotm"
fi

work=$(mktemp -d /run/dotm-d2.XXXXXXXX)
root=$work/root
top=$work/top
cleanup() {
    local status=$?
    if mountpoint -q "$root"; then umount -R -- "$root" || exit 1; fi
    if mountpoint -q "$top"; then umount -- "$top" || exit 1; fi
    rm -r -- "$work"
    exit "$status"
}
trap cleanup EXIT
mkdir -p "$root" "$top" "$work/hosts/lab"
cd "$work"
export XDG_CONFIG_HOME=$work/config XDG_CACHE_HOME=$work/cache
printf "%s\n" "default_user 'alice'" > hosts/lab/host.rb
declare -a bindings=() answers=()

expected_failure() {
    local pattern=$1
    shift
    if "$@" > "$work/rejected.log" 2>&1; then
        printf 'Unexpected success from %q\n' "$*" >&2
        return 1
    fi
    cat -- "$work/rejected.log"
    grep -Eiq -- "$pattern" "$work/rejected.log"
}

with_terminal() {
    local command
    printf -v command '%q ' "$@"
    printf '%s\n' "${answers[@]}" | timeout 120 script --quiet --return --command "$command" /dev/null
}

provision() {
    local script=$1 role=$2 device=$3
    answers=("ERASE lab/$role $device")
    with_terminal bash "$script" provision "$role" "${bindings[@]}"
}

part_uuid() {
    blkid -p -o value -s UUID -- "$1"
}

fingerprint() {
    local disk=$1 partition
    sfdisk --dump "$disk"
    while IFS= read -r partition; do
        blkid -p -o export -- "$partition"
    done < <(lsblk -lnpo PATH,TYPE -- "$disk" | awk '$2 == "part" { print $1 }')
}

subvol_uuid() {
    btrfs subvolume show -- "$1" | awk '$1 == "UUID:" && NF == 2 { print $2 }'
}

printf 'Binary SHA-256 and test environment\n'
sha256sum -- "$dotm"
printf 'Ruby %s\n' "$ruby_version"
lsblk -bdno PATH,LOG-SEC,SIZE,SERIAL -- "$xfs" "$ext4" "$btrfs" "$archive"

cat > hosts/lab/disks.rb <<'RUBY'
disk :system, device: :runtime, preset: :gpt_xfs, home: true, home_size: "1GiB"
disk :archive, device: :runtime do
  gpt do
    partition :files, size: :remaining, label: "ARCHIVE" do
      filesystem :ext4, mountpoint: "/srv/archive"
    end
  end
end
RUBY
"$dotm" disk generate --host lab --output xfs.sh
bindings=(--device "system=$xfs" --device "archive=$archive")
provision xfs.sh system "$xfs"
provision xfs.sh archive "$archive"
bash xfs.sh mount --root "$root" "${bindings[@]}"
printf 'old root\n' > "$root/root-marker"
printf 'existing ESP\n' > "$root/boot/esp-marker"
install -d -o 12345 -g 12345 -- "$root/home/alice"
printf 'existing HOME\n' > "$root/home/alice/home-marker"
chown 12345:12345 -- "$root/home/alice/home-marker"
printf 'existing data\n' > "$root/srv/archive/data-marker"
bash xfs.sh unmount --root "$root" "${bindings[@]}"
sfdisk --dump "$xfs" > xfs.table
old_root_uuid=$(part_uuid "${xfs}2")
home_uuid=$(part_uuid "${xfs}3")
fingerprint "$xfs" > xfs.before
fingerprint "$archive" > archive.before

expect_home=(--home-owner alice=12345:12345)
bash xfs.sh reinstall --plan --state "$work/preview" "${bindings[@]}" "${expect_home[@]}"
[[ ! -e $work/preview ]]
expected_failure 'home|owner|uid' bash xfs.sh reinstall --plan "${bindings[@]}" --home-owner alice=12346:12346
ln -s -- "$xfs" "$work/system-alias"
expected_failure 'same|duplicate|alias' bash xfs.sh reinstall --plan \
    --device "system=$xfs" --device "archive=$work/system-alias" "${expect_home[@]}"
expected_failure 'missing|device|resolve' bash xfs.sh reinstall --plan --device "system=$xfs" \
    --device "archive=/dev/dotm-d2-missing" "${expect_home[@]}"
expected_failure 'protected|media|in use' bash xfs.sh reinstall --plan \
    "${bindings[@]}" "${expect_home[@]}" --protect "${xfs}2"

# A different declared ESP size must not be accepted for a selective reinstall.
sed -i '1s/home: true/esp: { size: "2GiB" }, home: true/' hosts/lab/disks.rb
"$dotm" disk generate --host lab --output mismatched.sh
expected_failure 'partition|boundary|layout|sector' bash mismatched.sh reinstall --plan \
    "${bindings[@]}" "${expect_home[@]}"

# Authorizing archive still requires its own final confirmation.
answers=("ERASE lab/system $xfs" "cancel")
expected_failure 'cancel|confirm|authorization' with_terminal bash xfs.sh reinstall --state "$work/refused" \
    "${bindings[@]}" "${expect_home[@]}" --format-data archive
cmp xfs.before <(fingerprint "$xfs")
cmp archive.before <(fingerprint "$archive")

# An empty response for archive leaves the filesystem and data intact.
answers=("" "ERASE lab/system $xfs")
with_terminal bash xfs.sh reinstall --state "$work/reinstalled-xfs" "${bindings[@]}" "${expect_home[@]}"
[[ $(part_uuid "${xfs}2") != "$old_root_uuid" && $(part_uuid "${xfs}3") == "$home_uuid" ]]
cmp xfs.table <(sfdisk --dump "$xfs")
cmp archive.before <(fingerprint "$archive")
bash xfs.sh mount --root "$root" "${bindings[@]}"
[[ ! -e $root/root-marker ]]
grep -Fxq 'existing ESP' "$root/boot/esp-marker"
grep -Fxq 'existing HOME' "$root/home/alice/home-marker"
[[ $(stat -c '%u:%g' "$root/home/alice/home-marker") == 12345:12345 ]]
grep -Fxq 'existing data' "$root/srv/archive/data-marker"
bash xfs.sh unmount --root "$root" "${bindings[@]}"

cat > hosts/lab/disks.rb <<'RUBY'
disk :system, device: :runtime do
  gpt do
    partition :root, size: "2GiB", label: "ROOT" do
      filesystem :ext4, mountpoint: "/"
    end
    partition :keep, size: "2GiB", label: "KEEP" do
      filesystem :ext4, mountpoint: "/keep"
    end
    partition :replace, size: :remaining, label: "REPLACE" do
      filesystem :ext4, mountpoint: "/replace"
    end
  end
end
RUBY
"$dotm" disk generate --host lab --output ext4.sh
bindings=(--device "system=$ext4")
provision ext4.sh system "$ext4"
bash ext4.sh mount --root "$root" "${bindings[@]}"
printf 'old root\n' > "$root/old"
printf 'preserved ext4\n' > "$root/keep/marker"
printf 'old second filesystem\n' > "$root/replace/old"
bash ext4.sh unmount --root "$root" "${bindings[@]}"
sfdisk --dump "$ext4" > ext4.table
old_root_uuid=$(part_uuid "${ext4}1")
keep_uuid=$(part_uuid "${ext4}2")
old_replace_uuid=$(part_uuid "${ext4}3")
expected_failure 'nonempty|not empty|clean' bash ext4.sh reinstall --plan "${bindings[@]}" --keep system/root

# Stop the first invocation immediately after its first verified checkpoint.
mkdir "$work/inject"
cat > "$work/inject/sync" <<'BASH'
#!/usr/bin/env bash
set -euo pipefail
"$DOTM_D2_REAL_SYNC" "$@"
checkpoint=$DOTM_D2_STATE/checkpoint
if [[ ${!#} == "$DOTM_D2_STATE" && -f $checkpoint ]]; then
    read -r position digest < "$checkpoint"
    if [[ $position == 1 ]]; then kill -TERM "$DOTM_D2_RUN_PID"; fi
fi
BASH
chmod +x "$work/inject/sync"
state=$work/reinstalled-ext4
answers=("ERASE lab/system $ext4")
expected_failure 'interrupted.*TERM' with_terminal env PATH="$work/inject:$PATH" \
    DOTM_D2_REAL_SYNC="$(command -v sync)" DOTM_D2_STATE="$state" \
    bash -c 'export DOTM_D2_RUN_PID=$$; exec bash "$@"' -- ext4.sh reinstall --state "$state" \
    "${bindings[@]}" --rebuild system/replace
new_root_uuid=$(part_uuid "${ext4}1")
[[ $new_root_uuid != "$old_root_uuid" && $(part_uuid "${ext4}3") == "$old_replace_uuid" ]]
bash ext4.sh reinstall --resume --state "$state" "${bindings[@]}"
new_replace_uuid=$(part_uuid "${ext4}3")
[[ $(part_uuid "${ext4}1") == "$new_root_uuid" && $(part_uuid "${ext4}2") == "$keep_uuid" ]]
[[ $new_replace_uuid != "$old_replace_uuid" ]]
bash ext4.sh reinstall --resume --state "$state" "${bindings[@]}"
[[ $(part_uuid "${ext4}1") == "$new_root_uuid" && $(part_uuid "${ext4}3") == "$new_replace_uuid" ]]
cmp ext4.table <(sfdisk --dump "$ext4")
bash ext4.sh mount --root "$root" "${bindings[@]}"
[[ ! -e $root/old && ! -e $root/replace/old ]]
grep -Fxq 'preserved ext4' "$root/keep/marker"
bash ext4.sh unmount --root "$root" "${bindings[@]}"

printf '%s\n' "disk :system, device: :runtime, preset: :gpt_btrfs" > hosts/lab/disks.rb
"$dotm" disk generate --host lab --output btrfs-no-snapper.sh
bindings=(--device "system=$btrfs")
provision btrfs-no-snapper.sh system "$btrfs"

# The guest already provides Snapper and Btrfs. No package archives are fetched.
mkdir snapper-packages
python3 - <<'PY'
import json
from pathlib import Path
import subprocess

versions = subprocess.check_output(["pacman", "-Q", "snapper", "btrfs-progs"], text=True)
requirements = [
    {"name": name, "version": version, "dependencies": []}
    for name, version in (line.split() for line in versions.splitlines())
]
Path("snapper-packages/manifest.json").write_text(json.dumps(
    {"version": 1, "architecture": "x86_64", "requirements": requirements, "packages": []}
))
PY
printf '%s\n' "disk :system, device: :runtime, preset: :gpt_btrfs, snapper: true" > hosts/lab/disks.rb
"$dotm" disk generate --host lab --output btrfs.sh --arch-packages snapper-packages
mount -t btrfs -o subvolid=5 -- "${btrfs}2" "$top"
btrfs subvolume create "$top/@root_snapshots"
chmod 0700 -- "$top/@root_snapshots"
mkdir -p -- "$top/@root_snapshots/1"
printf 'old Btrfs root\n' > "$top/@root/root-marker"
printf 'existing Btrfs HOME\n' > "$top/@home/home-marker"
btrfs subvolume snapshot -r "$top/@root" "$top/@root_snapshots/1/snapshot"
cat > "$top/@root_snapshots/1/info.xml" <<'XML'
<?xml version="1.0"?>
<snapshot>
  <type>single</type>
  <num>1</num>
  <date>2026-12-13 00:00:00</date>
  <description>Before selective reinstall</description>
</snapshot>
XML
old_root_uuid=$(subvol_uuid "$top/@root")
home_uuid=$(subvol_uuid "$top/@home")
store_uuid=$(subvol_uuid "$top/@root_snapshots")
snapshot_uuid=$(subvol_uuid "$top/@root_snapshots/1/snapshot")
filesystem_uuid=$(part_uuid "${btrfs}2")
umount -- "$top"
expected_failure 'snapper|snapshot|history|ownership' bash btrfs.sh reinstall --plan "${bindings[@]}"

# Seed the ownership record format used by earlier dotm builds.
mount -t btrfs -o subvolid=5 -- "${btrfs}2" "$top"
install -d -m 0700 -- "$top/@root/var/lib/dotm-disk"
install -d -- "$top/@root/etc/snapper/configs"
config=$top/@root/etc/snapper/configs/root
printf 'SUBVOLUME="/"\nFSTYPE="btrfs"\n' > "$config"
read -r config_sha _ < <(sha256sum -- "$config")
printf 'lab\troot\t%s\t%s\t%s\n%s\n' "$filesystem_uuid" "$old_root_uuid" "$store_uuid" "$config_sha" \
    > "$top/@root/var/lib/dotm-disk/config.root"
chmod 0600 -- "$top/@root/var/lib/dotm-disk/config.root"
umount -- "$top"
sfdisk --dump "$btrfs" > btrfs.table
answers=("ERASE lab/system $btrfs")
state=$work/reinstalled-btrfs
with_terminal bash btrfs.sh reinstall --state "$state" "${bindings[@]}"
[[ $(part_uuid "${btrfs}2") == "$filesystem_uuid" ]]
cmp btrfs.table <(sfdisk --dump "$btrfs")
mount -t btrfs -o subvolid=5 -- "${btrfs}2" "$top"
new_root_uuid=$(subvol_uuid "$top/@root")
[[ $new_root_uuid != "$old_root_uuid" && ! -e $top/@root/root-marker ]]
[[ $(subvol_uuid "$top/@home") == "$home_uuid" ]]
[[ $(subvol_uuid "$top/@root_snapshots") == "$store_uuid" ]]
[[ $(subvol_uuid "$top/@root_snapshots/1/snapshot") == "$snapshot_uuid" ]]
grep -Fxq 'existing Btrfs HOME' "$top/@home/home-marker"
grep -Fxq 'old Btrfs root' "$top/@root_snapshots/1/snapshot/root-marker"
grep -Fxq -- "$(printf 'lab\troot\t%s\t%s\t%s' "$filesystem_uuid" "$old_root_uuid" "$store_uuid")" "$state/snapper.root"
grep -Fxq -- "$(printf 'lab\troot\t%s\t%s\t%s' "$filesystem_uuid" "$new_root_uuid" "$store_uuid")" "$state/snapper.root"
umount -- "$top"

printf '%s\n' 'Guest selective reinstall checks passed.'
