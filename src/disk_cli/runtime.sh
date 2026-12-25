# shellcheck shell=bash
# The generator supplies HOST and the D_, P_, M_, and S_ arrays.

# EXIT can run after disk_main's local variables have gone out of scope.
declare -ga CLEANUP_MOUNTS=()
CLEANUP_ROOT=''
CLEANUP_TEMP=''
CLEANUP_TEMP_NUMBER=''
CLEANUP_TEMP_FS=btrfs
CLEANUP_TEMP_FSROOT=/
DISK_ERROR_HINT=''
LOCAL_PROVISION_FD=''

usage() {
  printf '%s\n' \
    '用法: bash SCRIPT requirements | list' \
    '      bash SCRIPT plan [DISK] [--device DISK=/绝对路径] ...' \
    '      bash SCRIPT provision DISK [--device DISK=/绝对路径] ...' \
    '      bash SCRIPT reinstall [--plan | --resume] [--state DIR] [--device DISK=PATH] ...' \
    '        [--format-data DISK ... | --preserve-data] [--rebuild OBJECT] ... [--keep OBJECT] ...' \
    '        [--home-owner NAME=UID:GID] ... [--protect PATH] ...' \
    '      bash SCRIPT mount --root DIR [--device DISK=/绝对路径] ...' \
    '      bash SCRIPT fstab [--root DIR] [--device DISK=/绝对路径] ...' \
    '      bash SCRIPT unmount --root DIR [--device DISK=/绝对路径] ...' \
    '      bash SCRIPT setup --root DIR [--plan] [--write-fstab] [--reinstall-state DIR] [--device DISK=/绝对路径] ...' \
    '' 'provision 会在控制终端确认后清空并重建所选整盘。'
}

report_provision_stop() {
  printf '初始化停止于: %s\n' "${PROVISION_STEP:-步骤之间}" >&2
  printf '已完成步骤: %s\n' "${PROVISION_DONE:-无}" >&2
  printf '%s\n' '后续步骤已跳过，请在重试前检查磁盘状态。' >&2
}

_disk_paint() {
  local fd=$1 code=$2 text=$3
  if [[ -t $fd && -z ${NO_COLOR:-} && ${TERM:-} != dumb ]]; then
    printf '\033[%sm%s\033[0m' "$code" "$text"
  else
    printf '%s' "$text"
  fi
}

die() {
  printf '%s\n' "$(_disk_paint 2 '1;31' "dotm 磁盘: $*")" >&2
  if [[ ${DISK_ERROR_HINT:-} ]]; then
    printf '%s\n' "$(_disk_paint 2 '2' "提示: $DISK_ERROR_HINT")" >&2
  fi
  if [[ ${PROVISION_STEP:-} || ${PROVISION_DONE:-} ]]; then
    report_provision_stop
  fi
  exit 1
}

interrupt_disk_command() {
  local status=$1 signal=$2
  printf 'dotm 磁盘: 收到信号 %s，操作已中断\n' "$signal" >&2
  if [[ ${PROVISION_STEP:-} || ${PROVISION_DONE:-} ]]; then
    report_provision_stop
  elif [[ ${MOUNT_STEP:-} ]]; then
    printf '挂载停止于: %s\n' "$MOUNT_STEP" >&2
    printf '已完成挂载: %s\n' "${MOUNT_DONE:-无}" >&2
  fi
  exit "$status"
}

need_tools() {
  local tool
  for tool in "$@"; do
    command -v "$tool" >/dev/null || { printf '缺少工具: %s\n' "$tool" >&2; return 1; }
  done
}

list_devices() {
  local alias path
  LC_ALL=C lsblk -o PATH,TYPE,SIZE,RO,MODEL,SERIAL,WWN,MOUNTPOINTS || die '无法列出块设备'
  for alias in /dev/disk/by-id/* /dev/disk/by-path/*; do
    [[ -L $alias ]] || continue
    path=$(realpath -e -- "$alias") || continue
    [[ -b $path ]] || continue
    printf '  %s -> %s\n' "$alias" "$path"
  done
}

fs_tool() {
  case $1 in
    vfat) printf '%s' mkfs.fat ;;
    xfs) printf '%s' mkfs.xfs ;;
    btrfs) printf '%s' mkfs.btrfs ;;
    ext4) printf '%s' mkfs.ext4 ;;
    swap) printf '%s' mkswap ;;
    *) die "不支持的文件系统: $1" ;;
  esac
}

requirements() {
  local -A reported=()
  printf '%s\n' 'list: lsblk realpath' \
    'plan: lsblk realpath stat blockdev blkid wipefs sfdisk readlink' \
    'provision: plan 所需工具，另需 flock sleep 及对应格式化工具' \
    'reinstall: provision 所需工具，另需 mount umount mkdir rmdir mktemp chmod chown awk sha256sum cat mv rm sync' \
    'fstab: lsblk realpath stat blockdev blkid sfdisk' \
    'mount / unmount: fstab 所需工具，另需 mkdir mount umount' \
    '当前布局所需格式化工具:'
  local fs tool
  for fs in "${P_FS[@]}"; do
    tool=$(fs_tool "$fs")
    [[ ${reported[$tool]:-} ]] && continue
    reported[$tool]=1
    printf '  %s\n' "$tool"
  done
  if [[ ${reported[mkfs.btrfs]:-} ]]; then
    printf '%s\n' 'Btrfs 初始化: btrfs mount umount mktemp rmdir chmod chown 及内核 Btrfs 支持'
  fi
  if ((${#S_NAME[@]})); then
    snapper_requirements
  fi
}

# stat reports a device node's st_rdev in decimal with these format specifiers.
device_number() {
  [[ -b $1 ]] && stat -Lc '%Hr:%Lr' -- "$1"
}

valid_absolute_path() {
  [[ $1 == /* && $1 != / && $1 != */ && $1 != *//* &&
    $1 != */./* && $1 != */../* && $1 != */. && $1 != */.. &&
    $1 != *[[:cntrl:]]* ]]
}

# Use sysfs DEVNAME for the canonical node, even when a fixed path is a separate
# manually-created device node. The sysfs path and numbers are stable until unplug.
resolve_disk() {
  local supplied=$1 mm canonical_mm live_type prop node=
  mm=$(device_number "$supplied") || return 1
  SYS_DISK=$(realpath -e -- "/sys/dev/block/$mm") || return 1
  [[ ! -e $SYS_DISK/partition && -r $SYS_DISK/uevent ]] || return 1
  while IFS= read -r prop; do
    [[ $prop == DEVNAME=* ]] && node="/dev/${prop#DEVNAME=}"
  done < "$SYS_DISK/uevent"
  [[ $node && $node != *[[:space:]]* && -b $node ]] || return 1
  canonical_mm=$(device_number "$node") || return 1
  [[ $canonical_mm == "$mm" ]] || return 1
  live_type=$(lsblk -dn -o TYPE -- "$node") || return 1
  [[ $live_type == disk ]] || return 1
  LIVE_DISK=$node
  LIVE_NUMBER=$mm
}

choose_disks() {
  local chosen=$1 i supplied
  local -A seen_devices=()
  for i in "${!D_NAME[@]}"; do
    supplied=${D_DEVICE[i]}
    if [[ $supplied == runtime ]]; then
      supplied=${DEVICE_BINDING[i]:-}
      if [[ -z $supplied ]]; then
        [[ -n $chosen && $i != "$chosen" ]] && continue
        die "请使用 --device ${D_NAME[i]}=/绝对路径 指定磁盘 ${D_NAME[i]}"
      fi
    fi
    if ! resolve_disk "$supplied"; then
      [[ -n $chosen && $i != "$chosen" && ${D_DEVICE[i]} != runtime && ! -e $supplied ]] && continue
      die "$supplied 不是可用于 ${D_NAME[i]} 的整盘块设备"
    fi
    if [[ ${seen_devices[$LIVE_NUMBER]:-} ]]; then
      die "${D_NAME[i]} 与 ${seen_devices[$LIVE_NUMBER]} 指向同一块磁盘 $LIVE_DISK"
    fi
    seen_devices[$LIVE_NUMBER]=${D_NAME[i]}
    DEVICE_INPUT[i]=$supplied
    DEVICE_PATH[i]=$LIVE_DISK
    DEVICE_NUMBER[i]=$LIVE_NUMBER
    DEVICE_SYS[i]=$SYS_DISK
  done
}

# Inspect partitions from sysfs rather than constructing device names from disk names.
read_partitions() {
  local disk_sys=$1 marker entry prop node number mm canonical_mm start sectors
  PART_PATH=() PART_NUMBER=() PART_START=() PART_SECTORS=()
  for marker in "$disk_sys"/*/partition; do
    [[ -e $marker ]] || continue
    entry=${marker%/*}
    read -r number < "$marker" || return 1
    read -r mm < "$entry/dev" || return 1
    read -r start < "$entry/start" || return 1
    read -r sectors < "$entry/size" || return 1
    [[ $number =~ ^[1-9][0-9]*$ && $mm =~ ^[0-9]+:[0-9]+$ &&
      $start =~ ^[0-9]+$ && $sectors =~ ^[1-9][0-9]*$ ]] || return 1
    [[ ! ${PART_PATH[$number]:-} ]] || return 1
    node=
    while IFS= read -r prop; do
      [[ $prop == DEVNAME=* ]] && node="/dev/${prop#DEVNAME=}"
    done < "$entry/uevent"
    [[ $node && $node != *[[:space:]]* ]] || return 1
    canonical_mm=$(device_number "$node") || return 1
    [[ $canonical_mm == "$mm" ]] || return 1
    PART_PATH[number]=$node
    PART_NUMBER[number]=$mm
    PART_START[number]=$start
    PART_SECTORS[number]=$sectors
  done
}

# The same blueprint is used for preview, writing and later verification. The disk
# uses 1 MiB alignment and the standard GPT table of 128 entries of 128 bytes.
compute_layout() {
  local disk=$1 sector total total_bytes first limit cursor i count=0 size minimum tail
  local fixed=0 remaining='' last=''
  local -a sizes=()
  total_bytes=$(blockdev --getsize64 "${DEVICE_PATH[disk]}") || die '无法读取磁盘容量'
  sector=$(blockdev --getss "${DEVICE_PATH[disk]}") || die '无法读取逻辑扇区大小'
  [[ $total_bytes =~ ^[1-9][0-9]{0,17}$ && $sector =~ ^[1-9][0-9]{0,6}$ ]] || die '不支持的磁盘几何参数'
  ((sector >= 512 && 1048576 % sector == 0 && total_bytes % sector == 0)) || die '不支持的磁盘几何参数'
  total=$((total_bytes / sector))
  first=$((1048576 / sector))
  if [[ ${D_TABLE[disk]} == gpt ]]; then
    tail=$(((16384 + sector - 1) / sector + 1))
    limit=$((total - tail))
    TABLE_LABEL=gpt
  else
    ((total <= 4294967296)) || die "${DEVICE_PATH[disk]} 超出 MBR 寻址上限"
    limit=$total
    TABLE_LABEL=dos
  fi
  ((limit > first)) || die "${DEVICE_PATH[disk]} 容量过小，无法创建 ${D_TABLE[disk]} 分区表"

  # Reserve fixed partitions before sizing ROOT. If a fixed HOME follows ROOT,
  # leave any partial MiB at the end so the HOME start remains aligned.
  for i in "${!P_DISK[@]}"; do
    [[ ${P_DISK[i]} == "$disk" ]] || continue
    last=$i
    size=${P_SIZE[i]}
    if [[ $size == remaining ]]; then
      [[ ! $remaining ]] || die '生成的布局中包含多个占用剩余空间的分区'
      remaining=$i
      continue
    fi
    [[ $size =~ ^[1-9][0-9]{0,11}$ ]] || die "分区 ${P_NAME[i]} 的大小不受支持"
    size=$((size * first))
    ((size <= limit - first - fixed)) || die "分区 ${P_NAME[i]} 超出 ${DEVICE_PATH[disk]} 可用空间"
    sizes[i]=$size
    fixed=$((fixed + size))
  done
  if [[ $remaining ]]; then
    size=$((limit - first - fixed))
    if [[ $remaining != "$last" ]]; then
      size=$((size / first * first))
    fi
    sizes[remaining]=$size
  fi

  printf -v SFDISK_INPUT 'label: %s\nunit: sectors\n' "$TABLE_LABEL"
  if [[ $TABLE_LABEL == gpt ]]; then
    printf -v SFDISK_INPUT '%stable-length: 128\nfirst-lba: %s\nlast-lba: %s\n' "$SFDISK_INPUT" "$first" "$((limit - 1))"
  fi
  cursor=$first
  for i in "${!P_DISK[@]}"; do
    [[ ${P_DISK[i]} == "$disk" ]] || continue
    count=$((count + 1))
    [[ ${P_NUM[i]} == "$count" ]] || die '生成的布局中分区编号序列无效'
    size=${sizes[i]}
    ((size > 0 && size <= limit - cursor)) || die "分区 ${P_NAME[i]} 超出 ${DEVICE_PATH[disk]} 可用空间"
    # Check the minimum filesystem sizes before changing signatures or the table.
    case ${P_FS[i]} in
      vfat) minimum=$((67584 * sector)) ;;
      btrfs) minimum=$((128 * 1048576)) ;;
      xfs) minimum=$((300 * 1048576)) ;;
      ext4|swap) minimum=$((1 * 1048576)) ;;
      *) die "未知文件系统格式 ${P_FS[i]}" ;;
    esac
    ((size * sector >= minimum)) || die "分区 ${P_NAME[i]} 空间过小，无法格式化为 ${P_FS[i]}（至少需要 $minimum 字节）"

    case $TABLE_LABEL:${P_TYPE[i]} in
      gpt:esp) EXPECTED_TYPE[i]=c12a7328-f81f-11d2-ba4b-00a0c93ec93b ;;
      gpt:linux) EXPECTED_TYPE[i]=0fc63daf-8483-4772-8e79-3d69d8477de4 ;;
      gpt:swap) EXPECTED_TYPE[i]=0657fd6d-a4ab-43c4-84e5-0933c84b4f4f ;;
      dos:linux) EXPECTED_TYPE[i]=83 ;;
      dos:swap) EXPECTED_TYPE[i]=82 ;;
      *) die "不支持的分区类型: $TABLE_LABEL:${P_TYPE[i]}" ;;
    esac
    if [[ ${P_LABEL[i]} == *[\"\\]* || ${P_LABEL[i]} == *[[:cntrl:]]* ]]; then
      die "无法为分区 ${P_NAME[i]} 写入分区标签"
    fi
    printf -v SFDISK_INPUT '%sstart=%s, size=%s, type=%s' "$SFDISK_INPUT" "$cursor" "$size" "${EXPECTED_TYPE[i]}"
    if [[ -n ${P_LABEL[i]} ]]; then
      printf -v SFDISK_INPUT '%s, name="%s"' "$SFDISK_INPUT" "${P_LABEL[i]}"
    fi
    SFDISK_INPUT+=$'\n'
    EXPECTED_START[i]=$((cursor * sector / 512))
    EXPECTED_SECTORS[i]=$((size * sector / 512))
    cursor=$((cursor + size))
  done
  EXPECTED_COUNT=$count
}

signature_types() {
  wipefs --noheadings --output OFFSET,TYPE,UUID,LABEL -- "$1"
}

disk_identity() {
  local disk=$1 seq bytes data read_only
  resolve_disk "${DEVICE_INPUT[disk]}" || die "无法核验所选磁盘 ${DEVICE_INPUT[disk]}"
  [[ $LIVE_DISK == "${DEVICE_PATH[disk]}" && $LIVE_NUMBER == "${DEVICE_NUMBER[disk]}" &&
    $SYS_DISK == "${DEVICE_SYS[disk]}" ]] || die '所选磁盘或其设备别名已发生变化'
  seq=$(blockdev --getdiskseq "$LIVE_DISK") || die '无法核验内核磁盘序号'
  bytes=$(blockdev --getsize64 "$LIVE_DISK") || die '无法核验磁盘容量'
  data=$(lsblk -dn -P -o MODEL,SERIAL,WWN -- "$LIVE_DISK") || die '无法核验磁盘硬件标识'
  [[ $seq =~ ^[1-9][0-9]*$ && $bytes =~ ^[1-9][0-9]*$ ]] || die '磁盘标识或容量无效'
  read_only=$(blockdev --getro "$LIVE_DISK") || die "无法检查 $LIVE_DISK 是否只读"
  [[ $read_only == 0 ]] || die "$LIVE_DISK 为只读或不可读取"
  printf '%s\n' "$LIVE_DISK $LIVE_NUMBER $SYS_DISK $seq $bytes" "$data"
}

block_in_use() {
  local number=$1 source=$2
  if [[ ${IN_SCOPE[$number]:-} ]]; then
    return 0
  fi
  if [[ $source == /* && -b $source ]]; then
    number=$(device_number "$source") || return 1
    [[ ${IN_SCOPE[$number]:-} ]]
  else
    return 1
  fi
}

check_mounts_for_busy_devices() {
  local mountinfo=$1 src number target separator
  local -a fields=()
  while IFS=' ' read -r -a fields; do
    ((${#fields[@]} >= 10)) || die "无法解析挂载表 $mountinfo"
    for ((separator = 6; separator < ${#fields[@]}; separator++)); do
      [[ ${fields[separator]} == - ]] && break
    done
    ((separator + 3 < ${#fields[@]})) || die "无法解析挂载表 $mountinfo"
    number=${fields[2]}
    printf -v src '%b' "${fields[separator+2]}"
    if block_in_use "$number" "$src"; then
      printf -v target '%b' "${fields[4]}"
      die "所选磁盘已挂载在 $target（$src）"
    fi
  done < "$mountinfo"
}

check_disk_idle() {
  local disk=$1 sys_device holder number ns proc info swap_path index origin namespace_fd
  local -A IN_SCOPE=() scanned=()
  IN_SCOPE[${DEVICE_NUMBER[disk]}]=1
  for index in "${!PART_NUMBER[@]}"; do
    IN_SCOPE[${PART_NUMBER[index]}]=1
  done
  for number in "${!IN_SCOPE[@]}"; do
    sys_device=/sys/dev/block/$number
    [[ -d $sys_device/holders ]] || die "无法检查设备 $number 的占用情况"
    for holder in "$sys_device"/holders/* "$sys_device"/slaves/*; do
      [[ ! -e $holder ]] || die "设备 $number 正被块设备映射（${holder##*/}）占用"
    done
  done

  # Btrfs reports an anonymous major:minor to mountinfo. Its sysfs devices also
  # enumerate other members of mounted multi-device filesystems.
  for sys_device in /sys/fs/btrfs/*/devices/*/dev; do
    [[ -e $sys_device ]] || continue
    read -r number < "$sys_device" || die '无法检查已挂载的 Btrfs 设备'
    [[ ! ${IN_SCOPE[$number]:-} ]] || die "设备 $number 属于已挂载的 Btrfs 文件系统"
  done

  check_mounts_for_busy_devices /proc/self/mountinfo
  # A detached mount namespace can still hold the chosen disk. Read each live
  # namespace once and fail closed if an extant namespace cannot be inspected.
  ns=$(readlink /proc/self/ns/mnt) || die '无法识别当前挂载命名空间'
  scanned[$ns]=1
  for proc in /proc/[0-9]*; do
    if ! ns=$(readlink "$proc/ns/mnt" 2>/dev/null); then
      # Exited processes and kernel threads have no mount namespace.
      if { exec {namespace_fd}< "$proc/mountinfo"; } 2>/dev/null; then
        # An empty table belongs to an exited process or a kernel thread.
        if IFS= read -r -u "$namespace_fd" _; then
          die "无法确认进程 $proc 的挂载命名空间"
        fi
        exec {namespace_fd}<&-
      elif [[ -d $proc ]]; then
        die "无法检查进程 $proc 的挂载命名空间"
      fi
      continue
    fi
    [[ ! ${scanned[$ns]:-} ]] || continue
    info=$proc/mountinfo
    if [[ ! -r $info ]]; then
      [[ ! -d $proc ]] && continue
      die "无法检查挂载命名空间 $ns"
    fi
    check_mounts_for_busy_devices "$info"
    scanned[$ns]=1
  done
  [[ -r /proc/swaps ]] || die '无法检查活动交换区'
  while read -r swap_path _; do
    [[ $swap_path == Filename ]] && continue
    # Entries are whitespace separated, with escaping for whitespace in paths.
    printf -v swap_path '%b' "$swap_path"
    if [[ -b $swap_path ]]; then
      number=$(device_number "$swap_path") || die '无法识别活动交换区设备'
    elif [[ -e $swap_path ]]; then
      number=$(stat -Lc '%Hd:%Ld' -- "$swap_path") || die '无法识别活动交换文件'
    else
      die "无法核验活动交换区 $swap_path 的底层设备"
    fi
    [[ ! ${IN_SCOPE[$number]:-} ]] || die "所选磁盘正承载活动交换区 $swap_path"
  done < /proc/swaps
  if [[ -f ${BASH_SOURCE[0]} ]]; then
    origin=$(stat -Lc '%Hd:%Ld' -- "${BASH_SOURCE[0]}") || die '无法识别脚本所在介质'
    [[ ! ${IN_SCOPE[$origin]:-} ]] || die '所选磁盘正承载当前运行的脚本'
  fi
}

partition_state() {
  local disk=$1 i table
  for i in "${!PART_PATH[@]}"; do
    printf '%s\n' "$i ${PART_PATH[i]} ${PART_NUMBER[i]} ${PART_START[i]} ${PART_SECTORS[i]}"
  done
  # The table dump also fingerprints partition types, GPT names, identifiers
  # and attributes. A blank disk without kernel partitions has no dump.
  if table=$(sfdisk --lock=no --dump -- "${DEVICE_PATH[disk]}" 2>/dev/null); then
    printf '%s\n' "$table"
  else
    ((${#PART_PATH[@]} == 0)) || return 1
  fi
}

signature_state() {
  local disk=$1 part
  printf 'disk %s\n' "${DEVICE_PATH[disk]}"
  signature_types "${DEVICE_PATH[disk]}" || return 1
  for part in "${PART_PATH[@]}"; do
    printf 'partition %s\n' "$part"
    signature_types "$part" || return 1
  done
}

verify_confirmation_signatures() {
  local disk=$1 expected_signatures=$2 current_signatures
  current_signatures=$(signature_state "$disk") || die '预览后无法复核磁盘签名'
  [[ $current_signatures == "$expected_signatures" ]] || die '预览后磁盘签名发生变化'
}

probe_idle_disk() {
  local disk=$1
  DISK_IDENTITY=$(disk_identity "$disk") || exit $?
  read_partitions "${DEVICE_SYS[disk]}" || die '无法检查当前分区'
  check_disk_idle "$disk"
  DISK_PARTITIONS=$(partition_state "$disk") || die '无法检查分区表'
}

# All decisions that can be taken on the existing disk happen before the lock and
# confirmation, then the state is checked again under the disk lock before writes.
check_formatters() {
  local disk=$1 i fs tool
  for i in "${!P_DISK[@]}"; do
    [[ ${P_DISK[i]} == "$disk" ]] || continue
    fs=${P_FS[i]}
    tool=$(fs_tool "$fs")
    need_tools "$tool" || die "无法格式化分区 ${P_NAME[i]}"
    if [[ $fs == btrfs ]]; then
      need_tools btrfs mount umount mktemp rmdir chmod chown || die '无法创建 Btrfs 子卷'
      if ! kernel_supports_btrfs; then
        die '无法确认内核支持 Btrfs'
      fi
    fi
  done
}

kernel_supports_btrfs() {
  local name
  while read -r name; do
    [[ $name != btrfs ]] || return 0
  done < /proc/filesystems
  command -v modprobe >/dev/null && modprobe -n -q btrfs
}

preview_disk() {
  local disk=$1 i j shown_identity shown_partitions shown_signatures
  probe_idle_disk "$disk"
  shown_identity=$DISK_IDENTITY
  shown_partitions=$DISK_PARTITIONS
  shown_signatures=$(signature_state "$disk") || die '无法读取磁盘签名'
  printf '\n主机 %s，磁盘 %s\n' "$HOST" "${D_NAME[disk]}"
  printf '设备路径: %s -> %s\n' "${DEVICE_INPUT[disk]}" "${DEVICE_PATH[disk]}"
  lsblk -bn -o PATH,MAJ:MIN,SIZE,TYPE,RO,MODEL,SERIAL,WWN -- "${DEVICE_PATH[disk]}" || die '无法列出所选磁盘信息'
  printf '现有签名（偏移、类型、UUID、卷标）:\n%s\n' "$shown_signatures"
  for i in "${!PART_PATH[@]}"; do
    printf '  %s 分区标签: ' "${PART_PATH[i]}"
    blkid -c /dev/null -s PARTLABEL -o value -- "${PART_PATH[i]}" || printf '%s\n' '（无或未检测到）'
  done
  compute_layout "$disk"
  check_formatters "$disk"
  printf '计划写入的分区表:\n%s' "$SFDISK_INPUT"
  for i in "${!P_DISK[@]}"; do
    [[ ${P_DISK[i]} == "$disk" ]] || continue
    printf '  %s #%s: %s，卷标=%q\n' "${P_NAME[i]}" "${P_NUM[i]}" "${P_FS[i]}" "${P_FSLABEL[i]}"
    for j in "${!M_PART[@]}"; do
      [[ ${M_PART[j]} == "$i" ]] || continue
      printf '    %s 子卷=%q 选项=%q\n' "${M_PATH[j]}" "${M_SUBVOL[j]}" "${M_OPTS[j]}"
    done
  done
  for i in "${!S_NAME[@]}"; do
    j=${S_SOURCE[i]}
    [[ ${P_DISK[${M_PART[j]}]} == "$disk" ]] || continue
    printf '  Snapper %s: %s -> %s（时间线: %s）\n' "${S_NAME[i]}" "${M_PATH[j]}" "${M_PATH[${S_STORE[i]}]}" "${S_TIMELINE[i]}"
  done
  if ! sfdisk --no-act --lock=no --wipe=always --wipe-partitions=always -- "${DEVICE_PATH[disk]}" <<< "$SFDISK_INPUT"; then
    die 'sfdisk 拒绝了计划的分区表'
  fi
  probe_idle_disk "$disk"
  DISK_SIGNATURES=$(signature_state "$disk") || die '无法复核磁盘签名'
  [[ $DISK_IDENTITY == "$shown_identity" && $DISK_PARTITIONS == "$shown_partitions" &&
    $DISK_SIGNATURES == "$shown_signatures" ]] || die '预览期间磁盘标识、分区表或签名发生变化'
}

verify_table() {
  local disk=$1 node=${DEVICE_PATH[$1]} i part type label table status
  if table=$(blkid -p -s PTTYPE -o value -- "$node"); then
    :
  else
    status=$?
    if [[ $status == 2 ]]; then
      die "$node 上无分区表（预期 '$TABLE_LABEL'）"
    fi
    die "无法读取 $node 的分区表类型"
  fi
  [[ $table == "$TABLE_LABEL" ]] || die "$node 的分区表类型不符（检测到 '${table:-无}'，预期 '$TABLE_LABEL'）"
  read_partitions "${DEVICE_SYS[disk]}" || die "无法识别 $node 上的分区"
  ((${#PART_PATH[@]} == EXPECTED_COUNT)) || die "$node 上的分区数量不符"
  for i in "${!P_DISK[@]}"; do
    [[ ${P_DISK[i]} == "$disk" ]] || continue
    part=${P_NUM[i]}
    [[ ${PART_PATH[part]:-} && ${PART_START[part]} == "${EXPECTED_START[i]}" &&
      ${PART_SECTORS[part]} == "${EXPECTED_SECTORS[i]}" ]] || die "$node 上第 #$part 分区的边界不符"
    type=$(sfdisk --part-type -- "$node" "$part") || die "无法核验 $node 上第 #$part 分区的类型"
    [[ ${type,,} == "${EXPECTED_TYPE[i]}" ]] || die "$node 上第 #$part 分区的类型不符"
    if [[ $TABLE_LABEL == gpt ]]; then
      label=$(sfdisk --part-label -- "$node" "$part") || die "无法读取 $node 上第 #$part 分区的名称"
      [[ $label == "${P_LABEL[i]}" ]] || die "${PART_PATH[part]} 的分区标签不符"
    fi
    VERIFIED_PATH[i]=${PART_PATH[part]}
    VERIFIED_NUMBER[i]=${PART_NUMBER[part]}
  done
}

verify_filesystem() {
  local i=$1 node=${VERIFIED_PATH[$1]} data key value type='' uuid='' label='' version='' status
  data=$(blkid -p -s UUID -s TYPE -s VERSION -o export -- "$node") || die "无法明确识别 $node 上的文件系统"
  while IFS='=' read -r key value; do
    case $key in
      UUID) uuid=$value ;;
      TYPE) type=$value ;;
      VERSION) version=$value ;;
    esac
  done <<< "$data"
  [[ $type == "${P_FS[i]}" && $uuid =~ ^[[:xdigit:]-]+$ ]] || die "$node 上的文件系统或 UUID 缺失或不符"
  if label=$(blkid -p -s LABEL -o value -- "$node"); then
    :
  else
    status=$?
    [[ $status == 2 ]] || die "无法读取 $node 的文件系统卷标"
  fi
  [[ $label == "${P_FSLABEL[i]}" ]] || die "$node 的文件系统卷标不符（检测到 '$label'，预期 '${P_FSLABEL[i]}'）"
  if [[ $type == vfat && $version != FAT32 ]]; then
    die "$node 不是 FAT32 文件系统"
  fi
  VERIFIED_UUID[i]=$uuid
}

require_unique_uuids() {
  local i node found_devices found_number count
  local -A seen=()
  for i in "${!VERIFIED_UUID[@]}"; do
    if [[ ${seen[${VERIFIED_UUID[i],,}]:-} ]]; then
      die "UUID ${VERIFIED_UUID[i]} 出现在两个声明分区上"
    fi
    seen[${VERIFIED_UUID[i],,}]=1
    found_devices=$(blkid -c /dev/null -t "UUID=${VERIFIED_UUID[i]}" -o device) || die "无法在当前可用设备上解析 UUID ${VERIFIED_UUID[i]}"
    count=0
    while IFS= read -r node; do
      [[ -n $node ]] || continue
      found_number=$(device_number "$node") || die "无法识别设备 $node"
      [[ $found_number == "${VERIFIED_NUMBER[i]}" ]] || die "UUID ${VERIFIED_UUID[i]} 同时属于 $node"
      count=$((count + 1))
    done <<< "$found_devices"
    ((count > 0)) || die "无法解析 UUID ${VERIFIED_UUID[i]}"
  done
}

verify_layout() {
  local i
  for i in "${!D_NAME[@]}"; do
    printf '  %s\n' "$(_disk_paint 2 '2' "* 已核验目标磁盘 ${D_NAME[i]}: ${DEVICE_INPUT[i]} -> ${DEVICE_PATH[i]}")" >&2
    compute_layout "$i"
    verify_table "$i"
  done
  for i in "${!P_DISK[@]}"; do
    verify_filesystem "$i"
  done
  require_unique_uuids
}

record_provision_step() {
  PROVISION_DONE+="${PROVISION_DONE:+；}$PROVISION_STEP"
  PROVISION_STEP=
}

provision_guard() {
  local disk=$1 locked_device
  probe_idle_disk "$disk"
  [[ $DISK_IDENTITY == "$CONFIRMED_IDENTITY" ]] || die '初始化期间磁盘标识发生变化'
  locked_device=$(device_number "/proc/$$/fd/$DISK_LOCK") || die '无法识别已加锁的磁盘'
  [[ $locked_device == "${DEVICE_NUMBER[disk]}" ]] || die '磁盘锁不再指向所选设备'
  [[ $DISK_PARTITIONS == "$CONFIRMED_PARTITIONS" ]] || die '初始化期间分区节点或边界发生变化'
}

make_filesystem() {
  local i=$1 path=${VERIFIED_PATH[$1]} label=${P_FSLABEL[$1]}
  local -a label_flags=()
  if [[ -n $label ]]; then
    if [[ ${P_FS[i]} == vfat ]]; then
      label_flags=(-n "$label")
    else
      label_flags=(-L "$label")
    fi
  fi
  case ${P_FS[i]} in
    vfat) mkfs.fat -F 32 "${label_flags[@]}" -- "$path" ;;
    xfs) mkfs.xfs -f "${label_flags[@]}" -- "$path" ;;
    btrfs) mkfs.btrfs -f "${label_flags[@]}" -- "$path" ;;
    ext4) mkfs.ext4 -F "${label_flags[@]}" -- "$path" ;;
    swap) mkswap "${label_flags[@]}" -- "$path" ;;
    *) return 1 ;;
  esac
}

wait_for_partition_layout() {
  local disk=$1 try i part current ok
  for ((try = 0; try < 40; try++)); do
    current=$(disk_identity "$disk") || exit $?
    [[ $current == "$CONFIRMED_IDENTITY" ]] || die '等待分区节点期间磁盘标识发生变化'
    if read_partitions "${DEVICE_SYS[disk]}" && ((${#PART_PATH[@]} == EXPECTED_COUNT)); then
      ok=1
      for i in "${!P_DISK[@]}"; do
        [[ ${P_DISK[i]} == "$disk" ]] || continue
        part=${P_NUM[i]}
        if [[ ! ${PART_PATH[part]:-} || ${PART_START[part]} != "${EXPECTED_START[i]}" ||
          ${PART_SECTORS[part]} != "${EXPECTED_SECTORS[i]}" ]]; then
          ok=0
          break
        fi
      done
      [[ $ok != 1 ]] || return 0
    fi
    sleep 0.25
  done
  die '内核未能在规定时间内暴露预期的分区节点和边界'
}

create_subvolumes() {
  local disk=$1 i j subvolume permissions btrfs_out
  local -A created=()
  for i in "${!P_DISK[@]}"; do
    [[ ${P_DISK[i]} == "$disk" && ${P_FS[i]} == btrfs ]] || continue
    PROVISION_STEP="在 ${VERIFIED_PATH[i]} 创建 Btrfs 子卷"
    provision_guard "$disk"
    CLEANUP_TEMP_NUMBER=${VERIFIED_NUMBER[i]}
    CLEANUP_TEMP_FS=btrfs
    CLEANUP_TEMP_FSROOT=/
    CLEANUP_TEMP=$(mktemp -d /run/dotm-disk.XXXXXXXX) || die '无法创建临时挂载目录'
    mount -t btrfs -o subvolid=5,nosuid,nodev,noexec -- "${VERIFIED_PATH[i]}" "$CLEANUP_TEMP" || die "无法挂载 ${VERIFIED_PATH[i]} 的 Btrfs 顶层"
    for j in "${!M_PART[@]}"; do
      [[ ${M_PART[j]} == "$i" && -n ${M_SUBVOL[j]} ]] || continue
      subvolume=${M_SUBVOL[j]}
      [[ ! ${created[$i/$subvolume]:-} ]] || continue
      printf '  %s 正在创建 Btrfs 子卷 %s\n' "$(_disk_paint 1 '36' '*')" "$subvolume"
      if ! btrfs_out=$(btrfs subvolume create "$CLEANUP_TEMP/$subvolume" 2>&1); then
        [[ -z $btrfs_out ]] || printf '%s\n' "$btrfs_out" >&2
        die "无法创建子卷 $subvolume"
      fi
      if [[ ${M_STORE[j]} == 1 ]]; then
        chown 0:0 -- "$CLEANUP_TEMP/$subvolume" && chmod 0700 -- "$CLEANUP_TEMP/$subvolume" || die "无法设置快照子卷 $subvolume 权限"
        permissions=$(stat -c '%u:%g:%a' -- "$CLEANUP_TEMP/$subvolume") || die "无法检查子卷 $subvolume 的属主和权限"
        [[ $permissions == 0:0:700 ]] || die "子卷 $subvolume 的属主或权限不正确"
      fi
      created[$i/$subvolume]=1
    done
    umount -- "$CLEANUP_TEMP" || die "无法卸载 $CLEANUP_TEMP"
    rmdir -- "$CLEANUP_TEMP" || die "无法删除临时挂载目录 $CLEANUP_TEMP"
    CLEANUP_TEMP=
    record_provision_step
  done
}

provision_disk() {
  local disk=$1 tty response confirmed_signatures
  PROVISION_STEP='预览并确认所选磁盘'
  preview_disk "$disk"
  CONFIRMED_IDENTITY=$DISK_IDENTITY
  CONFIRMED_PARTITIONS=$DISK_PARTITIONS
  confirmed_signatures=$DISK_SIGNATURES
  if [[ -n ${LOCAL_PROVISION_FD:-} ]]; then
    local_provision_preflight "$disk"
  else
    exec {tty}<> /dev/tty || die '格式化操作需要控制终端'
    [[ -t $tty ]] || die '格式化操作需要控制终端'
    printf '\n%s\n确认清空 %s/%s（%s）上的全部数据与快照？[y/N] ' \
      "$(_disk_paint "$tty" '1;31' "! 警告：${DEVICE_PATH[disk]} 上的全部数据和快照都将丢失。")" \
      "$HOST" "${D_NAME[disk]}" "${DEVICE_PATH[disk]}" >&"$tty"
    IFS= read -r -u "$tty" response || die '已取消初始化'
    exec {tty}>&-
    [[ ${response,,} == y || ${response,,} == yes ]] || die '已取消初始化'
  fi

  PROVISION_STEP='锁定并复核所选磁盘'
  exec {DISK_LOCK}< "${DEVICE_PATH[disk]}" || die '无法打开所选磁盘以加锁'
  flock -w 5 -x "$DISK_LOCK" || die '5 秒内未能获取所选磁盘的排他锁'
  provision_guard "$disk"
  verify_confirmation_signatures "$disk" "$confirmed_signatures"
  if [[ -n ${LOCAL_PROVISION_FD:-} ]]; then
    printf 'write\t%s\n' "${DEVICE_PATH[disk]}" >&"$LOCAL_PROVISION_FD" || die '无法复核磁盘绑定'
    IFS= read -r -u "$LOCAL_PROVISION_FD" response || die '绑定复核未完成'
    [[ $response == continue ]] || die '绑定复核未完成'
  fi
  record_provision_step
  provision_apply_confirmed "$disk"
}

local_provision_preflight() {
  local disk=$1 response
  printf 'disk\t%s\n' "${DEVICE_PATH[disk]}" >&"$LOCAL_PROVISION_FD" || die '无法传递待确认的磁盘'
  IFS= read -r -u "$LOCAL_PROVISION_FD" response || die '已取消初始化'
  [[ $response == continue ]] || die '已取消初始化'
}

local_provision_publish() {
  local disk=$1 i partuuid response
  PROVISION_STEP='更新选中磁盘的安装绑定'
  provision_guard "$disk"
  printf 'partitions\t%s\n' "$EXPECTED_COUNT" >&"$LOCAL_PROVISION_FD" || die '无法传递分区验证结果'
  for i in "${!P_DISK[@]}"; do
    [[ ${P_DISK[i]} == "$disk" ]] || continue
    partuuid=$(blkid -p -s PART_ENTRY_UUID -o value -- "${VERIFIED_PATH[i]}") ||
      die "无法读取 ${VERIFIED_PATH[i]} 的 PARTUUID"
    [[ $partuuid =~ ^[[:xdigit:]-]+$ ]] || die "${VERIFIED_PATH[i]} 的 PARTUUID 无效"
    printf '%s\t%s\t%s\t%s\t%s\n' "${P_NAME[i]}" "${P_FS[i]}" "${VERIFIED_PATH[i]}" \
      "${VERIFIED_UUID[i]}" "$partuuid" >&"$LOCAL_PROVISION_FD" || die '无法传递分区验证结果'
  done
  IFS= read -r -u "$LOCAL_PROVISION_FD" response || die '绑定更新未完成'
  [[ $response == continue ]] || die '绑定更新未完成'
  record_provision_step
}

provision_apply_confirmed() {
  local disk=$1 i part after_partition_wipe sfdisk_out
  # Remove visible signatures on old partitions first, while their kernel nodes
  # still refer to the same sectors. Keep the whole disk locked across all steps.
  for i in "${!PART_PATH[@]}"; do
    provision_guard "$disk"
    part=${PART_PATH[i]}
    PROVISION_STEP="清除分区 $part 的签名"
    printf '  %s 正在清除 %s 的签名\n' "$(_disk_paint 1 '36' '*')" "$part"
    wipefs --all --lock=no --quiet -- "$part" || die "无法清除 $part 的签名"
    record_provision_step
  done
  PROVISION_STEP="清除整盘 ${DEVICE_PATH[disk]} 的签名"
  provision_guard "$disk"
  printf '  %s 正在清除 %s 的签名\n' "$(_disk_paint 1 '36' '*')" "${DEVICE_PATH[disk]}"
  wipefs --all --lock=no --quiet -- "${DEVICE_PATH[disk]}" || die '无法清除整盘签名'
  record_provision_step

  PROVISION_STEP='写入分区表'
  after_partition_wipe=$(disk_identity "$disk") || exit $?
  [[ $after_partition_wipe == "$CONFIRMED_IDENTITY" ]] || die '清除旧分区表后磁盘标识发生变化'
  read_partitions "${DEVICE_SYS[disk]}" || die '清盘后无法检查分区'
  check_disk_idle "$disk"
  printf '  %s 正在向 %s 写入 %s 分区表\n' "$(_disk_paint 1 '36' '*')" "${DEVICE_PATH[disk]}" "$TABLE_LABEL"
  if ! sfdisk_out=$(sfdisk --lock=no --wipe=always --wipe-partitions=always -- "${DEVICE_PATH[disk]}" <<< "$SFDISK_INPUT" 2>&1); then
    [[ -z $sfdisk_out ]] || printf '%s\n' "$sfdisk_out" >&2
    die '无法写入分区表'
  fi
  wait_for_partition_layout "$disk"
  verify_table "$disk"
  CONFIRMED_PARTITIONS=$(partition_state "$disk") || die '无法核验新分区表'
  record_provision_step

  for i in "${!P_DISK[@]}"; do
    [[ ${P_DISK[i]} == "$disk" ]] || continue
    PROVISION_STEP="将 ${VERIFIED_PATH[i]} 格式化为 ${P_FS[i]}"
    provision_guard "$disk"
    printf '  %s 正在将 %s（%s）格式化为 %s\n' "$(_disk_paint 1 '36' '*')" "${VERIFIED_PATH[i]}" "${P_NAME[i]}" "${P_FS[i]}"
    make_filesystem "$i" || die "无法格式化 ${VERIFIED_PATH[i]}"
    verify_filesystem "$i"
    record_provision_step
  done
  require_unique_uuids
  create_subvolumes "$disk"
  if [[ -n ${LOCAL_PROVISION_FD:-} ]]; then local_provision_publish "$disk"; fi
  printf '\n%s\n' "$(_disk_paint 1 '1;32' "[完成] 已在 ${DEVICE_PATH[disk]} 上初始化 ${D_NAME[disk]}")"
  for i in "${!M_PATH[@]}"; do
    part=${M_PART[i]}
    if [[ ${P_DISK[part]} == "$disk" && ${M_PATH[i]} == / ]]; then
      printf '启动根参数: root=UUID=%s' "${VERIFIED_UUID[part]}"
      [[ ! ${M_SUBVOL[i]} ]] || printf ' rootflags=subvol=%s' "${M_SUBVOL[i]}"
      printf '\n'
    fi
  done
}

# Unescape only the kernel mountinfo encodings. A decoded backslash is preserved.
read_exact_mount() {
  local wanted=$1 target dash
  local -a fields=()
  MOUNT_PRESENT=0
  while IFS=' ' read -r -a fields; do
    ((${#fields[@]} >= 10)) || die '无法读取当前挂载布局'
    printf -v target '%b' "${fields[4]}"
    [[ $target == "$wanted" ]] || continue
    ((MOUNT_PRESENT == 0)) || die "$wanted 存在叠层挂载"
    for ((dash = 6; dash < ${#fields[@]}; dash++)); do
      [[ ${fields[dash]} == - ]] && break
    done
    ((dash + 3 < ${#fields[@]})) || die '无法读取当前挂载布局'
    MOUNT_PRESENT=1
    MOUNT_DEVICE=${fields[2]}
    printf -v MOUNT_FSROOT '%b' "${fields[3]}"
    MOUNT_TYPE=${fields[dash+1]}
    printf -v MOUNT_SOURCE '%b' "${fields[dash+2]}"
    MOUNT_OPTIONS=,${fields[5]},${fields[dash+3]},
  done < /proc/self/mountinfo
}

assert_safe_path() {
  local path=$1 mounted_leaf=${2:-0} parent mode data owner
  valid_absolute_path "$path" || die "路径须为非根目录的规范绝对路径: $path"
  parent=$path
  while [[ $parent ]]; do
    [[ ! -L $parent ]] || die "挂载或安装路径包含符号链接: $parent"
    if [[ -e $parent ]]; then
      [[ -d $parent ]] || die "路径不是目录: $parent"
      if [[ $parent != "$path" || $mounted_leaf != 1 ]]; then
        data=$(stat -c '%u %a' -- "$parent") || die "无法检查 $parent 的属主"
        read -r owner mode <<< "$data"
        [[ $mode =~ ^[0-7]{3,4}$ && $owner == 0 ]] || die "目录必须归 root 所有: $parent"
        if (( (8#$mode & 0022) != 0 )) && { (( (8#$mode & 01000) == 0 )) || [[ $parent == "$path" ]]; }; then
          die "目录 $parent 对同组或其他用户可写"
        fi
      fi
    fi
    parent=${parent%/*}
  done
}

# Create one component at a time. mkdir -p could follow a link supplied in
# a not-yet-existing component under a sticky shared directory such as /tmp.
make_mount_directory() {
  local path=$1 i
  local -a missing=()
  while [[ ! -e $path ]]; do
    [[ ! -L $path ]] || die "挂载路径包含符号链接: $path"
    missing+=("$path")
    path=${path%/*}
    if [[ ! $path ]]; then
      path=/
      break
    fi
  done
  if [[ $path != / ]]; then
    assert_safe_path "$path"
  fi
  for ((i = ${#missing[@]} - 1; i >= 0; i--)); do
    mkdir -- "${missing[i]}" || die "无法安全创建目录 ${missing[i]}"
  done
}

mount_path() {
  if [[ ${M_PATH[$2]} == / ]]; then
    printf '%s' "$1"
  else
    printf '%s%s' "$1" "${M_PATH[$2]}"
  fi
}

# VFS and filesystem drivers canonicalize some options in mountinfo. For example,
# vfat shows umask= as two effective masks and Btrfs may add the default level.
check_mount_options() {
  local path=$1 requested=$2 option value
  local -a options=()
  IFS=',' read -r -a options <<< "$requested"
  for option in "${options[@]}"; do
    case $option in
      defaults) ;;
      strictatime) [[ $MOUNT_OPTIONS != *,noatime,* && $MOUNT_OPTIONS != *,relatime,* ]] || die "$path 的挂载选项不符（strictatime）" ;;
      umask=*|fmask=*|dmask=*)
        value=${option#*=}
        [[ $value =~ ^[0-7]{3,4}$ ]] || die "$path 的权限掩码无效"
        printf -v value '%04o' "$((8#$value))"
        if [[ $option != dmask=* && $MOUNT_OPTIONS != *,fmask="$value",* ]]; then
          die "$path 的文件权限掩码不符"
        fi
        if [[ $option != fmask=* && $MOUNT_OPTIONS != *,dmask="$value",* ]]; then
          die "$path 的目录权限掩码不符"
        fi
        ;;
      discard|discard=sync)
        [[ $MOUNT_OPTIONS == *,discard,* || $MOUNT_OPTIONS == *,discard=sync,* ]] || die "$path 的挂载选项不符（$option）"
        ;;
      compress=zstd|compress=zlib|compress-force=zstd|compress-force=zlib)
        [[ $MOUNT_OPTIONS == *,"$option",* || $MOUNT_OPTIONS == *,"$option:"[0-9]*,* ]] || die "$path 的挂载选项不符（$option）"
        ;;
      '') ;;
      *) [[ $MOUNT_OPTIONS == *,"$option",* ]] || die "$path 的挂载选项不符（$option）" ;;
    esac
  done
  if [[ ,$requested, != *,ro,* && $MOUNT_OPTIONS == *,ro,* ]]; then
    die "$path 为只读挂载"
  fi
}

verify_mount() {
  local root=$1 i=$2 mutable_mount_roots=${3:-} part=${M_PART[$2]} target fsroot number permissions
  local mounted_leaf=0
  target=$(mount_path "$root" "$i")
  if [[ " $mutable_mount_roots " == *" $i "* ]]; then
    mounted_leaf=1
  else
    assert_safe_path "$target"
  fi
  read_exact_mount "$target"
  if ((!MOUNT_PRESENT)); then
    if ((mounted_leaf)); then assert_safe_path "$target"; fi
    return 1
  fi
  fsroot=/
  [[ ! ${M_SUBVOL[i]} ]] || fsroot="/${M_SUBVOL[i]}"
  number=$MOUNT_DEVICE
  if [[ $MOUNT_TYPE == btrfs ]]; then
    number=$(device_number "$MOUNT_SOURCE") || die "无法识别 $target 的 Btrfs 设备"
  fi
  [[ $number == "${VERIFIED_NUMBER[part]}" && $MOUNT_TYPE == "${P_FS[part]}" && $MOUNT_FSROOT == "$fsroot" ]] ||
    die "$target 存在非预期挂载（$MOUNT_SOURCE，$MOUNT_TYPE，根 $MOUNT_FSROOT）"
  # The full installer may have configured the root of this exact filesystem.
  # Check for symlinks throughout and keep the same protection on its ancestors.
  if ((mounted_leaf)); then assert_safe_path "$target" 1; fi
  check_mount_options "$target" "${M_OPTS[i]}"
  if [[ ${M_STORE[i]} == 1 ]]; then
    permissions=$(stat -c '%u:%g:%a' -- "$target") || die "无法检查 $target 的属主和权限"
    [[ $permissions == 0:0:700 ]] || die "快照挂载点 $target 必须归 root:root 所有且权限为 0700"
  fi
}

check_install_root() {
  local root=$1 require_mounted=$2 live_device live_source live_number install_number
  assert_safe_path "$root"
  [[ ! $root -ef / ]] || die "$root 与当前系统根目录相同"
  read_exact_mount /
  ((MOUNT_PRESENT)) || die '无法确定当前根文件系统'
  live_device=$MOUNT_DEVICE
  live_source=$MOUNT_SOURCE
  read_exact_mount "$root"
  if ((MOUNT_PRESENT)); then
    [[ $MOUNT_DEVICE != "$live_device" ]] || die "$root 使用了当前根文件系统"
    if [[ -b $MOUNT_SOURCE && -b $live_source ]]; then
      install_number=$(device_number "$MOUNT_SOURCE") || die '无法识别安装根块设备'
      live_number=$(device_number "$live_source") || die '无法识别当前根块设备'
      [[ $install_number != "$live_number" ]] || die "$root 使用了当前根块设备"
    fi
  elif ((require_mounted)); then
    die "$root 必须是独立挂载的安装根目录"
  fi
}

check_submounts() {
  local root=$1 path i has_root=0
  local -A declared=()
  local -a fields=()
  for i in "${!M_PATH[@]}"; do
    [[ ${P_FS[${M_PART[i]}]} != swap ]] || continue
    path=$(mount_path "$root" "$i")
    declared[$path]=1
    [[ $path != "$root" ]] || has_root=1
  done
  while IFS=' ' read -r -a fields; do
    printf -v path '%b' "${fields[4]}"
    [[ $path == "$root"/* || ( $path == "$root" && $has_root == 1 ) ]] || continue
    [[ ${declared[$path]:-} ]] || die "$path 存在未声明的挂载"
  done < /proc/self/mountinfo
}

ensure_existing_mounts() {
  local root=$1 required=$2 mutable_mount_roots=${3:-} i
  check_submounts "$root"
  for i in "${!M_PATH[@]}"; do
    [[ ${P_FS[${M_PART[i]}]} != swap ]] || continue
    if ! verify_mount "$root" "$i" "$mutable_mount_roots" && ((required)); then
      die "缺少必需的挂载: $(mount_path "$root" "$i")"
    fi
  done
}

# Preserve previously mounted filesystems. Only mounts opened by this invocation
# are rolled back by the EXIT handler on failure.
apply_mounts() {
  local root=$1 mutable_mount_roots=${2:-} i part path options test_file resolved number
  local -a files=()
  check_submounts "$root"
  CLEANUP_ROOT=$root
  for i in "${!M_PATH[@]}"; do
    part=${M_PART[i]}
    [[ ${P_FS[part]} != swap ]] || continue
    if verify_mount "$root" "$i" "$mutable_mount_roots"; then
      continue
    fi
    path=$(mount_path "$root" "$i")
    MOUNT_STEP="挂载 $path"
    if [[ ! -d $path ]]; then
      make_mount_directory "$path"
    fi
    assert_safe_path "$path"
    # nullglob/dotglob include hidden files without matching . and ...
    files=()
    while IFS= read -r -d '' test_file; do
      files+=("$test_file")
    done < <(shopt -s nullglob dotglob; printf '%s\0' "$path"/*)
    [[ ! ${files[0]:-} ]] || die "挂载点 $path 非空，挂载将遮蔽已有内容"
    if [[ ${M_STORE[i]} == 1 ]]; then
      chown 0:0 -- "$path" && chmod 0700 -- "$path" || die "无法设置快照挂载点 $path 的权限"
    fi
    number=$(device_number "${VERIFIED_PATH[part]}") || die '挂载前无法识别分区'
    [[ $number == "${VERIFIED_NUMBER[part]}" ]] || die '挂载前分区发生变化'
    resolved=$(blkid -p -s UUID -o value -- "${VERIFIED_PATH[part]}") || die '挂载前无法复核分区 UUID'
    [[ $resolved == "${VERIFIED_UUID[part]}" ]] || die '挂载前分区 UUID 发生变化'
    options=$(mount_options "$i")
    # Register the attempt before mount so a signal after the mount syscall
    # cannot leave it untracked. Cleanup verifies which mount actually appeared.
    CLEANUP_MOUNTS+=("$i ${VERIFIED_NUMBER[part]}")
    mount -t "${P_FS[part]}" -o "$options" -- "${VERIFIED_PATH[part]}" "$path" || die "无法挂载 $path"
    verify_mount "$root" "$i" "$mutable_mount_roots" || die "无法核验新建挂载 $path"
    MOUNT_DONE+="${MOUNT_DONE:+；}$path"
    printf '  %s 已将 %s 挂载至 %s\n' "$(_disk_paint 1 '32' '[完成]')" "${VERIFIED_PATH[part]}" "$path"
  done
  CLEANUP_MOUNTS=()
}

unmount_layout() {
  local root=$1 i path
  ensure_existing_mounts "$root" 0
  for ((i = ${#M_PATH[@]} - 1; i >= 0; i--)); do
    [[ ${P_FS[${M_PART[i]}]} != swap ]] || continue
    if verify_mount "$root" "$i"; then
      path=$(mount_path "$root" "$i")
      umount -- "$path" || die "无法卸载 $path"
      printf '  %s\n' "$(_disk_paint 1 '2' "* 已卸载 $path")"
    fi
  done
}

mount_options() {
  local i=$1 options=${M_OPTS[$1]:-defaults}
  if [[ ${M_SUBVOL[i]} ]]; then
    printf '%s,subvol=%s' "$options" "${M_SUBVOL[i]}"
  else
    printf '%s' "$options"
  fi
}

fstab_field() {
  local value=$1
  value=${value//\\/\\134}
  value=${value// /\\040}
  value=${value//$'\t'/\\011}
  value=${value//$'\n'/\\012}
  value=${value//#/\\043}
  printf '%s' "$value"
}

emit_fstab() {
  local i part pass path options
  for i in "${!M_PART[@]}"; do
    part=${M_PART[i]}
    path=${M_PATH[i]}
    case ${P_FS[part]} in
      swap) pass=0; path=none ;;
      ext4|vfat)
        if [[ $path == / ]]; then pass=1; else pass=2; fi
        ;;
      *) pass=0 ;;
    esac
    options=$(mount_options "$i")
    if [[ ${P_FS[part]} == swap && $options == defaults ]]; then options=sw; fi
    printf 'UUID=%s\t%s\t%s\t%s\t0\t%s\n' "${VERIFIED_UUID[part]}" "$(fstab_field "$path")" \
      "${P_FS[part]}" "$(fstab_field "$options")" "$pass"
  done
}

cleanup_mount() (
  local path=$1 expected_device=$2 filesystem=$3 fsroot=$4 number
  read_exact_mount "$path"
  ((MOUNT_PRESENT)) || return 0
  number=$MOUNT_DEVICE
  if [[ $MOUNT_TYPE == btrfs ]]; then
    number=$(device_number "$MOUNT_SOURCE") || return 1
  fi
  [[ ! -L $path && $number == "$expected_device" && $MOUNT_TYPE == "$filesystem" &&
    $MOUNT_FSROOT == "$fsroot" ]] || return 1
  umount -- "$path"
)

# An embedding installer can call this from its own cleanup handler.
cleanup_disk_mounts() {
  local i path part mount_row device fsroot failed=0
  local -a pending=("${!CLEANUP_MOUNTS[@]}")
  if [[ $CLEANUP_TEMP ]]; then
    if ! cleanup_mount "$CLEANUP_TEMP" "$CLEANUP_TEMP_NUMBER" "$CLEANUP_TEMP_FS" "$CLEANUP_TEMP_FSROOT"; then
      printf '无法卸载临时目录 %s\n' "$CLEANUP_TEMP" >&2
      failed=1
    elif ! rmdir -- "$CLEANUP_TEMP"; then
      printf '无法删除临时目录 %s\n' "$CLEANUP_TEMP" >&2
      failed=1
    else
      CLEANUP_TEMP=''
    fi
  fi
  local index
  for ((index = ${#pending[@]} - 1; index >= 0; index--)); do
    i=${pending[index]}
    IFS=' ' read -r mount_row device <<< "${CLEANUP_MOUNTS[i]}"
    path=$(mount_path "$CLEANUP_ROOT" "$mount_row")
    part=${M_PART[mount_row]}
    fsroot=/
    [[ ! ${M_SUBVOL[mount_row]} ]] || fsroot="/${M_SUBVOL[mount_row]}"
    if cleanup_mount "$path" "$device" "${P_FS[part]}" "$fsroot"; then
      unset 'CLEANUP_MOUNTS[i]'
    else
      printf '无法回滚挂载点 %s\n' "$path" >&2
      failed=1
    fi
  done
  return "$failed"
}

cleanup_disk_command() {
  local status=$?
  trap - EXIT
  trap '' INT TERM
  cleanup_disk_mounts || :
  exit "$status"
}

# Bash function dynamic scope confines command state here and makes it available
# to the helpers. Each probe overwrites the state for the current disk.
disk_main() {
  local command=${1:-help}
  if (($#)); then shift; fi
  case $command in
    -h|--help|help)
      (($# == 0)) || die 'help 不接受额外参数'
      usage
      return
      ;;
    requirements)
      (($# == 0)) || die 'requirements 不接受额外参数'
      requirements
      return
      ;;
    list)
      (($# == 0)) || die 'list 不接受额外参数'
      need_tools lsblk realpath || die '需要 lsblk 和 realpath'
      list_devices
      return
      ;;
    reinstall)
      trap cleanup_disk_command EXIT
      trap 'interrupt_disk_command 130 INT' INT
      trap 'interrupt_disk_command 143 TERM' TERM
      reinstall_plan "$@"
      if (( ${#S_NAME[@]} )); then snapper_preflight; fi
      if (( ! REINSTALL_PREVIEW )); then
        reinstall_confirm
        reinstall_apply
      fi
      trap - EXIT INT TERM
      return
      ;;
    plan|provision|mount|fstab|unmount|setup) ;;
    *) usage >&2; die "未知子命令 $command" ;;
  esac
  local -a DEVICE_BINDING=() DEVICE_INPUT=() DEVICE_PATH=() DEVICE_NUMBER=() DEVICE_SYS=()
  local -a PART_PATH=() PART_NUMBER=() PART_START=() PART_SECTORS=()
  local -a EXPECTED_TYPE=() EXPECTED_START=() EXPECTED_SECTORS=() VERIFIED_PATH=() VERIFIED_NUMBER=() VERIFIED_UUID=()
  local TABLE_LABEL SFDISK_INPUT EXPECTED_COUNT
  local SYS_DISK LIVE_DISK LIVE_NUMBER DISK_IDENTITY DISK_PARTITIONS DISK_SIGNATURES
  local CONFIRMED_IDENTITY CONFIRMED_PARTITIONS DISK_LOCK PROVISION_STEP='' PROVISION_DONE=''
  local MOUNT_PRESENT MOUNT_DEVICE MOUNT_FSROOT MOUNT_TYPE MOUNT_SOURCE MOUNT_OPTIONS
  local MOUNT_STEP='' MOUNT_DONE=''
  local INSTALL_ROOT='' setup_plan=0 write_fstab=0 setup_reinstall_state='' chosen='' mapping disk name i
  local LC_ALL=C.UTF-8
  export LC_ALL
  umask 022

  while (($#)); do
    case $1 in
      --device)
        (($# >= 2)) || die '--device 需要参数 DISK=/绝对路径'
        mapping=$2
        [[ $mapping == *=* ]] || die '--device 需要参数 DISK=/绝对路径'
        name=${mapping%%=*}
        disk=
        for i in "${!D_NAME[@]}"; do
          [[ ${D_NAME[i]} != "$name" ]] || { disk=$i; break; }
        done
        [[ $disk ]] || die "未知磁盘 $name"
        [[ ${D_DEVICE[disk]} == runtime ]] || die "磁盘 $name 使用固定设备路径，不可覆盖"
        [[ ! ${DEVICE_BINDING[disk]:-} ]] || die "磁盘 $name 的设备路径重复指定"
        DEVICE_BINDING[disk]=${mapping#*=}
        valid_absolute_path "${DEVICE_BINDING[disk]}" || die "磁盘 $name 的设备路径无效"
        shift 2
        ;;
      --root)
        [[ $command != plan && $command != provision ]] || die "$command 不支持 --root"
        (($# >= 2)) || die '--root 需要指定安装根目录'
        [[ ! $INSTALL_ROOT ]] || die '安装根目录重复指定'
        INSTALL_ROOT=$2
        valid_absolute_path "$INSTALL_ROOT" || die '安装根目录须为非根目录的规范绝对路径'
        shift 2
        ;;
      --plan)
        [[ $command == setup && $setup_plan == 0 ]] || die '--plan 仅可在 setup 中指定一次'
        setup_plan=1
        shift
        ;;
      --reinstall-state)
        [[ $command == setup && ! $setup_reinstall_state ]] || die '--reinstall-state 仅可在 setup 中指定一次'
        (($# >= 2)) || die '--reinstall-state 需要指定目录'
        valid_absolute_path "$2" || die '--reinstall-state 需要非根目录的规范绝对路径'
        setup_reinstall_state=$2
        shift 2
        ;;
      --write-fstab)
        [[ $command == setup && $write_fstab == 0 ]] || die '--write-fstab 仅可在 setup 中指定一次'
        write_fstab=1
        shift
        ;;
      -*) die "未知选项 $1" ;;
      *)
        [[ $command == plan || $command == provision ]] || die "意外参数 $1"
        [[ ! $chosen ]] || die "$command 只接受一个磁盘名称"
        for i in "${!D_NAME[@]}"; do
          [[ ${D_NAME[i]} != "$1" ]] || { chosen=$i; break; }
        done
        [[ $chosen ]] || die "未知磁盘 $1"
        shift
        ;;
    esac
  done
  case $command in
    provision) [[ $chosen ]] || die 'provision 需要指定一个磁盘名称' ;;
    mount|unmount|setup) [[ $INSTALL_ROOT ]] || die "$command 需要指定 --root DIR" ;;
  esac
  if [[ $command == setup ]] && ((${#S_NAME[@]} == 0)); then die '当前脚本未包含 Snapper 配置'; fi
  ((EUID == 0)) || die "$command 需要 root 权限以检查块设备"
  need_tools lsblk realpath stat blockdev blkid sfdisk || die '缺少检查块设备所需的工具'
  case $command in
    plan|provision) need_tools wipefs readlink || die '缺少检查磁盘签名与挂载所需的工具' ;;
    mount) need_tools mount umount mkdir chmod chown || die '缺少挂载声明布局所需的工具' ;;
    unmount) need_tools umount || die '缺少卸载声明布局所需的工具' ;;
  esac
  if [[ $INSTALL_ROOT ]]; then
    check_install_root "$INSTALL_ROOT" 0
  fi
  choose_disks "$chosen"

  # Only commands that can add mounts register cleanup. The state recorded
  # for each mount survives both explicit and implicit exits from functions.
  if [[ $command == mount || $command == provision ]]; then
    trap cleanup_disk_command EXIT
    trap 'interrupt_disk_command 130 INT' INT
    trap 'interrupt_disk_command 143 TERM' TERM
  fi
  case $command in
    plan|provision)
      if ((${#S_NAME[@]})) && [[ -z ${LOCAL_PROVISION_FD:-} ]]; then snapper_preflight; fi
      if [[ $command == provision ]]; then
        need_tools flock sleep || die '缺少 flock 或 sleep，无法执行初始化'
        provision_disk "$chosen"
      elif [[ $chosen ]]; then
        preview_disk "$chosen"
        if [[ -n ${LOCAL_PROVISION_FD:-} ]]; then local_provision_preflight "$chosen"; fi
      else
        for i in "${!D_NAME[@]}"; do
          preview_disk "$i"
        done
      fi
      ;;
    mount|fstab|unmount|setup)
      if [[ $command == mount ]]; then MOUNT_STEP='检查磁盘与挂载布局'; fi
      verify_layout
      case $command in
        mount) apply_mounts "$INSTALL_ROOT" ;;
        fstab)
          if [[ $INSTALL_ROOT ]]; then
            ensure_existing_mounts "$INSTALL_ROOT" 1
          elif [[ " ${M_SUBVOL[*]} " =~ [^[:space:]] ]]; then
            printf '%s\n' '尚未检查 Btrfs 子卷；挂载布局后可执行 fstab --root DIR 进行核验。' >&2
          fi
          emit_fstab
          ;;
        unmount) unmount_layout "$INSTALL_ROOT" ;;
        setup)
          check_install_root "$INSTALL_ROOT" 1
          ensure_existing_mounts "$INSTALL_ROOT" 1
          setup_snapper "$INSTALL_ROOT" "$setup_plan" "$write_fstab" "$setup_reinstall_state"
          ;;
      esac
      ;;
  esac
  trap - EXIT INT TERM
}
