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

usage() {
  printf '%s\n' \
    'Usage: bash SCRIPT requirements | list' \
    '       bash SCRIPT plan [DISK] [--device DISK=/absolute/path] ...' \
    '       bash SCRIPT provision DISK [--device DISK=/absolute/path] ...' \
    '       bash SCRIPT reinstall [--plan | --resume] [--state DIR] [--device DISK=PATH] ...' \
    '         [--format-data DISK ... | --preserve-data] [--rebuild OBJECT] ... [--keep OBJECT] ...' \
    '         [--home-owner NAME=UID:GID] ... [--protect PATH] ...' \
    '       bash SCRIPT mount --root DIR [--device DISK=/absolute/path] ...' \
    '       bash SCRIPT fstab [--root DIR] [--device DISK=/absolute/path] ...' \
    '       bash SCRIPT unmount --root DIR [--device DISK=/absolute/path] ...' \
    '       bash SCRIPT setup --root DIR [--plan] [--write-fstab] [--reinstall-state DIR] [--device DISK=/absolute/path] ...' \
    '' 'provision erases the selected whole disk after confirmation on the controlling terminal.'
}

report_provision_stop() {
  printf 'Provision stopped at: %s\n' "${PROVISION_STEP:-between steps}" >&2
  printf 'Completed steps: %s\n' "${PROVISION_DONE:-none}" >&2
  printf '%s\n' 'Later steps were skipped. Inspect the disk before trying again.' >&2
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
  printf '%s\n' "$(_disk_paint 2 '1;31' "dotm disk: $*")" >&2
  if [[ ${DISK_ERROR_HINT:-} ]]; then
    printf '%s\n' "$(_disk_paint 2 '2' "Hint: $DISK_ERROR_HINT")" >&2
  fi
  if [[ ${PROVISION_STEP:-} || ${PROVISION_DONE:-} ]]; then
    report_provision_stop
  fi
  exit 1
}

interrupt_disk_command() {
  local status=$1 signal=$2
  printf 'dotm disk: interrupted by %s\n' "$signal" >&2
  if [[ ${PROVISION_STEP:-} || ${PROVISION_DONE:-} ]]; then
    report_provision_stop
  elif [[ ${MOUNT_STEP:-} ]]; then
    printf 'Mount stopped at: %s\n' "$MOUNT_STEP" >&2
    printf 'Completed mounts: %s\n' "${MOUNT_DONE:-none}" >&2
  fi
  exit "$status"
}

need_tools() {
  local tool
  for tool in "$@"; do
    command -v "$tool" >/dev/null || { printf 'Missing tool: %s\n' "$tool" >&2; return 1; }
  done
}

list_devices() {
  local alias path
  LC_ALL=C lsblk -o PATH,TYPE,SIZE,RO,MODEL,SERIAL,WWN,MOUNTPOINTS || die 'cannot list block devices'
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
    *) die "unsupported filesystem: $1" ;;
  esac
}

requirements() {
  local -A reported=()
  printf '%s\n' 'list: lsblk realpath' \
    'plan: lsblk realpath stat blockdev blkid wipefs sfdisk readlink' \
    'provision: plan tools plus flock sleep and the selected formatters' \
    'reinstall: provision tools plus mount umount mkdir rmdir mktemp chmod chown awk sha256sum cat mv rm sync' \
    'fstab: lsblk realpath stat blockdev blkid sfdisk' \
    'mount and unmount: fstab tools plus mkdir mount umount' \
    'Formatters for this layout:'
  local fs tool
  for fs in "${P_FS[@]}"; do
    tool=$(fs_tool "$fs")
    [[ ${reported[$tool]:-} ]] && continue
    reported[$tool]=1
    printf '  %s\n' "$tool"
  done
  if [[ ${reported[mkfs.btrfs]:-} ]]; then
    printf '%s\n' 'Btrfs provisioning: btrfs mount umount mktemp rmdir chmod chown and Btrfs kernel support'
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
        die "select ${D_NAME[i]} with --device ${D_NAME[i]}=/absolute/disk/path"
      fi
    fi
    if ! resolve_disk "$supplied"; then
      [[ -n $chosen && $i != "$chosen" && ${D_DEVICE[i]} != runtime && ! -e $supplied ]] && continue
      die "$supplied is not an available, supported whole-disk block device for ${D_NAME[i]}"
    fi
    if [[ ${seen_devices[$LIVE_NUMBER]:-} ]]; then
      die "${D_NAME[i]} and ${seen_devices[$LIVE_NUMBER]} refer to the same disk $LIVE_DISK"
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
  total_bytes=$(blockdev --getsize64 "${DEVICE_PATH[disk]}") || die 'cannot read disk capacity'
  sector=$(blockdev --getss "${DEVICE_PATH[disk]}") || die 'cannot read the logical sector size'
  [[ $total_bytes =~ ^[1-9][0-9]{0,17}$ && $sector =~ ^[1-9][0-9]{0,6}$ ]] || die 'unsupported disk geometry'
  ((sector >= 512 && 1048576 % sector == 0 && total_bytes % sector == 0)) || die 'unsupported disk geometry'
  total=$((total_bytes / sector))
  first=$((1048576 / sector))
  if [[ ${D_TABLE[disk]} == gpt ]]; then
    tail=$(((16384 + sector - 1) / sector + 1))
    limit=$((total - tail))
    TABLE_LABEL=gpt
  else
    ((total <= 4294967296)) || die "${DEVICE_PATH[disk]} is outside the MBR addressing limit"
    limit=$total
    TABLE_LABEL=dos
  fi
  ((limit > first)) || die "${DEVICE_PATH[disk]} is too small for ${D_TABLE[disk]}"

  # Reserve fixed partitions before sizing ROOT. If a fixed HOME follows ROOT,
  # leave any partial MiB at the end so the HOME start remains aligned.
  for i in "${!P_DISK[@]}"; do
    [[ ${P_DISK[i]} == "$disk" ]] || continue
    last=$i
    size=${P_SIZE[i]}
    if [[ $size == remaining ]]; then
      [[ ! $remaining ]] || die 'more than one remaining partition in generated layout'
      remaining=$i
      continue
    fi
    [[ $size =~ ^[1-9][0-9]{0,11}$ ]] || die "partition ${P_NAME[i]} has an unsupported size"
    size=$((size * first))
    ((size <= limit - first - fixed)) || die "partition ${P_NAME[i]} does not fit on ${DEVICE_PATH[disk]}"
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
    [[ ${P_NUM[i]} == "$count" ]] || die 'invalid partition number sequence in generated layout'
    size=${sizes[i]}
    ((size > 0 && size <= limit - cursor)) || die "partition ${P_NAME[i]} does not fit on ${DEVICE_PATH[disk]}"
    # Check the minimum filesystem sizes before changing signatures or the table.
    case ${P_FS[i]} in
      vfat) minimum=$((67584 * sector)) ;;
      btrfs) minimum=$((128 * 1048576)) ;;
      xfs) minimum=$((300 * 1048576)) ;;
      ext4|swap) minimum=$((1 * 1048576)) ;;
      *) die "unknown format ${P_FS[i]}" ;;
    esac
    ((size * sector >= minimum)) || die "partition ${P_NAME[i]} is too small for ${P_FS[i]} (needs at least $minimum bytes)"

    case $TABLE_LABEL:${P_TYPE[i]} in
      gpt:esp) EXPECTED_TYPE[i]=c12a7328-f81f-11d2-ba4b-00a0c93ec93b ;;
      gpt:linux) EXPECTED_TYPE[i]=0fc63daf-8483-4772-8e79-3d69d8477de4 ;;
      gpt:swap) EXPECTED_TYPE[i]=0657fd6d-a4ab-43c4-84e5-0933c84b4f4f ;;
      dos:linux) EXPECTED_TYPE[i]=83 ;;
      dos:swap) EXPECTED_TYPE[i]=82 ;;
      *) die "unsupported partition type: $TABLE_LABEL:${P_TYPE[i]}" ;;
    esac
    if [[ ${P_LABEL[i]} == *[\"\\]* || ${P_LABEL[i]} == *[[:cntrl:]]* ]]; then
      die "cannot write partition label for ${P_NAME[i]}"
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
  resolve_disk "${DEVICE_INPUT[disk]}" || die "cannot verify selected disk ${DEVICE_INPUT[disk]}"
  [[ $LIVE_DISK == "${DEVICE_PATH[disk]}" && $LIVE_NUMBER == "${DEVICE_NUMBER[disk]}" &&
    $SYS_DISK == "${DEVICE_SYS[disk]}" ]] || die 'selected disk or alias changed'
  seq=$(blockdev --getdiskseq "$LIVE_DISK") || die 'cannot verify the kernel disk sequence number'
  bytes=$(blockdev --getsize64 "$LIVE_DISK") || die 'cannot verify disk capacity'
  data=$(lsblk -dn -P -o MODEL,SERIAL,WWN -- "$LIVE_DISK") || die 'cannot verify disk hardware identity'
  [[ $seq =~ ^[1-9][0-9]*$ && $bytes =~ ^[1-9][0-9]*$ ]] || die 'invalid disk identity or capacity'
  read_only=$(blockdev --getro "$LIVE_DISK") || die "cannot check whether $LIVE_DISK is read-only"
  [[ $read_only == 0 ]] || die "$LIVE_DISK is read-only or unreadable"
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
    ((${#fields[@]} >= 10)) || die "cannot parse mount table $mountinfo"
    for ((separator = 6; separator < ${#fields[@]}; separator++)); do
      [[ ${fields[separator]} == - ]] && break
    done
    ((separator + 3 < ${#fields[@]})) || die "cannot parse mount table $mountinfo"
    number=${fields[2]}
    printf -v src '%b' "${fields[separator+2]}"
    if block_in_use "$number" "$src"; then
      printf -v target '%b' "${fields[4]}"
      die "selected disk is mounted at $target ($src)"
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
    [[ -d $sys_device/holders ]] || die "cannot inspect holders for $number"
    for holder in "$sys_device"/holders/* "$sys_device"/slaves/*; do
      [[ ! -e $holder ]] || die "$number is in use by a block mapping (${holder##*/})"
    done
  done

  # Btrfs reports an anonymous major:minor to mountinfo. Its sysfs devices also
  # enumerate other members of mounted multi-device filesystems.
  for sys_device in /sys/fs/btrfs/*/devices/*/dev; do
    [[ -e $sys_device ]] || continue
    read -r number < "$sys_device" || die 'cannot inspect mounted Btrfs devices'
    [[ ! ${IN_SCOPE[$number]:-} ]] || die "$number belongs to a mounted Btrfs filesystem"
  done

  check_mounts_for_busy_devices /proc/self/mountinfo
  # A detached mount namespace can still hold the chosen disk. Read each live
  # namespace once and fail closed if an extant namespace cannot be inspected.
  ns=$(readlink /proc/self/ns/mnt) || die 'cannot identify the current mount namespace'
  scanned[$ns]=1
  for proc in /proc/[0-9]*; do
    if ! ns=$(readlink "$proc/ns/mnt" 2>/dev/null); then
      # Exited processes and kernel threads have no mount namespace.
      if { exec {namespace_fd}< "$proc/mountinfo"; } 2>/dev/null; then
        # An empty table belongs to an exited process or a kernel thread.
        if IFS= read -r -u "$namespace_fd" _; then
          die "cannot establish mount namespace of $proc"
        fi
        exec {namespace_fd}<&-
      elif [[ -d $proc ]]; then
        die "cannot inspect mount namespace of $proc"
      fi
      continue
    fi
    [[ ! ${scanned[$ns]:-} ]] || continue
    info=$proc/mountinfo
    if [[ ! -r $info ]]; then
      [[ ! -d $proc ]] && continue
      die "cannot inspect mount namespace $ns"
    fi
    check_mounts_for_busy_devices "$info"
    scanned[$ns]=1
  done
  [[ -r /proc/swaps ]] || die 'cannot inspect active swap'
  while read -r swap_path _; do
    [[ $swap_path == Filename ]] && continue
    # Entries are whitespace separated, with escaping for whitespace in paths.
    printf -v swap_path '%b' "$swap_path"
    if [[ -b $swap_path ]]; then
      number=$(device_number "$swap_path") || die 'cannot identify active swap device'
    elif [[ -e $swap_path ]]; then
      number=$(stat -Lc '%Hd:%Ld' -- "$swap_path") || die 'cannot identify active swap file'
    else
      die "cannot verify the backing device of active swap $swap_path"
    fi
    [[ ! ${IN_SCOPE[$number]:-} ]] || die "selected disk backs active swap $swap_path"
  done < /proc/swaps
  if [[ -f ${BASH_SOURCE[0]} ]]; then
    origin=$(stat -Lc '%Hd:%Ld' -- "${BASH_SOURCE[0]}") || die 'cannot identify script media'
    [[ ! ${IN_SCOPE[$origin]:-} ]] || die 'selected disk backs the running script'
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
  current_signatures=$(signature_state "$disk") || die 'cannot recheck signatures after preview'
  [[ $current_signatures == "$expected_signatures" ]] || die 'signatures changed after preview'
}

probe_idle_disk() {
  local disk=$1
  DISK_IDENTITY=$(disk_identity "$disk") || exit $?
  read_partitions "${DEVICE_SYS[disk]}" || die 'cannot inspect current partitions'
  check_disk_idle "$disk"
  DISK_PARTITIONS=$(partition_state "$disk") || die 'cannot inspect the partition table'
}

# All decisions that can be taken on the existing disk happen before the lock and
# confirmation, then the state is checked again under the disk lock before writes.
check_formatters() {
  local disk=$1 i fs tool
  for i in "${!P_DISK[@]}"; do
    [[ ${P_DISK[i]} == "$disk" ]] || continue
    fs=${P_FS[i]}
    tool=$(fs_tool "$fs")
    need_tools "$tool" || die "cannot format ${P_NAME[i]}"
    if [[ $fs == btrfs ]]; then
      need_tools btrfs mount umount mktemp rmdir chmod chown || die 'cannot create Btrfs subvolumes'
      if ! kernel_supports_btrfs; then
        die 'cannot verify Btrfs kernel support'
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
  shown_signatures=$(signature_state "$disk") || die 'cannot read signatures'
  printf '\nHost %s, disk %s\n' "$HOST" "${D_NAME[disk]}"
  printf 'Path: %s -> %s\n' "${DEVICE_INPUT[disk]}" "${DEVICE_PATH[disk]}"
  lsblk -bn -o PATH,MAJ:MIN,SIZE,TYPE,RO,MODEL,SERIAL,WWN -- "${DEVICE_PATH[disk]}" || die 'cannot list the selected disk'
  printf 'Current signatures (offset, type, UUID, filesystem label):\n%s\n' "$shown_signatures"
  for i in "${!PART_PATH[@]}"; do
    printf '  %s partition label: ' "${PART_PATH[i]}"
    blkid -c /dev/null -s PARTLABEL -o value -- "${PART_PATH[i]}" || printf '%s\n' '(none or not detected)'
  done
  compute_layout "$disk"
  check_formatters "$disk"
  printf 'New partition table:\n%s' "$SFDISK_INPUT"
  for i in "${!P_DISK[@]}"; do
    [[ ${P_DISK[i]} == "$disk" ]] || continue
    printf '  %s #%s: %s, label=%q\n' "${P_NAME[i]}" "${P_NUM[i]}" "${P_FS[i]}" "${P_FSLABEL[i]}"
    for j in "${!M_PART[@]}"; do
      [[ ${M_PART[j]} == "$i" ]] || continue
      printf '    %s subvolume=%q options=%q\n' "${M_PATH[j]}" "${M_SUBVOL[j]}" "${M_OPTS[j]}"
    done
  done
  for i in "${!S_NAME[@]}"; do
    j=${S_SOURCE[i]}
    [[ ${P_DISK[${M_PART[j]}]} == "$disk" ]] || continue
    printf '  Snapper %s: %s -> %s (timeline: %s)\n' "${S_NAME[i]}" "${M_PATH[j]}" "${M_PATH[${S_STORE[i]}]}" "${S_TIMELINE[i]}"
  done
  if ! sfdisk --no-act --lock=no --wipe=always --wipe-partitions=always -- "${DEVICE_PATH[disk]}" <<< "$SFDISK_INPUT"; then
    die 'sfdisk rejected the proposed partition table'
  fi
  probe_idle_disk "$disk"
  DISK_SIGNATURES=$(signature_state "$disk") || die 'cannot recheck signatures'
  [[ $DISK_IDENTITY == "$shown_identity" && $DISK_PARTITIONS == "$shown_partitions" &&
    $DISK_SIGNATURES == "$shown_signatures" ]] || die 'disk identity, partition table or signatures changed during preview'
}

verify_table() {
  local disk=$1 node=${DEVICE_PATH[$1]} i part type label table status
  if table=$(blkid -p -s PTTYPE -o value -- "$node"); then
    :
  else
    status=$?
    if [[ $status == 2 ]]; then
      die "no partition table on $node (expected '$TABLE_LABEL')"
    fi
    die "cannot read the partition table type on $node"
  fi
  [[ $table == "$TABLE_LABEL" ]] || die "unexpected partition table on $node (detected '${table:-none}', expected '$TABLE_LABEL')"
  read_partitions "${DEVICE_SYS[disk]}" || die "cannot identify partitions on $node"
  ((${#PART_PATH[@]} == EXPECTED_COUNT)) || die "unexpected number of partitions on $node"
  for i in "${!P_DISK[@]}"; do
    [[ ${P_DISK[i]} == "$disk" ]] || continue
    part=${P_NUM[i]}
    [[ ${PART_PATH[part]:-} && ${PART_START[part]} == "${EXPECTED_START[i]}" &&
      ${PART_SECTORS[part]} == "${EXPECTED_SECTORS[i]}" ]] || die "unexpected boundaries of partition #$part on $node"
    type=$(sfdisk --part-type -- "$node" "$part") || die "cannot verify type of partition #$part on $node"
    [[ ${type,,} == "${EXPECTED_TYPE[i]}" ]] || die "unexpected type of partition #$part on $node"
    if [[ $TABLE_LABEL == gpt ]]; then
      label=$(sfdisk --part-label -- "$node" "$part") || die "cannot read partition name #$part on $node"
      [[ $label == "${P_LABEL[i]}" ]] || die "unexpected partition label on ${PART_PATH[part]}"
    fi
    VERIFIED_PATH[i]=${PART_PATH[part]}
    VERIFIED_NUMBER[i]=${PART_NUMBER[part]}
  done
}

verify_filesystem() {
  local i=$1 node=${VERIFIED_PATH[$1]} data key value type='' uuid='' label='' version='' status
  data=$(blkid -p -s UUID -s TYPE -s VERSION -o export -- "$node") || die "cannot identify an unambiguous filesystem on $node"
  while IFS='=' read -r key value; do
    case $key in
      UUID) uuid=$value ;;
      TYPE) type=$value ;;
      VERSION) version=$value ;;
    esac
  done <<< "$data"
  [[ $type == "${P_FS[i]}" && $uuid =~ ^[[:xdigit:]-]+$ ]] || die "unexpected or missing filesystem or UUID on $node"
  if label=$(blkid -p -s LABEL -o value -- "$node"); then
    :
  else
    status=$?
    [[ $status == 2 ]] || die "cannot read the filesystem label on $node"
  fi
  [[ $label == "${P_FSLABEL[i]}" ]] || die "unexpected filesystem label on $node (detected '$label', expected '${P_FSLABEL[i]}')"
  if [[ $type == vfat && $version != FAT32 ]]; then
    die "$node is not FAT32"
  fi
  VERIFIED_UUID[i]=$uuid
}

require_unique_uuids() {
  local i node found_devices found_number count
  local -A seen=()
  for i in "${!VERIFIED_UUID[@]}"; do
    if [[ ${seen[${VERIFIED_UUID[i],,}]:-} ]]; then
      die "UUID ${VERIFIED_UUID[i]} occurs on two declared partitions"
    fi
    seen[${VERIFIED_UUID[i],,}]=1
    found_devices=$(blkid -c /dev/null -t "UUID=${VERIFIED_UUID[i]}" -o device) || die "cannot resolve UUID ${VERIFIED_UUID[i]} on currently available devices"
    count=0
    while IFS= read -r node; do
      [[ -n $node ]] || continue
      found_number=$(device_number "$node") || die "cannot identify device $node"
      [[ $found_number == "${VERIFIED_NUMBER[i]}" ]] || die "UUID ${VERIFIED_UUID[i]} also belongs to $node"
      count=$((count + 1))
    done <<< "$found_devices"
    ((count > 0)) || die "cannot resolve UUID ${VERIFIED_UUID[i]}"
  done
}

verify_layout() {
  local i
  for i in "${!D_NAME[@]}"; do
    printf '  %s\n' "$(_disk_paint 2 '2' "* Verified target ${D_NAME[i]}: ${DEVICE_INPUT[i]} -> ${DEVICE_PATH[i]}")" >&2
    compute_layout "$i"
    verify_table "$i"
  done
  for i in "${!P_DISK[@]}"; do
    verify_filesystem "$i"
  done
  require_unique_uuids
}

record_provision_step() {
  PROVISION_DONE+="${PROVISION_DONE:+; }$PROVISION_STEP"
  PROVISION_STEP=
}

provision_guard() {
  local disk=$1 locked_device
  probe_idle_disk "$disk"
  [[ $DISK_IDENTITY == "$CONFIRMED_IDENTITY" ]] || die 'disk identity changed during provisioning'
  locked_device=$(device_number "/proc/$$/fd/$DISK_LOCK") || die 'cannot identify the locked disk'
  [[ $locked_device == "${DEVICE_NUMBER[disk]}" ]] || die 'disk lock no longer identifies the selected device'
  [[ $DISK_PARTITIONS == "$CONFIRMED_PARTITIONS" ]] || die 'partition nodes or boundaries changed during provisioning'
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
    [[ $current == "$CONFIRMED_IDENTITY" ]] || die 'disk identity changed while waiting for partitions'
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
  die 'kernel did not expose the expected partition nodes and boundaries in time'
}

create_subvolumes() {
  local disk=$1 i j subvolume permissions btrfs_out
  local -A created=()
  for i in "${!P_DISK[@]}"; do
    [[ ${P_DISK[i]} == "$disk" && ${P_FS[i]} == btrfs ]] || continue
    PROVISION_STEP="create subvolumes on ${VERIFIED_PATH[i]}"
    provision_guard "$disk"
    CLEANUP_TEMP_NUMBER=${VERIFIED_NUMBER[i]}
    CLEANUP_TEMP_FS=btrfs
    CLEANUP_TEMP_FSROOT=/
    CLEANUP_TEMP=$(mktemp -d /run/dotm-disk.XXXXXXXX) || die 'cannot make temporary mount directory'
    mount -t btrfs -o subvolid=5,nosuid,nodev,noexec -- "${VERIFIED_PATH[i]}" "$CLEANUP_TEMP" || die "cannot mount the Btrfs top level on ${VERIFIED_PATH[i]}"
    for j in "${!M_PART[@]}"; do
      [[ ${M_PART[j]} == "$i" && -n ${M_SUBVOL[j]} ]] || continue
      subvolume=${M_SUBVOL[j]}
      [[ ! ${created[$i/$subvolume]:-} ]] || continue
      printf '  %s Creating Btrfs subvolume %s\n' "$(_disk_paint 1 '36' '*')" "$subvolume"
      if ! btrfs_out=$(btrfs subvolume create "$CLEANUP_TEMP/$subvolume" 2>&1); then
        [[ -z $btrfs_out ]] || printf '%s\n' "$btrfs_out" >&2
        die "cannot create subvolume $subvolume"
      fi
      if [[ ${M_STORE[j]} == 1 ]]; then
        chown 0:0 -- "$CLEANUP_TEMP/$subvolume" && chmod 0700 -- "$CLEANUP_TEMP/$subvolume" || die "cannot protect subvolume $subvolume"
        permissions=$(stat -c '%u:%g:%a' -- "$CLEANUP_TEMP/$subvolume") || die "cannot check owner and mode for $subvolume"
        [[ $permissions == 0:0:700 ]] || die "incorrect owner or mode for $subvolume"
      fi
      created[$i/$subvolume]=1
    done
    umount -- "$CLEANUP_TEMP" || die "cannot unmount $CLEANUP_TEMP"
    rmdir -- "$CLEANUP_TEMP" || die "cannot delete temporary mount directory $CLEANUP_TEMP"
    CLEANUP_TEMP=
    record_provision_step
  done
}

provision_disk() {
  local disk=$1 tty response expected confirmed_signatures
  PROVISION_STEP='preview and confirm the selected disk'
  preview_disk "$disk"
  CONFIRMED_IDENTITY=$DISK_IDENTITY
  CONFIRMED_PARTITIONS=$DISK_PARTITIONS
  confirmed_signatures=$DISK_SIGNATURES
  expected="ERASE $HOST/${D_NAME[disk]} ${DEVICE_PATH[disk]}"
  exec {tty}<> /dev/tty || die 'provision requires a controlling terminal'
  [[ -t $tty ]] || die 'provision requires a controlling terminal'
  printf '\n%s\nType exactly: %s\n> ' \
    "$(_disk_paint "$tty" '1;31' "! WARNING: All data and snapshots on ${DEVICE_PATH[disk]} will be lost.")" \
    "$expected" >&"$tty"
  IFS= read -r -u "$tty" response || die 'provision cancelled'
  exec {tty}>&-
  [[ $response == "$expected" ]] || die 'provision cancelled'

  PROVISION_STEP='lock and recheck selected disk'
  exec {DISK_LOCK}< "${DEVICE_PATH[disk]}" || die 'cannot open selected disk for locking'
  flock -w 5 -x "$DISK_LOCK" || die 'cannot acquire the selected disk lock within five seconds'
  provision_guard "$disk"
  verify_confirmation_signatures "$disk" "$confirmed_signatures"
  record_provision_step
  provision_apply_confirmed "$disk"
}

provision_apply_confirmed() {
  local disk=$1 i part after_partition_wipe sfdisk_out
  # Remove visible signatures on old partitions first, while their kernel nodes
  # still refer to the same sectors. Keep the whole disk locked across all steps.
  for i in "${!PART_PATH[@]}"; do
    provision_guard "$disk"
    part=${PART_PATH[i]}
    PROVISION_STEP="remove signatures from $part"
    printf '  %s Wiping signatures on %s\n' "$(_disk_paint 1 '36' '*')" "$part"
    wipefs --all --lock=no --quiet -- "$part" || die "cannot remove signatures from $part"
    record_provision_step
  done
  PROVISION_STEP="remove signatures from ${DEVICE_PATH[disk]}"
  provision_guard "$disk"
  printf '  %s Wiping signatures on %s\n' "$(_disk_paint 1 '36' '*')" "${DEVICE_PATH[disk]}"
  wipefs --all --lock=no --quiet -- "${DEVICE_PATH[disk]}" || die 'cannot remove disk-level signatures'
  record_provision_step

  PROVISION_STEP='write the partition table'
  after_partition_wipe=$(disk_identity "$disk") || exit $?
  [[ $after_partition_wipe == "$CONFIRMED_IDENTITY" ]] || die 'disk identity changed after removing the old table'
  read_partitions "${DEVICE_SYS[disk]}" || die 'cannot inspect partitions after clearing the disk'
  check_disk_idle "$disk"
  printf '  %s Writing %s partition table to %s\n' "$(_disk_paint 1 '36' '*')" "$TABLE_LABEL" "${DEVICE_PATH[disk]}"
  if ! sfdisk_out=$(sfdisk --lock=no --wipe=always --wipe-partitions=always -- "${DEVICE_PATH[disk]}" <<< "$SFDISK_INPUT" 2>&1); then
    [[ -z $sfdisk_out ]] || printf '%s\n' "$sfdisk_out" >&2
    die 'cannot write partition table'
  fi
  wait_for_partition_layout "$disk"
  verify_table "$disk"
  CONFIRMED_PARTITIONS=$(partition_state "$disk") || die 'cannot verify the new partition table'
  record_provision_step

  for i in "${!P_DISK[@]}"; do
    [[ ${P_DISK[i]} == "$disk" ]] || continue
    PROVISION_STEP="format ${VERIFIED_PATH[i]} as ${P_FS[i]}"
    provision_guard "$disk"
    printf '  %s Formatting %s (%s) as %s\n' "$(_disk_paint 1 '36' '*')" "${VERIFIED_PATH[i]}" "${P_NAME[i]}" "${P_FS[i]}"
    make_filesystem "$i" || die "cannot format ${VERIFIED_PATH[i]}"
    verify_filesystem "$i"
    record_provision_step
  done
  require_unique_uuids
  create_subvolumes "$disk"
  printf '\n%s\n' "$(_disk_paint 1 '1;32' "[ok] Provisioned ${D_NAME[disk]} on ${DEVICE_PATH[disk]}")"
  for i in "${!M_PATH[@]}"; do
    part=${M_PART[i]}
    if [[ ${P_DISK[part]} == "$disk" && ${M_PATH[i]} == / ]]; then
      printf 'Boot root: root=UUID=%s' "${VERIFIED_UUID[part]}"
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
    ((${#fields[@]} >= 10)) || die 'cannot read the current mount layout'
    printf -v target '%b' "${fields[4]}"
    [[ $target == "$wanted" ]] || continue
    ((MOUNT_PRESENT == 0)) || die "stacked mounts at $wanted"
    for ((dash = 6; dash < ${#fields[@]}; dash++)); do
      [[ ${fields[dash]} == - ]] && break
    done
    ((dash + 3 < ${#fields[@]})) || die 'cannot read the current mount layout'
    MOUNT_PRESENT=1
    MOUNT_DEVICE=${fields[2]}
    printf -v MOUNT_FSROOT '%b' "${fields[3]}"
    MOUNT_TYPE=${fields[dash+1]}
    printf -v MOUNT_SOURCE '%b' "${fields[dash+2]}"
    MOUNT_OPTIONS=,${fields[5]},${fields[dash+3]},
  done < /proc/self/mountinfo
}

assert_safe_path() {
  local path=$1 parent mode data owner
  valid_absolute_path "$path" || die "expected a canonical absolute path other than /: $path"
  parent=$path
  while [[ $parent ]]; do
    [[ ! -L $parent ]] || die "mount or installation path contains a symbolic link: $parent"
    if [[ -e $parent ]]; then
      [[ -d $parent ]] || die "not a directory: $parent"
      data=$(stat -c '%u %a' -- "$parent") || die "cannot check ownership of $parent"
      read -r owner mode <<< "$data"
      [[ $mode =~ ^[0-7]{3,4}$ && $owner == 0 ]] || die "directory must be root-owned: $parent"
      if (( (8#$mode & 0022) != 0 )) && { (( (8#$mode & 01000) == 0 )) || [[ $parent == "$path" ]]; }; then
        die "group or other users can write the directory $parent"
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
    [[ ! -L $path ]] || die "mount path contains a symbolic link: $path"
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
    mkdir -- "${missing[i]}" || die "cannot create ${missing[i]} safely"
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
      strictatime) [[ $MOUNT_OPTIONS != *,noatime,* && $MOUNT_OPTIONS != *,relatime,* ]] || die "mount options differ at $path (strictatime)" ;;
      umask=*|fmask=*|dmask=*)
        value=${option#*=}
        [[ $value =~ ^[0-7]{3,4}$ ]] || die "invalid mask at $path"
        printf -v value '%04o' "$((8#$value))"
        if [[ $option != dmask=* && $MOUNT_OPTIONS != *,fmask="$value",* ]]; then
          die "file mask differs at $path"
        fi
        if [[ $option != fmask=* && $MOUNT_OPTIONS != *,dmask="$value",* ]]; then
          die "directory mask differs at $path"
        fi
        ;;
      discard|discard=sync)
        [[ $MOUNT_OPTIONS == *,discard,* || $MOUNT_OPTIONS == *,discard=sync,* ]] || die "mount options differ at $path ($option)"
        ;;
      compress=zstd|compress=zlib|compress-force=zstd|compress-force=zlib)
        [[ $MOUNT_OPTIONS == *,"$option",* || $MOUNT_OPTIONS == *,"$option:"[0-9]*,* ]] || die "mount options differ at $path ($option)"
        ;;
      '') ;;
      *) [[ $MOUNT_OPTIONS == *,"$option",* ]] || die "mount options differ at $path ($option)" ;;
    esac
  done
  if [[ ,$requested, != *,ro,* && $MOUNT_OPTIONS == *,ro,* ]]; then
    die "mount is read-only at $path"
  fi
}

verify_mount() {
  local root=$1 i=$2 part=${M_PART[$2]} target fsroot number permissions
  target=$(mount_path "$root" "$i")
  assert_safe_path "$target"
  read_exact_mount "$target"
  ((MOUNT_PRESENT)) || return 1
  fsroot=/
  [[ ! ${M_SUBVOL[i]} ]] || fsroot="/${M_SUBVOL[i]}"
  number=$MOUNT_DEVICE
  if [[ $MOUNT_TYPE == btrfs ]]; then
    number=$(device_number "$MOUNT_SOURCE") || die "cannot identify the Btrfs device at $target"
  fi
  [[ $number == "${VERIFIED_NUMBER[part]}" && $MOUNT_TYPE == "${P_FS[part]}" && $MOUNT_FSROOT == "$fsroot" ]] ||
    die "unexpected mount at $target ($MOUNT_SOURCE, $MOUNT_TYPE, root $MOUNT_FSROOT)"
  check_mount_options "$target" "${M_OPTS[i]}"
  if [[ ${M_STORE[i]} == 1 ]]; then
    permissions=$(stat -c '%u:%g:%a' -- "$target") || die "cannot check owner and mode for $target"
    [[ $permissions == 0:0:700 ]] || die "snapshot mount $target must have owner root:root and mode 0700"
  fi
}

check_install_root() {
  local root=$1 require_mounted=$2 live_device live_source live_number install_number
  assert_safe_path "$root"
  [[ ! $root -ef / ]] || die "$root is an alias of the live root"
  read_exact_mount /
  ((MOUNT_PRESENT)) || die 'cannot determine the live root filesystem'
  live_device=$MOUNT_DEVICE
  live_source=$MOUNT_SOURCE
  read_exact_mount "$root"
  if ((MOUNT_PRESENT)); then
    [[ $MOUNT_DEVICE != "$live_device" ]] || die "$root uses the live root filesystem"
    if [[ -b $MOUNT_SOURCE && -b $live_source ]]; then
      install_number=$(device_number "$MOUNT_SOURCE") || die "cannot identify the installation root block device"
      live_number=$(device_number "$live_source") || die "cannot identify the live root block device"
      [[ $install_number != "$live_number" ]] || die "$root uses the live root block device"
    fi
  elif ((require_mounted)); then
    die "$root must be an independently mounted installation root"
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
    [[ ${declared[$path]:-} ]] || die "undeclared mount at $path"
  done < /proc/self/mountinfo
}

ensure_existing_mounts() {
  local root=$1 required=$2 i
  check_submounts "$root"
  for i in "${!M_PATH[@]}"; do
    [[ ${P_FS[${M_PART[i]}]} != swap ]] || continue
    if ! verify_mount "$root" "$i" && ((required)); then
      die "required mount is missing at $(mount_path "$root" "$i")"
    fi
  done
}

# Preserve previously mounted filesystems. Only mounts opened by this invocation
# are rolled back by the EXIT handler on failure.
apply_mounts() {
  local root=$1 i part path options test_file resolved number
  local -a files=()
  check_submounts "$root"
  CLEANUP_ROOT=$root
  for i in "${!M_PATH[@]}"; do
    part=${M_PART[i]}
    [[ ${P_FS[part]} != swap ]] || continue
    if verify_mount "$root" "$i"; then
      continue
    fi
    path=$(mount_path "$root" "$i")
    MOUNT_STEP="mount $path"
    if [[ ! -d $path ]]; then
      make_mount_directory "$path"
    fi
    assert_safe_path "$path"
    # nullglob/dotglob include hidden files without matching . and ...
    files=()
    while IFS= read -r -d '' test_file; do
      files+=("$test_file")
    done < <(shopt -s nullglob dotglob; printf '%s\0' "$path"/*)
    [[ ! ${files[0]:-} ]] || die "mount would hide existing content at $path"
    if [[ ${M_STORE[i]} == 1 ]]; then
      chown 0:0 -- "$path" && chmod 0700 -- "$path" || die "cannot protect snapshot mountpoint $path"
    fi
    number=$(device_number "${VERIFIED_PATH[part]}") || die 'cannot identify the partition before mount'
    [[ $number == "${VERIFIED_NUMBER[part]}" ]] || die 'partition changed before mount'
    resolved=$(blkid -p -s UUID -o value -- "${VERIFIED_PATH[part]}") || die 'cannot recheck partition UUID'
    [[ $resolved == "${VERIFIED_UUID[part]}" ]] || die 'partition UUID changed before mount'
    options=$(mount_options "$i")
    # Register the attempt before mount so a signal after the mount syscall
    # cannot leave it untracked. Cleanup verifies which mount actually appeared.
    CLEANUP_MOUNTS+=("$i ${VERIFIED_NUMBER[part]}")
    mount -t "${P_FS[part]}" -o "$options" -- "${VERIFIED_PATH[part]}" "$path" || die "cannot mount $path"
    verify_mount "$root" "$i" || die "cannot verify new mount at $path"
    MOUNT_DONE+="${MOUNT_DONE:+; }$path"
    printf '  %s Mounted %s at %s\n' "$(_disk_paint 1 '32' '[ok]')" "${VERIFIED_PATH[part]}" "$path"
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
      umount -- "$path" || die "cannot unmount $path"
      printf '  %s\n' "$(_disk_paint 1 '2' "* Unmounted $path")"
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
      printf 'Could not unmount temporary directory %s\n' "$CLEANUP_TEMP" >&2
      failed=1
    elif ! rmdir -- "$CLEANUP_TEMP"; then
      printf 'Could not remove temporary directory %s\n' "$CLEANUP_TEMP" >&2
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
      printf 'Could not roll back mount at %s\n' "$path" >&2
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
      (($# == 0)) || die 'help takes no arguments'
      usage
      return
      ;;
    requirements)
      (($# == 0)) || die 'requirements takes no arguments'
      requirements
      return
      ;;
    list)
      (($# == 0)) || die 'list takes no arguments'
      need_tools lsblk realpath || die 'lsblk and realpath are required'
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
    *) usage >&2; die "unknown command $command" ;;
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
        (($# >= 2)) || die '--device requires DISK=/absolute/path'
        mapping=$2
        [[ $mapping == *=* ]] || die '--device requires DISK=/absolute/path'
        name=${mapping%%=*}
        disk=
        for i in "${!D_NAME[@]}"; do
          [[ ${D_NAME[i]} != "$name" ]] || { disk=$i; break; }
        done
        [[ $disk ]] || die "unknown disk $name"
        [[ ${D_DEVICE[disk]} == runtime ]] || die "disk $name has a fixed device path"
        [[ ! ${DEVICE_BINDING[disk]:-} ]] || die "device for $name was specified more than once"
        DEVICE_BINDING[disk]=${mapping#*=}
        valid_absolute_path "${DEVICE_BINDING[disk]}" || die "invalid device path for $name"
        shift 2
        ;;
      --root)
        [[ $command != plan && $command != provision ]] || die "--root is not supported by $command"
        (($# >= 2)) || die '--root requires an installation directory'
        [[ ! $INSTALL_ROOT ]] || die 'installation root was specified more than once'
        INSTALL_ROOT=$2
        valid_absolute_path "$INSTALL_ROOT" || die 'installation root must be a canonical absolute path other than /'
        shift 2
        ;;
      --plan)
        [[ $command == setup && $setup_plan == 0 ]] || die '--plan is only allowed once with setup'
        setup_plan=1
        shift
        ;;
      --reinstall-state)
        [[ $command == setup && ! $setup_reinstall_state ]] || die '--reinstall-state is only allowed once with setup'
        (($# >= 2)) || die '--reinstall-state requires a directory'
        valid_absolute_path "$2" || die '--reinstall-state requires a canonical absolute path other than /'
        setup_reinstall_state=$2
        shift 2
        ;;
      --write-fstab)
        [[ $command == setup && $write_fstab == 0 ]] || die '--write-fstab is only allowed once with setup'
        write_fstab=1
        shift
        ;;
      -*) die "unknown option $1" ;;
      *)
        [[ $command == plan || $command == provision ]] || die "unexpected argument $1"
        [[ ! $chosen ]] || die "$command accepts one disk name"
        for i in "${!D_NAME[@]}"; do
          [[ ${D_NAME[i]} != "$1" ]] || { chosen=$i; break; }
        done
        [[ $chosen ]] || die "unknown disk $1"
        shift
        ;;
    esac
  done
  case $command in
    provision) [[ $chosen ]] || die 'provision requires one disk name' ;;
    mount|unmount|setup) [[ $INSTALL_ROOT ]] || die "$command requires --root DIR" ;;
  esac
  if [[ $command == setup ]] && ((${#S_NAME[@]} == 0)); then die 'no Snapper configuration in this script'; fi
  ((EUID == 0)) || die "$command requires root to inspect the block devices"
  need_tools lsblk realpath stat blockdev blkid sfdisk || die 'cannot inspect the block devices'
  case $command in
    plan|provision) need_tools wipefs readlink || die 'cannot inspect disk signatures and mounts' ;;
    mount) need_tools mount umount mkdir chmod chown || die 'cannot mount the declared layout' ;;
    unmount) need_tools umount || die 'cannot unmount the declared layout' ;;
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
      if ((${#S_NAME[@]})); then snapper_preflight; fi
      if [[ $command == provision ]]; then
        need_tools flock sleep || die 'cannot provision without flock and sleep'
        provision_disk "$chosen"
      elif [[ $chosen ]]; then
        preview_disk "$chosen"
      else
        for i in "${!D_NAME[@]}"; do
          preview_disk "$i"
        done
      fi
      ;;
    mount|fstab|unmount|setup)
      if [[ $command == mount ]]; then MOUNT_STEP='inspect the disk and mount layout'; fi
      verify_layout
      case $command in
        mount) apply_mounts "$INSTALL_ROOT" ;;
        fstab)
          if [[ $INSTALL_ROOT ]]; then
            ensure_existing_mounts "$INSTALL_ROOT" 1
          elif [[ " ${M_SUBVOL[*]} " =~ [^[:space:]] ]]; then
            printf '%s\n' 'Btrfs subvolumes were not checked. Use fstab --root DIR with the layout mounted to verify them.' >&2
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
