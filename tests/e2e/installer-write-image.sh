#!/usr/bin/env bash
set -euo pipefail

# Run against a private Arch KVM rescue guest with these QEMU disk serials.
if (( $# < 3 || $# > 4 )); then
    printf 'Usage: %s DOTM SSH_CONFIG RUN_DIR [BUILD_IMAGE_RAW]\n' "$0" >&2
    exit 2
fi
dotm=$(realpath -e -- "$1")
ssh_config=$(realpath -e -- "$2")
run=$(realpath -e -- "$3")
boot_image=${4:-}
[[ -x $dotm && -d $run ]]
[[ -z $boot_image || -f $boot_image ]]
real_ssh=$(command -v ssh)
helpers=$(realpath -e -- "$(dirname -- "${BASH_SOURCE[0]}")/installer-write-image")
python3 "$helpers/progress.py" "$helpers/../../../src/install_cli/write_image.py"
work=$(mktemp -d "$run/write-image.XXXXXXXX")
printf 'Test evidence directory %s\n' "$work"

remote() { "$real_ssh" -F "$ssh_config" rescue "$@"; }
remote_root() { "$real_ssh" -F "$ssh_config" rescue-root "$@"; }
rescue_boot_id=$(remote 'test "$(systemd-detect-virt)" = kvm && test "$(id -u)" -ne 0 && sudo -n true &&
    ! command -v dotm && cat /proc/sys/kernel/random/boot_id')
root_boot_id=$(remote_root 'test "$(id -u)" = 0 && cat /proc/sys/kernel/random/boot_id')
[[ $rescue_boot_id =~ ^[a-f0-9-]{36}$ && $root_boot_id == "$rescue_boot_id" ]]

declare -A devices
for entry in DISK:10737418240:512 SMALL:8388608:512 4KN:33554432:4096; do
    IFS=: read -r role bytes sector <<< "$entry"
    alias_path=/dev/disk/by-id/virtio-DOTM-380-$role
    read -r device type serial reported_bytes reported_sector < <(
        remote "lsblk -bdnro PATH,TYPE,SERIAL,SIZE,LOG-SEC -- $alias_path"
    )
    [[ $device =~ ^/dev/vd[a-z]+$ && $type == disk && $serial == "DOTM-380-$role" &&
        $reported_bytes == "$bytes" && $reported_sector == "$sector" ]]
    mountpoints=$(remote "lsblk -nr -o MOUNTPOINTS -- $device")
    if [[ $mountpoints =~ [^[:space:]] ]]; then
        printf 'Mounted device in write-image test fixture %s\n' "$device" >&2
        exit 2
    fi
    devices[$role]=$device
done
disk=${devices[DISK]}
disk_alias=/dev/disk/by-id/virtio-DOTM-380-DISK
root_disk=$(remote_root "lsblk -bdnro PATH,TYPE,SERIAL,SIZE,LOG-SEC -- $disk_alias")
[[ $root_disk == "$disk disk DOTM-380-DISK 10737418240 512" ]]
printf 'Binary and rescue environment\n'
"$dotm" --version
sha256sum -- "$dotm"
remote 'uname -r; ssh -V; zstd --version; lsblk -bno PATH,TYPE,SERIAL,SIZE,LOG-SEC'

mkdir "$work/bin"
cat > "$work/bin/ssh" <<'SH'
#!/usr/bin/env bash
set -euo pipefail
for arg in "$@"; do
    case $arg in
        Compression=yes|Compression=no) printf '%s\n' "$arg" >> "$DOTM_WRITE_TEST_SSH_TRACE" ;;
        --) break ;;
    esac
done
if [[ -n ${DOTM_WRITE_TEST_FAULT:-} ]]; then
    exec python3 "$DOTM_WRITE_TEST_FAULT_PROXY" "$DOTM_WRITE_TEST_FAULT" \
        "$DOTM_WRITE_TEST_REAL_SSH" -F "$DOTM_WRITE_TEST_SSH_CONFIG" "$@"
fi
exec "$DOTM_WRITE_TEST_REAL_SSH" -F "$DOTM_WRITE_TEST_SSH_CONFIG" "$@"
SH
chmod +x "$work/bin/ssh"
export DOTM_WRITE_TEST_REAL_SSH=$real_ssh DOTM_WRITE_TEST_SSH_CONFIG=$ssh_config
export DOTM_WRITE_TEST_FAULT_PROXY=$helpers/ssh-fault.py PATH="$work/bin:$PATH"
export DOTM_WRITE_TEST_SSH_TRACE=$work/ssh.trace

image=$work/image.raw
truncate -s 16MiB "$image"
printf 'label: gpt\nunit: sectors\nstart=2048, size=8192, name="DOTM fixture"\n' |
    sfdisk --wipe always "$image" > "$work/fixture.gpt"
dd if=/dev/urandom of="$image" bs=1M count=3 seek=1 conv=notrunc status=none
image_bytes=$(stat -c '%s' -- "$image")
image_sha=$(sha256sum < "$image")

write_image() {
    local target=$1
    shift
    timeout 120 "$dotm" installer write-image --image "$image" --ssh rescue --device "$target" "$@"
}

expect_failure() {
    local name=$1 diagnostic=$2 status=0
    shift 2
    "$@" > "$work/$name.log" 2>&1 || status=$?
    cat "$work/$name.log"
    printf '%s exit=%s\n' "$name" "$status"
    [[ $status != 0 && $status -lt 124 ]]
    grep -Eiq -- "$diagnostic" "$work/$name.log"
}

read_prefix() {
    remote "sudo -n dd if=$1 bs=1M count=$2 iflag=count_bytes status=none"
}

check_image() {
    local expected=$1 target=${2:-$disk}
    local bytes
    bytes=$(stat -c '%s' -- "$expected")
    read_prefix "$target" "$bytes" | cmp -- "$expected" -
    printf 'Device %s matches %s (%s bytes)\n' "$target" "${expected##*/}" "$bytes"
}

check_progress() {
    local log=$1 bytes=$2
    cat "$log"
    grep -Eq "^镜像接收完成: 已写入 $bytes/$bytes 字节（未压缩），100%，平均写入速度 [0-9]+\.[0-9]{2} MiB/s，正在同步落盘$" "$log"
}

set_marker() {
    remote "printf 'dotm write-image marker' | sudo -n dd of=$disk bs=512 conv=notrunc,fsync status=none
            printf 'dotm write-image marker' | sudo -n dd of=$disk bs=1M seek=8 conv=notrunc,fsync status=none"
}

expect_failure image_directory '普通文件|regular file' timeout 20 "$dotm" installer write-image --image "$work" \
    --ssh rescue --device "$disk" --yes
cp --reflink=auto -- "$image" "$work/truncated.raw"
truncate -s 15MiB "$work/truncated.raw"
expect_failure invalid_gpt 'GPT' timeout 20 "$dotm" installer write-image --image "$work/truncated.raw" \
    --ssh rescue --device "$disk" --yes
[[ ! -e $DOTM_WRITE_TEST_SSH_TRACE ]]

# Seed a real GPT partition to exercise partition and mounted-device checks.
remote "sudo -n sfdisk --wipe always $disk >/dev/null && sudo -n partx -u $disk" <<'SFDISK'
label: gpt
unit: sectors
start=2048, size=32768, name="disposable"
SFDISK
partition=${disk}1
remote "test -b $partition && test \"\$(lsblk -nro PKNAME -- $partition)\" = ${disk##*/}"
unchanged() { [[ $(read_prefix "$disk" "$image_bytes" | sha256sum) == "$before" ]]; }
before=$(read_prefix "$disk" "$image_bytes" | sha256sum)

write_image "$disk_alias" --plan | tee "$work/plan.log"
grep -Fq -- "$disk" "$work/plan.log"
grep -Fq 'DOTM-380-DISK' "$work/plan.log"
grep -Eiq '10737418240|10([.][0-9]+)?[[:space:]]*Gi?B' "$work/plan.log"
grep -Fq 'zstd' "$work/plan.log"
unchanged

expect_failure cancel '已取消镜像写入' python3 "$helpers/confirm.py" cancel "$image" "$disk" \
    "$dotm" installer write-image --image "$image" --ssh rescue --device "$disk_alias"
unchanged

cp --reflink=auto -- "$image" "$work/change-at-confirmation.raw"
expect_failure changed_before_write '写入授权前发生变化' python3 "$helpers/confirm.py" truncate \
    "$work/change-at-confirmation.raw" "$disk" "$dotm" installer write-image \
    --image "$work/change-at-confirmation.raw" --ssh rescue --device "$disk_alias"
[[ $(stat -c '%s' -- "$work/change-at-confirmation.raw") == 1048576 ]]
if grep -Fq '可能已部分写入' "$work/changed_before_write.log"; then
    printf 'Write started after the local image changed at confirmation\n' >&2
    exit 1
fi
unchanged

small_before=$(read_prefix "${devices[SMALL]}" 8388608 | sha256sum)
sector_before=$(read_prefix "${devices[4KN]}" "$image_bytes" | sha256sum)
expect_failure partition '分区|整盘|partition|whole disk' write_image "$partition" --yes
expect_failure missing '不存在|无法|No such|not found' write_image /dev/dotm-380-missing --yes
expect_failure nonblock '块设备|block device' write_image /dev/null --yes
expect_failure too_small '容量|不足|too small|capacity' write_image "${devices[SMALL]}" --yes
expect_failure logical_sector '扇区|sector' write_image "${devices[4KN]}" --yes
[[ $(read_prefix "${devices[SMALL]}" 8388608 | sha256sum) == "$small_before" ]]
[[ $(read_prefix "${devices[4KN]}" "$image_bytes" | sha256sum) == "$sector_before" ]]
unchanged

readonly=false
mounted=false
zstd_hidden=false
cleanup() {
    if "$readonly"; then remote "sudo -n blockdev --setrw $disk"; fi
    if "$mounted"; then remote 'sudo -n umount /mnt/dotm-380-busy'; fi
    if "$zstd_hidden"; then remote 'sudo -n mv -T /usr/bin/zstd.dotm-380-test /usr/bin/zstd'; fi
}
trap cleanup EXIT
remote "sudo -n blockdev --setro $disk"
readonly=true
expect_failure readonly '只读|read.only' write_image "$disk" --yes
remote "sudo -n blockdev --setrw $disk"
readonly=false
unchanged

remote "sudo -n mkfs.ext4 -q $partition && sudo -n mkdir -p /mnt/dotm-380-busy && sudo -n mount $partition /mnt/dotm-380-busy"
mounted=true
busy_before=$(read_prefix "$disk" "$image_bytes" | sha256sum)
expect_failure busy '占用|繁忙|busy' write_image "$disk" --yes
[[ $(read_prefix "$disk" "$image_bytes" | sha256sum) == "$busy_before" ]]
remote 'sudo -n umount /mnt/dotm-380-busy'
mounted=false

before=$(read_prefix "$disk" "$image_bytes" | sha256sum)
remote 'test -x /usr/bin/zstd && test ! -e /usr/bin/zstd.dotm-380-test && sudo -n mv -T /usr/bin/zstd /usr/bin/zstd.dotm-380-test'
zstd_hidden=true
expect_failure missing_decoder 'zstd' write_image "$disk" --yes
unchanged
# OpenSSH compression needs no zstd executable on the guest.
write_image "$disk" --compression openssh --yes 2> "$work/openssh.progress.log" | tee "$work/openssh.log"
[[ $(tail -n 1 "$DOTM_WRITE_TEST_SSH_TRACE") == Compression=yes ]]
check_progress "$work/openssh.progress.log" "$image_bytes"
check_image "$image"
remote 'sudo -n mv -T /usr/bin/zstd.dotm-380-test /usr/bin/zstd'
zstd_hidden=false

for mode in zstd none; do
    set_marker
    if [[ $mode == zstd ]]; then
        write_image "$disk" --yes 2> "$work/$mode.progress.log" | tee "$work/$mode.log"
    else
        timeout 120 "$dotm" installer write-image --image "$image" --ssh rescue-root \
            --device "$disk_alias" --compression none --yes 2> "$work/$mode.progress.log" | tee "$work/$mode.log"
    fi
    [[ $(tail -n 1 "$DOTM_WRITE_TEST_SSH_TRACE") == Compression=no ]]
    check_progress "$work/$mode.progress.log" "$image_bytes"
    check_image "$image"
done

for fault in short interrupt corrupt; do
    set_marker
    mode=none
    [[ $fault != corrupt ]] || mode=zstd
    DOTM_WRITE_TEST_FAULT=$fault expect_failure "$fault" '部分|不完整|partial|可能已' \
        write_image "$disk" --compression "$mode" --yes
    if [[ $fault == short ]]; then
        [[ $(read_prefix "$disk" "$image_bytes" | sha256sum) != "$image_sha" ]]
        read_prefix "$disk" 2097152 | cmp -n 2097152 -- "$image" -
    fi
    write_image "$disk" --compression none --yes | tee "$work/retry-$fault.log"
    check_image "$image"
done

if [[ -n $boot_image ]]; then
    timeout 420 "$dotm" installer write-image --image "$boot_image" --ssh rescue --device "$disk_alias" --yes \
        2> "$work/boot-image.progress.log" |
        tee "$work/boot-image.log"
    check_progress "$work/boot-image.progress.log" "$(stat -c '%s' -- "$boot_image")"
    check_image "$boot_image"
fi
printf 'write-image SSH scenarios passed\n'
