#!/usr/bin/env bash
set -Eeuo pipefail
umask 077
export LC_ALL=C

# daily: run on a fresh, disposable Arch VM-A with the test package installed.
# Boot VM-A from a named Btrfs root subvolume with no external fstab row for /.
# Attach an empty 1 GiB virtio disk with serial DOTM-FSTAB-TEST in this VM only.
# installed: run on the first boot of either installer result, using the ordinary
# bundle built from the same declaration on the initiating machine.
[[ $EUID == 0 && -f /etc/arch-release && $(systemd-detect-virt --vm) == kvm ]] || {
    echo 'Run as root in a disposable Arch KVM guest' >&2
    exit 2
}
case "${1:-}" in
    daily | installed) [[ $# == 2 ]] ;;
    *) echo "Usage: $0 daily DEVICE | installed BUNDLE" >&2; exit 2 ;;
esac

evidence=$(mktemp -d /var/tmp/dotm-disks-fstab.XXXXXXXX)
printf 'Evidence: %s\n' "$evidence"
trap 'printf "Failed at line %s. Evidence: %s\n" "$LINENO" "$evidence" >&2' ERR
dotm --version
sha256sum /usr/bin/dotm
pacman -Q dotm systemd util-linux

fstab=/etc/fstab
binding=/var/lib/dotm/disk-binding.json
database=/var/lib/dotm/state/state.db

record() {
    local name=$1 expected=$2 code=0
    shift 2
    "$@" > "$evidence/$name.out" 2> "$evidence/$name.err" || code=$?
    printf '%s\t%s\n' "$name" "$code" >> "$evidence/exits.tsv"
    if [[ $code != "$expected" && ! ( $expected == fail && $code != 0 ) ]]; then
        cat "$evidence/$name.out" "$evidence/$name.err" >&2
        printf '%s expected %s, got %s\n' "$name" "$expected" "$code" >&2
        return 1
    fi
}

reject_match() {
    local status=0
    grep -q "$@" || status=$?
    [[ $status == 1 ]]
}

check_json() {
    local name=$1 assertion=$2
    shift 2
    python - "$evidence/$name.out" "$assertion" "$@" <<'PY'
import json
import sys

with open(sys.argv[1]) as source:
    report = json.load(source)
host, = report["hosts"]
assertion = sys.argv[2]
disk = host.get("disks") or {}
activations = {item["entry_key"]: item for item in disk.get("activations", [])}
args = sys.argv[3:]
if assertion in ("idle", "installed-idle"):
    assert all(item["change"] == "unchanged" for item in host["changes"]), host
    assert host.get("actions", []) == [] and activations == {}, host
    if assertion == "installed-idle":
        assert host["status"] == "complete" and isinstance(host.get("disks"), dict), host
        assert disk["withdrawing"] is False, host
        fstab, = (item for item in host["changes"] if item["path"] == "/etc/fstab")
        assert fstab["change"] == "unchanged", host
elif assertion == "preview":
    mount, swap, unit = args
    assert host["status"] == "complete", host
    assert {mount, swap} <= activations.keys(), activations
    assert activations[mount]["unit"] == unit, activations
    assert any(item["path"] == "/etc/fstab" and item["diff"]
               for item in host["changes"]), host
elif assertion == "retry":
    mount, unit = args
    assert host["status"] == "complete" and activations[mount]["unit"] == unit, host
    assert all(item["change"] == "unchanged" for item in host["changes"]), host
elif assertion == "remount":
    assert any("remount" in str(notice) for notice in disk["notices"]), host
    assert not activations, host
elif assertion == "withdrawal":
    assert disk["withdrawing"], disk
    assert not any(item["path"] == "/etc/fstab"
                   for item in host["delete_candidates"]), host
    rendered = json.dumps(disk, ensure_ascii=False)
    for path in args:
        assert path in rendered, disk
elif assertion == "incomplete":
    assert host["status"] == "incomplete" and host["incomplete_reasons"], host
else:
    raise AssertionError(assertion)
PY
}

verify_installed() {
    local bundle=$1 bundle_sha bundle_bytes
    [[ -r $bundle && ! -e /run/archiso && -d /sys/firmware/efi ]]
    [[ $(stat -c '%u:%g %a' "$binding") == '0:0 600' ]]
    [[ $(stat -c '%u:%g %a' /var/lib/dotm) == '0:0 755' ]]
    [[ $(stat -c '%u:%G %a' /var/lib/dotm/state) == '0:dotm 2775' ]]
    python - "$binding" > "$evidence/binding-validation.out" <<'PY'
import json
import subprocess
import sys

with open(sys.argv[1]) as source:
    binding = json.load(source)
assert binding["schema"] == 1 and binding["host"], binding
keys = set()
for entry in binding["partitions"]:
    key = (entry["disk"], entry["partition"])
    assert key not in keys, key
    keys.add(key)
    field = "UUID" if entry.get("uuid") else "PARTUUID"
    device, = subprocess.check_output(
        ["blkid", "-c", "/dev/null", "-t", f"{field}={entry[field.lower()]}",
         "-o", "device"], text=True).splitlines()
    observed = dict(line.split("=", 1) for line in subprocess.check_output(
        ["blkid", "-c", "/dev/null", "-o", "export", device], text=True).splitlines())
    assert observed["TYPE"] == entry["fs"] and observed["UUID"], (entry, observed)
    for identity in ("uuid", "partuuid"):
        if entry.get(identity):
            assert observed[identity.upper()].lower() == entry[identity].lower(), (entry, observed)
    print(f"{'/'.join(key)} {field} {device} {observed['TYPE']}")
assert keys, binding
PY
    record installed-fstab 0 findmnt --verify --tab-file "$fstab"
    cp -- "$fstab" "$evidence/installed.fstab"
    read -r bundle_sha _ < <(sha256sum -- "$bundle")
    bundle_bytes=$(stat -c %s -- "$bundle")
    {
        printf '{"frame_version":1,"bundle_size":%s,"expect_sha256":"%s","delete_decisions":[]}\n' "$bundle_bytes" "$bundle_sha"
        cat -- "$bundle"
    } | record installed-plan 0 dotm __target --mode plan --json
    check_json installed-plan installed-idle
    cmp -- "$fstab" "$evidence/installed.fstab"
    echo 'First boot disk binding and ordinary plan verified'
}

daily() {
    local disk part_data part_swap part_other data_uuid data_partuuid swap_uuid unit dropin root_uuid root_partuuid root_dev fs_root root_subvol bound_host
    local host=diskfstab label=DOTMFSTABDATA swap_label=DOTMFSTABSWAP other_label=DOTMFSTABOTHER
    local data_mount='/mnt/dotm fstab data' escaped_mount='/mnt/dotm\040fstab\040data'
    local begin='# BEGIN dotm managed disks' end='# END dotm managed disks'
    local disk_file=hosts/diskfstab/disks.rb host_file=hosts/diskfstab.rb

    disk=$(readlink -e -- "$1")
    [[ $(< /proc/sys/kernel/hostname) == dotm-control && $disk =~ ^/dev/vd[a-z]+$ && -b $disk ]]
    [[ $(lsblk -dn -o SERIAL -- "$disk") == DOTM-FSTAB-TEST ]]
    [[ $(lsblk -b -dn -o SIZE -- "$disk") == 1073741824 ]]
    [[ $(lsblk -nr -o TYPE -- "$disk") == disk && -z $(wipefs -n --noheadings -- "$disk") ]]
    [[ -z $(lsblk -nr -o MOUNTPOINTS -- "$disk") && -z $(ls -A -- "/sys/class/block/${disk##*/}/holders") ]]
    [[ ! -e $binding && ! -e $fstab.bak && ! -e $data_mount && ! -L $data_mount ]]
    bound_host=$(sqlite3 -readonly "$database" 'select host from host_binding')
    [[ ! $bound_host || $bound_host == "$host" ]]
    [[ $(sqlite3 -readonly "$database" 'select count(*) from managed_resources') == 0 ]]
    ruby --disable-gems -rerb -e 'abort "Ruby 3.4.x required" unless RUBY_VERSION.start_with?("3.4."); puts RUBY_VERSION'

    mkdir -m 0755 -- "$evidence/workspace"
    chmod 0711 "$evidence"
    cd -- "$evidence/workspace"
    mkdir -m 0755 -- hosts "hosts/$host"
    touch -- "$host_file"
    chmod 0644 "$host_file"
    dotm config set host "$host"
    record initial-workspace 0 dotm apply --json
    cp -- "$fstab" "$evidence/original.fstab"

    sfdisk --lock=yes -- "$disk" > "$evidence/sfdisk.out" <<'PARTITIONS'
label: gpt
size=256MiB, type=linux, name="DOTM-PART-DATA"
size=128MiB, type=swap, name="DOTM-PART-SWAP"
size=256MiB, type=linux, name="DOTM-PART-OTHER"
PARTITIONS
    udevadm settle
    part_data=${disk}1
    part_swap=${disk}2
    part_other=${disk}3
    for part in "$part_data" "$part_swap" "$part_other"; do
        [[ $(lsblk -dn -o PKNAME -- "$part") == "${disk##*/}" ]]
    done
    mkfs.ext4 -q -L "$label" -- "$part_data"
    mkswap -L "$swap_label" -- "$part_swap"
    mkfs.ext4 -q -L "$other_label" -- "$part_other"
    udevadm settle
    lsblk -o NAME,SIZE,TYPE,FSTYPE,UUID,PARTLABEL,LABEL,SERIAL > "$evidence/devices.out"
    data_uuid=$(blkid -c /dev/null -s UUID -o value "$part_data")
    swap_uuid=$(blkid -c /dev/null -s UUID -o value "$part_swap")
    unit=$(systemd-escape --path --suffix=mount "$data_mount")

    write_data() {
        local filesystem_options=${1:-}
        cat <<RUBY
disk :data, device: :runtime do
  gpt do
    partition :storage, size: "256MiB" do
      filesystem :ext4, mountpoint: "$data_mount"$filesystem_options
    end
    partition :swap, size: "128MiB", label: "DOTM-PART-SWAP" do
      swap label: "$swap_label"
    end
  end
end
RUBY
    }

    write_data > "$disk_file"
    chmod 0644 "$disk_file"
    record missing-label fail dotm plan --json
    grep -Fi 'label' "$evidence/missing-label."{out,err}
    cmp -- "$fstab" "$evidence/original.fstab"

    # Storage matches by filesystem label; swap declares both independent labels.
    write_data ", label: \"$label\"" > "$disk_file"
    cp -- "$disk_file" "$evidence/data.rb"
    e2label "$part_other" "$label"
    record duplicate-label fail dotm plan --json
    grep -F "$label" "$evidence/duplicate-label."{out,err}
    cmp -- "$fstab" "$evidence/original.fstab"
    e2label "$part_other" "$other_label"

    mkdir -- "$data_mount"
    printf 'Keep this file\n' > "$data_mount/keep"
    record nonempty-plan fail dotm plan --json
    record nonempty-apply fail dotm apply --json
    grep -F "$data_mount" "$evidence/nonempty-plan."{out,err}
    grep -F "$data_mount" "$evidence/nonempty-apply."{out,err}
    [[ $(< "$data_mount/keep") == 'Keep this file' ]]
    cmp -- "$fstab" "$evidence/original.fstab"
    rm -- "$data_mount/keep"
    rmdir -- "$data_mount"

    mkdir -- "$evidence/link-target"
    ln -s -- "$evidence/link-target" "$data_mount"
    record symlink-plan fail dotm plan --json
    grep -F "$data_mount" "$evidence/symlink-plan."{out,err}
    [[ -L $data_mount && -z $(ls -A -- "$evidence/link-target") ]]
    rm -- "$data_mount"

    mkdir -- "$data_mount"
    mount -t tmpfs tmpfs "$data_mount"
    record occupied-mount fail dotm plan --json
    grep -F "$data_mount" "$evidence/occupied-mount."{out,err}
    [[ $(findmnt -n -M "$data_mount" -o FSTYPE) == tmpfs ]]
    umount -- "$data_mount"
    rmdir -- "$data_mount"

    cat > "$evidence/child.rb" <<RUBY
disk :nested, device: :runtime do
  gpt do
    partition :child, size: "256MiB" do
      filesystem :ext4, label: "$other_label", mountpoint: "$data_mount/child"
    end
  end
end
RUBY
    cat "$evidence/data.rb" "$evidence/child.rb" > "$disk_file"
    record nested-plan fail dotm plan --json
    record nested-apply fail dotm apply --json
    grep -Fq "$data_mount/child" "$evidence/nested-plan."{out,err}
    [[ ! -e $data_mount ]]
    cmp -- "$fstab" "$evidence/original.fstab"

    cp -- "$evidence/child.rb" "$disk_file"
    printf 'tmpfs %s tmpfs noauto 0 0\n' "$escaped_mount" >> "$fstab"
    cp -- "$fstab" "$evidence/nested-external.fstab"
    record nested-external-plan fail dotm plan --json
    record nested-external-apply fail dotm apply --json
    grep -Fq "$data_mount/child" "$evidence/nested-external-plan."{out,err}
    [[ ! -e $data_mount ]]
    cmp -- "$fstab" "$evidence/nested-external.fstab"
    cp -- "$evidence/original.fstab" "$fstab"

    local native_unit=/etc/systemd/system/$unit
    [[ ! -e $native_unit && ! -L $native_unit ]]
    printf '[Mount]\nWhat=tmpfs\nWhere=%s\nType=tmpfs\n' "$data_mount" > "$native_unit"
    systemctl daemon-reload
    [[ $(systemctl show --property=FragmentPath --value "$unit") == "$native_unit" ]]
    [[ $(systemctl show --property=ActiveState --value "$unit") == inactive ]]
    record nested-native-plan fail dotm plan --json
    record nested-native-apply fail dotm apply --json
    grep -Fq "$data_mount/child" "$evidence/nested-native-plan."{out,err}
    [[ $(systemctl show --property=ActiveState --value "$unit") == inactive && ! -e $data_mount ]]
    cmp -- "$fstab" "$evidence/original.fstab"
    rm -- "$native_unit"
    systemctl daemon-reload
    cp -- "$evidence/data.rb" "$disk_file"
    chmod 0644 "$disk_file"

    mkdir -- /run/dotm-fstab-manual
    cat >> "$fstab" <<'FSTAB'

# manual entry — keep spacing and comment
tmpfs  /run/dotm-fstab-manual  tmpfs  noauto,mode=0755  0  0  # fixture
FSTAB
    cp -- "$fstab" "$evidence/manual.fstab"

    printf 'file "/etc/fstab", content: "conflict"\n' > "$host_file"
    record file-conflict fail dotm plan --json
    grep -F '/etc/fstab' "$evidence/file-conflict."{out,err}
    cat > "$host_file" <<RUBY
systemd.mount "$data_mount" do
  what "$part_data"
  type "ext4"
end
RUBY
    record unit-conflict fail dotm plan --json
    grep -F "$data_mount" "$evidence/unit-conflict."{out,err}
    cat > "$host_file" <<RUBY
systemd.automount "$data_mount" do
  timeout_idle_sec "10s"
end
RUBY
    record automount-conflict fail dotm plan --json
    grep -F "$data_mount" "$evidence/automount-conflict."{out,err}
    : > "$host_file"
    cmp -- "$fstab" "$evidence/manual.fstab"

    printf 'UUID=%s %s ext4 ro 0 2\n' "$data_uuid" "$escaped_mount" >> "$fstab"
    cp -- "$fstab" "$evidence/conflict.fstab"
    record external-conflict fail dotm plan --json
    grep -F "$data_mount" "$evidence/external-conflict."{out,err}
    cmp -- "$fstab" "$evidence/conflict.fstab"
    cp -- "$evidence/manual.fstab" "$fstab"
    data_partuuid=$(blkid -c /dev/null -s PARTUUID -o value "$part_data")
    printf 'PARTUUID=%s %s ext4 rw 0 2\n' "$data_partuuid" "$escaped_mount" >> "$fstab"
    cp -- "$fstab" "$evidence/adoption.fstab"

    record unprivileged-plan 3 setpriv --reuid runner --regid runner --clear-groups \
        env HOME=/home/runner dotm plan --json
    check_json unprivileged-plan incomplete
    record privileged-preview 0 runuser -u runner -- dotm plan --json
    check_json privileged-preview preview "$data_mount" "swap:$swap_uuid" "$unit"
    record preview 0 dotm plan --color never
    grep -F '/etc/fstab' "$evidence/preview.out"
    grep -F "$data_mount" "$evidence/preview.out"
    [[ ! -e $data_mount ]]
    cmp -- "$fstab" "$evidence/adoption.fstab"

    mkdir -- /mnt/dotm-fstab-unrelated
    printf 'UUID=00000000-0000-0000-0000-000000000001 /mnt/dotm-fstab-unrelated ext4 defaults 0 2\n' >> "$fstab"
    cp -- "$fstab" "$evidence/invalid-external.fstab"
    record invalid-staged-fstab fail dotm apply --json
    grep -F "findmnt" "$evidence/invalid-staged-fstab."{out,err}
    cmp -- "$fstab" "$evidence/invalid-external.fstab"
    [[ ! -e $fstab.bak ]]
    cp -- "$evidence/adoption.fstab" "$fstab"

    dropin=/etc/systemd/system/$unit.d
    mkdir -- "$dropin"
    printf '[Unit]\nConditionPathExists=/run/dotm-fstab-enable-fixture\n' > "$dropin/50-fixture.conf"
    record failed-start fail dotm apply --json
    grep -F 'started without activating the expected filesystem' "$evidence/failed-start."{out,err}
    record unmounted-after-failed-start 1 findmnt -n -M "$data_mount" -o UUID
    grep -Fx "$begin" "$fstab"
    cp -- "$fstab" "$evidence/pending.fstab"
    rm -- "$dropin/50-fixture.conf"
    rmdir -- "$dropin"
    systemctl daemon-reload
    record retry-preview 0 dotm plan --json
    check_json retry-preview retry "$data_mount" "$unit"
    record apply 0 dotm apply --json
    cmp -- "$fstab" "$evidence/pending.fstab"
    [[ $(systemctl show --property=FragmentPath --value "$unit") == /run/systemd/generator*/"$unit" ]]
    [[ $(stat -c '%u:%g %a' "$fstab") == '0:0 644' ]]
    [[ $(findmnt -n -M "$data_mount" -o UUID,FSTYPE) == "$data_uuid ext4" ]]
    swapon --show=NAME --noheadings --raw | grep -Fx -- "$part_swap"
    findmnt -n -M "$data_mount" -o ID > "$evidence/mount-id"
    cmp -- "$fstab.bak" "$evidence/adoption.fstab"
    record fstab-verify 0 findmnt --verify --tab-file "$fstab"
    awk -v begin="$begin" -v end="$end" '
        $0 == begin {inside=1; next}
        $0 == end {inside=0; next}
        !inside {print}
    ' "$fstab" > "$evidence/fstab-external"
    cmp -- "$evidence/fstab-external" "$evidence/manual.fstab"
    cp -- "$fstab" "$evidence/active.fstab"
    record repeated 0 dotm apply --json
    cmp -- "$fstab" "$evidence/active.fstab"
    check_json repeated idle
    [[ $(findmnt -n -M "$data_mount" -o ID) == "$(< "$evidence/mount-id")" ]]

    write_data ", label: \"$label\", mount_options: [\"nodev\"]" > "$disk_file"
    record options-plan 0 dotm plan --json
    check_json options-plan remount
    record options-apply 0 dotm apply --json
    target="$escaped_mount" awk '
        $2 == ENVIRON["target"] && $4 == "nodev" {found=1}
        END {exit !found}
    ' "$fstab"
    [[ ,$(findmnt -n -M "$data_mount" -o OPTIONS), != *,nodev,* ]]
    [[ $(findmnt -n -M "$data_mount" -o ID) == "$(< "$evidence/mount-id")" ]]

    cp -- "$disk_file" "$evidence/data-options.rb"
    rm -- "$disk_file"
    record data-only-withdrawal 0 dotm apply --json
    cmp -- "$fstab" "$evidence/manual.fstab"
    [[ $(findmnt -n -M "$data_mount" -o ID) == "$(< "$evidence/mount-id")" ]]
    swapon --show=NAME --noheadings --raw | grep -Fx -- "$part_swap"

    root_dev=$(findmnt --nofsroot -n -M / -o SOURCE)
    root_uuid=$(findmnt -n -M / -o UUID)
    root_partuuid=$(blkid -c /dev/null -s PARTUUID -o value "$root_dev")
    fs_root=$(findmnt -n -M / -o FSROOT)
    [[ $(findmnt -n -M / -o FSTYPE) == btrfs && $fs_root =~ ^/@[a-zA-Z0-9_-]+$ ]]
    root_subvol=${fs_root#/}
    python - "$binding" "$host" "$root_uuid" "$root_partuuid" <<'PY'
import json
import sys

filename, host, uuid, partuuid = sys.argv[1:]
with open(filename, "x") as output:
    json.dump(dict(schema=1, host=host, partitions=[
        dict(disk="system", partition="root", fs="btrfs", uuid=uuid, partuuid=partuuid),
    ]), output)
PY
    chmod 0600 "$binding"
    cat > "$evidence/system.rb" <<RUBY
disk :system, device: :runtime do
  gpt do
    partition :root, size: :remaining do
      filesystem :btrfs do
        subvolume "$root_subvol", mountpoint: "/"
      end
    end
  end
end
RUBY
    cat "$evidence/system.rb" "$evidence/data-options.rb" > "$disk_file"
    record root-and-data 0 dotm apply --json
    awk -v source="UUID=$root_uuid" '$1 == source && $2 == "/" && $3 == "btrfs"' \
        "$fstab" > "$evidence/root.fstab"
    [[ -s $evidence/root.fstab ]]
    [[ $(sqlite3 -readonly "$database" 'select count(*) from managed_disks_fstab where is_system_disk=1') == 1 ]]
    cp -- "$fstab" "$evidence/root-and-data.fstab"

    cp -- "$evidence/data-options.rb" "$disk_file"
    record root-removal fail dotm apply --json
    cmp -- "$fstab" "$evidence/root-and-data.fstab"
    cp -- "$evidence/system.rb" "$disk_file"
    record single-disk-removal 0 dotm apply --json
    reject_match -F "UUID=$data_uuid" "$fstab"
    grep -Fxf "$evidence/root.fstab" "$fstab"
    [[ $(findmnt -n -M "$data_mount" -o ID) == "$(< "$evidence/mount-id")" ]]
    swapon --show=NAME --noheadings --raw | grep -Fx -- "$part_swap"

    cat "$evidence/system.rb" "$evidence/data-options.rb" > "$disk_file"
    record reattach 0 dotm apply --json
    rm -- "$disk_file"
    record withdrawal-plan 0 dotm plan --json
    check_json withdrawal-plan withdrawal "$data_mount" "$swap_uuid"
    record withdrawal-apply 0 dotm apply --json
    [[ -f $fstab ]]
    reject_match -Fx -e "$begin" -e "$end" "$fstab"
    reject_match -F -e "UUID=$data_uuid" -e "UUID=$swap_uuid" "$fstab"
    grep -Fxf "$evidence/root.fstab" "$fstab"
    grep -Fx '# manual entry — keep spacing and comment' "$fstab"
    grep -Fx 'tmpfs  /run/dotm-fstab-manual  tmpfs  noauto,mode=0755  0  0  # fixture' "$fstab"
    [[ $(findmnt -n -M "$data_mount" -o ID) == "$(< "$evidence/mount-id")" ]]
    swapon --show=NAME --noheadings --raw | grep -Fx -- "$part_swap"
    [[ $(sqlite3 -readonly "$database" 'select count(*) from managed_disks_fstab') == 0 ]]
    record withdrawn-fstab-verify 0 findmnt --verify --tab-file "$fstab"
    record withdrawn-repeat 0 dotm plan --json
    check_json withdrawn-repeat idle
    echo 'Daily fstab apply, real mounts and swap, and withdrawal verified'
}

case "$1" in
    daily) daily "$2" ;;
    installed) verify_installed "$2" ;;
esac
