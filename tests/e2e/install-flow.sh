#!/usr/bin/env bash
set -euo pipefail
umask 077
export LC_ALL=C

# prepare DOTM OUTPUT_DIR on native Arch VM-A, using a disposable test password from stdin.
# exercise INPUT_MOUNT from the offline UEFI install-lab ISO with DOTM-SYSTEM/DATA disks.
# verify after booting only the two installed disks and logging in at the serial getty.

require_arch_builder() {
    [[ $EUID != 0 && -e /etc/arch-release && $(uname -m) == x86_64 ]]
    ruby --disable-gems -rerb -e 'abort "Ruby 3.4.x required" unless RUBY_VERSION.start_with?("3.4."); puts RUBY_VERSION'
}

prepare() (
    local dotm output password workspace path
    dotm=$(realpath -e -- "$1")
    output=$(realpath -m -- "$2")
    require_arch_builder
    read -r password
    [[ -n $password ]]
    mkdir -- "$output"
    workspace=$(mktemp -d /var/tmp/dotm-i1-workspace.XXXXXXXX)
    trap 'rm -rf -- "$workspace"' EXIT
    export XDG_CONFIG_HOME="$workspace/config" XDG_CACHE_HOME="$workspace/cache"
    export XDG_DATA_HOME="$workspace/data" XDG_STATE_HOME="$workspace/state"
    mkdir -p -- "$workspace/main/hosts" "$workspace/wrong/hosts" "$workspace/main/keys"
    age-keygen -o "$output/identity.txt" 2>/dev/null
    age-keygen -o "$output/wrong-identity.txt" 2>/dev/null
    age-keygen -y "$output/identity.txt" > "$workspace/main/keys/dotm.pub"
    cat > "$workspace/main/hosts/lab.rb" <<'RUBY'
install do
  bootloader :auto
  kernel :linux
  dotm_channel :latest
end
disks do
  disk :system, device: :runtime, preset: :gpt_btrfs, home: true,
       esp: { size: '1GiB', mountpoint: '/efi' },
       snapper: { root: { timeline: false }, home: { timeline: false } }
end
account 'root', password_hash: secret('@/secrets/i1-root-password.age')
account 'autorecover', create_home: true
packages 'jq'
file '/etc/hostname', content: "lab\n"
file '/etc/dotm-i1.conf', content: "offline install fixture\n", mode: 0o644
systemd.enable 'serial-getty@ttyS0.service'
systemd.service 'dotm-i1-check.service', enabled: true do
  type 'oneshot'
  exec_start ['/usr/bin/touch', '/run/dotm-i1-service']
  wanted_by 'multi-user.target'
end
action 'a-initialize', watch: '/etc/dotm-i1.conf', on_install: :run,
  command: ['/usr/bin/bash', '-ec', 'test "$DOTM_INSTALL_MODE" = 1; test ! -S /run/systemd/private; test ! -e /sys/class/net; echo init >> /var/tmp/dotm-i1-initialized']
action 'z-retry', watch: '/etc/dotm-i1.conf', on_install: :run,
  command: ['/usr/bin/bash', '-ec', 'if ! test -f /home/i1-retained; then echo retained-from-first-attempt > /home/i1-retained; exit 43; fi; echo retry >> /var/tmp/dotm-i1-retries']
action 'skipped', watch: '/etc/dotm-i1.conf', on_install: :skip,
  command: ['/usr/bin/touch', '/var/tmp/dotm-i1-skipped']
RUBY
    (
        cd -- "$workspace/main"
        printf '%s\n' "$password" | openssl passwd -6 -stdin | "$dotm" secret set secrets/i1-root-password.age
        unset password
        printf 'previous installer\n' > "$output/install-lab.sh"
        printf 'previous resource archive\n' > "$output/install-lab.tar.zst"
        "$dotm" installer build --host lab --offline --no-identities --output "$output/install-lab.sh"
        [[ $(stat -c %a -- "$output/install-lab.sh") == 700 ]]
        [[ $(stat -c %a -- "$output/install-lab.tar.zst") == 600 ]]
        bash -n -- "$output/install-lab.sh"
        bash "$output/install-lab.sh" plan --offline > "$workspace/offline-plan.log"
        grep -q 'Mode: offline' "$workspace/offline-plan.log"
        "$dotm" build --host lab > "$workspace/build.json"
        path=$(jq -er .path "$workspace/build.json")
        cp -- "$path" "$output/ordinary-bundle.tar.zst"
        printf '\nfile "/etc/fstab", content: "conflicting fixture"\n' >> hosts/lab.rb
        if "$dotm" installer build --host lab --no-identities --output "$output/conflict.sh" >"$workspace/conflict.log" 2>&1; then
            echo 'Installer generation accepted a conflicting fstab declaration' >&2
            return 1
        fi
        grep -Eq 'installation path conflict.*fstab' "$workspace/conflict.log"
        [[ ! -e $output/conflict.sh ]]
    )
    cat > "$workspace/wrong/hosts/firmware.rb" <<'RUBY'
disks do
  disk :system, device: :runtime, preset: :mbr_xfs
end
RUBY
    (
        cd -- "$workspace/wrong"
        "$dotm" installer build --host firmware --offline --no-identities --output "$output/firmware.sh"
    )
    cp -- "${BASH_SOURCE[0]}" "$output/install-flow.sh"
    (cd -- "$output" && sha256sum install-lab.{sh,tar.zst} firmware.{sh,tar.zst} ordinary-bundle.tar.zst)
)

prepare_capacity() (
    local dotm output workspace mount=$3
    dotm=$(realpath -e -- "$1")
    output=$(realpath -m -- "$2")
    [[ $mount == /usr || $mount == /var ]]
    require_arch_builder
    mkdir -- "$output"
    workspace=$(mktemp -d /var/tmp/dotm-i1-capacity.XXXXXXXX)
    trap 'rm -rf -- "$workspace"' EXIT
    export XDG_CONFIG_HOME="$workspace/config" XDG_CACHE_HOME="$workspace/cache"
    export XDG_DATA_HOME="$workspace/data" XDG_STATE_HOME="$workspace/state"
    mkdir -- "$workspace/hosts"
    cat > "$workspace/hosts/capacity.rb" <<RUBY
disks do
  disk :system, device: :runtime do
    gpt do
      partition :esp, type: :esp, size: '1GiB', label: 'ESP' do
        filesystem :vfat, mountpoint: '/efi'
      end
      partition :small, size: '64MiB' do
        filesystem :ext4, mountpoint: '$mount'
      end
      partition :root, size: :remaining do
        filesystem :ext4, mountpoint: '/'
      end
    end
  end
end
RUBY
    cd -- "$workspace"
    "$dotm" installer build --host capacity --offline --no-identities --output "$output/installer.sh"
)

launch() {
    local log=$1
    shift
    python3 - "$log" "$@" <<'PY'
import errno
import os
import pty
import select
import signal
import sys
import time

log, *words = sys.argv[1:]
separator = words.index("--")
answers = iter(tuple(word.split("|", 1)) for word in words[:separator])
command = words[separator + 1:]
expected = next(answers, None)
pid, terminal = pty.fork()
if pid == 0:
    os.execvp(command[0], command)

deadline = time.monotonic() + 1200
pending = b""
with open(log, "wb") as transcript:
    while time.monotonic() < deadline:
        if not select.select([terminal], [], [], 1)[0]:
            continue
        try:
            data = os.read(terminal, 32768)
        except OSError as error:
            if error.errno != errno.EIO:
                raise
            break
        if not data:
            break
        transcript.write(data)
        sys.stdout.buffer.write(data)
        sys.stdout.buffer.flush()
        pending = (pending + data)[-4096:]
        if expected and f"Type exactly: {expected[0]}\r\n> ".encode() in pending:
            os.write(terminal, (expected[1] + "\n").encode())
            expected = next(answers, None)
            pending = b""
        elif expected is None and b"Type exactly:" in pending and pending.endswith(b"\r\n> "):
            os.write(terminal, b"cancel\n")
            pending = b""
    else:
        os.killpg(pid, signal.SIGTERM)
        raise SystemExit(124)

code = os.waitstatus_to_exitcode(os.waitpid(pid, 0)[1])
if expected:
    print(f"Missing prompt: {expected[0]}", file=sys.stderr)
    raise SystemExit(125)
raise SystemExit(code if code >= 0 else 128 - code)
PY
}

disk_evidence() {
    local disk sectors
    for disk in "$@"; do
        # Whole-device writes, sectors, discards and flushes, excluding reads.
        awk -v disk="$disk" '{print disk, $5, $6, $7, $8, $12, $13, $14, $15, $16, $17}' "/sys/block/$disk/stat"
        sectors=$(blockdev --getsz "/dev/$disk")
        { dd if="/dev/$disk" bs=512 count=8192 status=none
          dd if="/dev/$disk" bs=512 skip="$((sectors - 8192))" count=8192 status=none; } | sha256sum
    done
}

assert_disk_unchanged() {
    local before=$1 after=$2 writes='NF == 11 {print $1, $3, $4, $6, $7, $8; next} {print}'
    diff -u <(awk "$writes" "$before") <(awk "$writes" "$after")
    # virtio can account a zero-sector cache flush as a completed write.
    awk 'FNR == NR && NF == 11 {writes[$1] = $2; flushes[$1] = $10; next}
        NF == 11 && $2 != writes[$1] && $2 - writes[$1] != $10 - flushes[$1] {exit 1}' \
        "$before" "$after"
}

reject_unchanged() {
    local name=$1 diagnostic=$2 status=0
    shift 2
    disk_evidence vda vdb > "$work/$name.before"
    launch "$work/$name.log" "$@" || status=$?
    [[ $status -gt 0 && $status -lt 124 ]]
    grep -Eiq -- "$diagnostic" "$work/$name.log"
    disk_evidence vda vdb > "$work/$name.after"
    assert_disk_unchanged "$work/$name.before" "$work/$name.after"
    printf '%s: rejected (%s), data writes, discards and disk edge digests unchanged\n' "$name" "$status"
    cat -- "$work/$name.after"
}

volume_identity() {
    blkid -s UUID -o value /dev/vda1
    blkid -s UUID -o value /dev/vda2
    local name
    for name in @root @home @root_snapshots @home_snapshots; do
        LC_ALL=C btrfs subvolume show "$1/$name" | awk '$1 == "UUID:" {print $2}'
    done
}

reject_target_database_drift() {
    local root=$1 id=$2 state=$3
    shift 3
    local db="$root/var/lib/dotm/state.db"
    local proof="$state/target-progress.json"
    local successful="install_id = '$id' AND name = 'a-initialize' AND status = 'succeeded'"
    mount -o subvol=@root /dev/vda2 "$root"
    [[ $(sqlite3 -readonly "$db" "SELECT count(*) FROM install_actions WHERE $successful") == 1 ]]
    mv -- "$db" "$db.fixture"
    umount -- "$root"

    reject_unchanged missing-state 'target installation state' -- "$@"
    mv -- "$proof" "$work/target-progress.fixture"
    reject_unchanged missing-state-and-proof 'missing recovery evidence for reported successful actions' -- "$@"
    mv -- "$work/target-progress.fixture" "$proof"
    mount -o subvol=@root /dev/vda2 "$root"
    [[ ! -e $db ]]
    cp --preserve=mode,ownership -- "$db.fixture" "$db"
    [[ $(sqlite3 "$db" "DELETE FROM install_actions WHERE $successful; SELECT changes()") == 1 ]]
    umount -- "$root"

    reject_unchanged rolled-back-state 'target installation state' -- "$@"
    mount -o subvol=@root /dev/vda2 "$root"
    mv -- "$db.fixture" "$db"
    umount -- "$root"
}

check_livecd_fixture() {
    local input=$1
    [[ $EUID == 0 && -e /etc/arch-release && -d /run/archiso && -d /sys/firmware/efi ]]
    [[ $(lsblk -dn -o SERIAL /dev/vda) == DOTM-SYSTEM && $(lsblk -dn -o SERIAL /dev/vdb) == DOTM-DATA ]]
    [[ $(lsblk -nr -o TYPE /dev/vda) == disk && $(lsblk -nr -o TYPE /dev/vdb) == disk ]]
    [[ $(ip -o link show | cut -d: -f2 | xargs) == lo ]]
    findmnt -rn -M "$input" -o OPTIONS | grep -qw ro
    [[ -z $(command -v dotm) && -z $(command -v age) ]]
}

exercise_capacity() {
    local input work mount=$2
    input=$(realpath -e -- "$1")
    [[ $mount == /usr || $mount == /var ]]
    check_livecd_fixture "$input"
    work=$(mktemp -d /run/dotm-i1-capacity.XXXXXXXX)
    reject_unchanged "capacity-${mount#/}" "mount $mount requires.*available space" -- \
        bash "$input/${mount#/}/installer.sh" --offline --device system=/dev/vda \
        --state "$work/state"
    [[ ! -e $work/state ]]
}

exercise() {
    local input work rc id partition_table check root
    input=$(realpath -e -- "$1")
    check_livecd_fixture "$input"

    work=$(mktemp -d /run/dotm-i1-flow.XXXXXXXX)
    printf 'fixture evidence %s\n' "$work"
    local -a install=(bash "$input/install-lab.sh" --offline --identity "$input/identity.txt")
    local -a bind=(--device system=/dev/vda)
    local -a login=('LOGIN root|LOGIN root')
    local -a erase=('ERASE lab/system /dev/vda|ERASE lab/system /dev/vda')
    local state="$work/state"
    disk_evidence vdb > "$work/data.before"
    printf 'damaged offline resource fixture\n' > "$work/damaged.tar.zst"
    reject_unchanged corrupt-resource 'resource.*sha-256 differs' -- "${install[@]}" "${bind[@]}" \
        --resources "$work/damaged.tar.zst" --state "$work/corrupt-state"
    reject_unchanged wrong-key 'private key does not match' -- bash "$input/install-lab.sh" \
        --offline --identity "$input/wrong-identity.txt" "${bind[@]}" --state "$work/key-state"
    reject_unchanged wrong-firmware 'UEFI requires.*GPT' -- bash "$input/firmware.sh" --offline \
        "${bind[@]}" --state "$work/firmware-state"
    reject_unchanged missing-device 'device|binding' -- "${install[@]}" --state "$work/unbound-state"
    reject_unchanged cancelled "cancel|confirm|authoriz" "${login[@]}" \
        'ERASE lab/system /dev/vda|cancel' -- "${install[@]}" "${bind[@]}" --state "$work/cancel-state"

    rc=0
    launch "$work/failed.log" "${login[@]}" "${erase[@]}" -- \
        "${install[@]}" "${bind[@]}" --state "$state" || rc=$?
    [[ $rc -gt 0 && $rc -lt 124 ]]
    jq -e '.schema == 1 and .host == "lab" and .mode == "offline" and .stage == "configure" and
        .status == "failed" and (.actions | any(.name == "z-retry" and .status == "failed"))' "$state/report.json"
    id=$(jq -er '.install_id | select(test("^[0-9a-f]{32}$"))' "$state/report.json")
    cp -- "$state/report.json" "$work/failed-report.json"
    assert_unmounted

    check="$work/check"
    mkdir -- "$check"
    mount -o ro,rescue=nologreplay,subvolid=5 /dev/vda2 "$check"
    volume_identity "$check" > "$work/after-failure.volumes"
    [[ $(wc -l < "$work/after-failure.volumes") == 6 ]]
    [[ $(< "$check/@home/i1-retained") == retained-from-first-attempt ]]
    [[ $(< "$check/@root/var/tmp/dotm-i1-initialized") == init ]]
    stat -c '%u:%g:%i' "$check/@home/autorecover" > "$work/after-failure.home"
    awk -F: '$1 == "autorecover" {print $3 ":" $4}' "$check/@root/etc/passwd" > "$work/allocated-owner"
    cut -d: -f1,2 "$work/after-failure.home" | cmp - "$work/allocated-owner"
    umount -- "$check"

    reject_unchanged changed-binding 'device|binding|changed' -- "${install[@]}" \
        --device system=/dev/vdb --state "$state" --resume
    partition_table=$(sfdisk --disk-id /dev/vda)
    sfdisk --disk-id /dev/vda 8e09c860-6ed1-4ee0-be56-d6c9027db504
    reject_unchanged changed-disk 'device|identity|changed|fingerprint' -- "${install[@]}" \
        "${bind[@]}" --state "$state" --resume
    sfdisk --disk-id /dev/vda "$partition_table"
    cmp -- "$work/failed-report.json" "$state/report.json"

    root="$work/target"
    mkdir -- "$root"
    reject_target_database_drift "$root" "$id" "$state" "${install[@]}" "${bind[@]}" --state "$state" --resume
    cmp -- "$work/failed-report.json" "$state/report.json"

    launch "$work/resumed.log" -- "${install[@]}" "${bind[@]}" --state "$state" --resume
    jq -e --arg id "$id" '.install_id == $id and .stage == "complete" and .status == "succeeded" and
        .boot_strategy == "systemd-boot-uki" and
        (.actions | any(.name == "a-initialize" and .status == "already_succeeded")) and
        (.actions | any(.name == "z-retry" and .status == "succeeded")) and
        (.actions | any(.name == "skipped" and .status == "skipped_install")) and
        (.services | any(.name == "dotm-i1-check.service" and .enabled == true and
            .enablement_status == "on_boot" and .running_status == "skipped_install")) and
        (.network_autoconnect_disabled | length == 0)' "$state/report.json"
    assert_unmounted
    mount -o ro,rescue=nologreplay,subvolid=5 /dev/vda2 "$check"
    volume_identity "$check" > "$work/after-retry.volumes"
    diff -u "$work/after-failure.volumes" "$work/after-retry.volumes"
    [[ $(< "$check/@home/i1-retained") == retained-from-first-attempt ]]
    [[ $(< "$check/@root/var/tmp/dotm-i1-initialized") == init ]]
    [[ $(< "$check/@root/var/tmp/dotm-i1-retries") == retry ]]
    stat -c '%u:%g:%i' "$check/@home/autorecover" | cmp - "$work/after-failure.home"
    [[ ! -e $check/@root/var/tmp/dotm-i1-skipped ]]
    [[ $(stat -c '%a %u:%g' "$check/@root/etc/dotm/age/keys.txt") == '600 0:0' ]]
    [[ ! -e /run/dotm-i1-service ]]
    [[ -z $(grep -l -E 'AGE-SECRET-KEY-|\$6\$[A-Za-z0-9./]+\$' \
        "$work"/*.log "$work/failed-report.json" "$state/report.json") ]]
    umount -- "$check"
    disk_evidence vdb > "$work/data.after"
    assert_disk_unchanged "$work/data.before" "$work/data.after"
    cat -- "$state/report.json"
    printf 'Same install ID and partition/subvolume identities after resume: %s\n' "$id"

    # Supply the ordinary plan input directly to the isolated target for the next boot.
    mount -o subvol=@root /dev/vda2 "$root"
    install -d -m 0700 "$root/root/dotm-i1-fixture"
    install -m 0600 "$input/ordinary-bundle.tar.zst" "$input/install-flow.sh" "$root/root/dotm-i1-fixture/"
    umount -- "$root"
    assert_unmounted
}

assert_unmounted() {
    local device
    for device in /dev/vda /dev/vda1 /dev/vda2 /dev/vdb; do
        if findmnt -rn -S "$device"; then
            printf 'Installer left %s mounted\n' "$device" >&2
            return 1
        fi
    done
}

verify() {
    local bundle=/root/dotm-i1-fixture/ordinary-bundle.tar.zst hash size
    [[ $EUID == 0 && -d /sys/firmware/efi && ! -e /run/archiso ]]
    [[ $(findmnt -n -o FSTYPE /) == btrfs && $(findmnt -n -o FSROOT /) == /@root ]]
    [[ $(findmnt -n -o FSTYPE /efi) == vfat ]]
    [[ $(findmnt -n -o FSROOT /.snapshots) == /@root_snapshots ]]
    [[ $(findmnt -n -o FSROOT /home/.snapshots) == /@home_snapshots ]]
    [[ $(ip -o link show | cut -d: -f2 | xargs) == lo ]]
    [[ $(lsblk -dn -o TYPE | sort -u) == disk ]]
    [[ $(< /proc/sys/kernel/hostname) == lab ]]
    [[ -e /run/dotm-i1-service ]]
    [[ $(< /home/i1-retained) == retained-from-first-attempt ]]
    [[ $(< /var/tmp/dotm-i1-initialized) == init && $(< /var/tmp/dotm-i1-retries) == retry ]]
    [[ ! -e /var/tmp/dotm-i1-skipped ]]
    [[ -z $(command -v ruby) && ! -e /etc/dotm/hosts ]]
    [[ -z $(find /etc/systemd/system /usr/lib/systemd/system -iname '*dotm*install*' -print -quit) ]]
    snapper --no-dbus list-configs | tee /run/dotm-i1-snapper.txt
    grep -Eq '^root[[:space:]|]+/[[:space:]]*$' /run/dotm-i1-snapper.txt
    grep -Eq '^home[[:space:]|]+/home[[:space:]]*$' /run/dotm-i1-snapper.txt
    bootctl status --no-pager
    pacman -Q dotm snapper
    cd /
    hash=$(sha256sum < "$bundle")
    size=$(stat -c %s -- "$bundle")
    { printf '{"frame_version":1,"expect_sha256":"%s","bundle_size":%s,"delete_decisions":[]}\n' \
          "${hash%% *}" "$size"; cat -- "$bundle"; } |
        dotm plan --bundle - --json > /run/dotm-i1-ordinary-plan.json
    jq -e '.command == "plan" and (.hosts | length == 1) and
        (.hosts[0] | .host == "lab" and (.will_bind | not) and
        (.actions | length == 0) and (.changes | all(.change == "unchanged")))' /run/dotm-i1-ordinary-plan.json
    printf '%s\n' 'Serial login, booted Btrfs/UKI, Snapper, enabled service and ordinary plan verified.'
}

case ${1:-} in
    prepare) [[ $# == 3 ]]; prepare "$2" "$3" ;;
    prepare-capacity) [[ $# == 4 ]]; prepare_capacity "$2" "$3" "$4" ;;
    exercise-capacity) [[ $# == 3 ]]; exercise_capacity "$2" "$3" ;;
    exercise) [[ $# == 2 ]]; exercise "$2" ;;
    verify) [[ $# == 1 ]]; verify ;;
    *) printf 'Usage: %s prepare DOTM OUTPUT_DIR | prepare-capacity DOTM OUTPUT_DIR MOUNT | exercise-capacity INPUT_MOUNT MOUNT | exercise INPUT_MOUNT | verify\n' "$0" >&2; exit 2 ;;
esac
