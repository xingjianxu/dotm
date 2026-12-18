# shellcheck shell=bash

reinstall_disk_index() {
  local i
  for i in "${!D_NAME[@]}"; do
    if [[ ${D_NAME[i]} == "$1" ]]; then
      printf '%s\n' "$i"
      return
    fi
  done
  die "unknown disk $1"
}

reinstall_parse() {
  local name path disk value
  while (($#)); do
    case $1 in
      --plan|--resume|--preserve-data)
        case $1 in
          --plan) ((REINSTALL_PREVIEW == 0)) || die 'duplicate --plan'; REINSTALL_PREVIEW=1 ;;
          --resume) ((REINSTALL_RESUME == 0)) || die 'duplicate --resume'; REINSTALL_RESUME=1 ;;
          --preserve-data) ((REINSTALL_PRESERVE == 0)) || die 'duplicate --preserve-data'; REINSTALL_PRESERVE=1 ;;
        esac
        shift
        continue
        ;;
      --device|--state|--format-data|--rebuild|--keep|--protect|--home-owner)
        (($# >= 2)) && [[ $2 && $2 != --* ]] || die "$1 requires a value"
        value=$2
        ;;
      *) die "unknown reinstall argument $1" ;;
    esac
    case $1 in
      --device)
        [[ $value == *=* ]] || die '--device requires DISK=/absolute/path'
        name=${value%%=*}
        path=${value#*=}
        disk=$(reinstall_disk_index "$name") || exit $?
        [[ ${D_DEVICE[disk]} == runtime ]] || die "disk $name has a fixed device path"
        [[ ! ${DEVICE_BINDING[disk]:-} ]] || die "device for $name was specified more than once"
        valid_absolute_path "$path" || die "invalid device path for $name"
        DEVICE_BINDING[disk]=$path
        ;;
      --state)
        [[ ! $REINSTALL_STATE ]] || die 'duplicate --state'
        valid_absolute_path "$value" || die '--state requires a canonical absolute path other than /'
        REINSTALL_STATE=$value
        ;;
      --format-data)
        disk=$(reinstall_disk_index "$value") || exit $?
        [[ $disk != "$REINSTALL_SYSTEM_DISK" ]] || die "--format-data cannot authorize system disk $value"
        [[ ! ${REINSTALL_FORMAT_DATA[disk]:-} ]] || die "duplicate authorization for $value"
        REINSTALL_FORMAT_DATA[disk]=yes
        ;;
      --rebuild|--keep)
        reinstall_select "$value" "${1#--}"
        ;;
      --protect)
        valid_absolute_path "$value" || die "invalid protected path $value"
        REINSTALL_PROTECT+=("$value")
        ;;
      --home-owner)
        reinstall_home_owner "$value"
        ;;
    esac
    shift 2
  done
  (( ! REINSTALL_PRESERVE || ${#REINSTALL_FORMAT_DATA[@]} == 0 )) ||
    die '--preserve-data and --format-data are mutually exclusive'
  (( ! REINSTALL_PREVIEW || ! REINSTALL_RESUME )) || die '--plan and --resume are mutually exclusive'
  if (( ! REINSTALL_PREVIEW )); then
    [[ $REINSTALL_STATE ]] || die 'reinstall requires --state DIR on the live installer'
  fi
  if (( REINSTALL_RESUME )); then
    (( ! REINSTALL_PRESERVE && ${#REINSTALL_FORMAT_DATA[@]} == 0 &&
       ${#REINSTALL_DISK_CHOICE[@]} == 0 && ${#REINSTALL_PART_CHOICE[@]} == 0 &&
       ${#REINSTALL_MOUNT_CHOICE[@]} == 0 && ${#REINSTALL_HOME_OWNER[@]} == 0 )) ||
      die '--resume uses the recorded selection and HOME owner checks'
  fi
}

reinstall_home_owner() {
  local value=$1 user uid gid regex='^([a-z_][a-z0-9_-]*)=([0-9]{1,10}):([0-9]{1,10})$'
  [[ $value =~ $regex ]] || die '--home-owner requires NAME=UID:GID'
  user=${BASH_REMATCH[1]}
  uid=$((10#${BASH_REMATCH[2]}))
  gid=$((10#${BASH_REMATCH[3]}))
  [[ ! ${REINSTALL_HOME_OWNER[$user]+defined} ]] || die "duplicate HOME owner for $user"
  ((uid < 4294967295 && gid < 4294967295)) || die "invalid HOME UID or GID for $user"
  REINSTALL_HOME_OWNER[$user]=$uid:$gid
}

reinstall_select() {
  local object=$1 action=$2 disk part sub='' i j
  disk=$(reinstall_disk_index "${object%%/*}") || exit $?
  if [[ $object == */* ]]; then
    part=${object#*/}
    if [[ $part == */* ]]; then
      sub=${part#*/}
      part=${part%%/*}
      [[ $sub ]] || die "unknown reinstall object $object"
    fi
    for i in "${!P_DISK[@]}"; do
      [[ ${P_DISK[i]} == "$disk" && ${P_NAME[i]} == "$part" ]] || continue
      if [[ ! $sub ]]; then
        [[ ! ${REINSTALL_PART_CHOICE[i]:-} ]] || die "duplicate selection for $object"
        REINSTALL_PART_CHOICE[i]=$action
        return
      fi
      for j in "${!M_PART[@]}"; do
        [[ ${M_PART[j]} == "$i" && ${M_SUBVOL[j]} == "$sub" ]] || continue
        j=${REINSTALL_CANONICAL_MOUNT[j]}
        [[ ! ${REINSTALL_MOUNT_CHOICE[j]:-} ]] || die "duplicate selection for $object"
        REINSTALL_MOUNT_CHOICE[j]=$action
        return
      done
    done
    die "unknown reinstall object $object"
  fi
  [[ ! ${REINSTALL_DISK_CHOICE[disk]:-} ]] || die "duplicate selection for $object"
  REINSTALL_DISK_CHOICE[disk]=$action
}

reinstall_layout_context() {
  printf '%s\n' "$HOST"
  declare -p D_NAME D_DEVICE D_TABLE P_DISK P_NUM P_NAME P_SIZE P_TYPE P_LABEL P_FS P_FSLABEL \
    M_PART M_PATH M_SUBVOL M_OPTS M_STORE S_NAME S_SOURCE S_STORE S_TIMELINE S_AGE \
    S_HOURLY S_DAILY S_WEEKLY S_MONTHLY S_QUARTERLY S_YEARLY
}

# Bind the script, explicitly supplied media, state location, layout and aliases
# to the installation record. I1 also binds package and resource content.
reinstall_context() {
  local path i metadata
  local -a protected=("${REINSTALL_PROTECT[@]}")
  if (( REINSTALL_HOLD_LOCKS )); then
    mapfile -d '' -t protected < <(printf '%s\0' "${protected[@]}" | LC_ALL=C sort -z)
  fi
  printf '%s\n' 'dotm-reinstall-v1' "$REINSTALL_STATE"
  reinstall_layout_context || return 1
  if [[ $REINSTALL_SCRIPT ]]; then
    sha256sum < "$REINSTALL_SCRIPT" || return 1
  fi
  for i in "${!D_NAME[@]}"; do
    printf '%s\n' "${DEVICE_INPUT[i]}"
  done
  for path in "${protected[@]}"; do
    metadata=$(stat -Lc '%d:%i:%f' -- "$path") || return 1
    printf '%s\n' "$path" "$metadata"
  done
}

reinstall_check_media() {
  local path number
  local -A devices=()
  devices[${DEVICE_NUMBER[$1]}]=1
  for number in "${PART_NUMBER[@]}"; do devices[$number]=1; done
  for path in "${REINSTALL_PROTECT[@]}"; do
    if [[ -b $path ]]; then
      number=$(device_number "$path") || die "cannot identify protected device $path"
    else
      number=$(stat -Lc '%Hd:%Ld' -- "$path") || die "cannot identify protected path $path"
    fi
    [[ ! ${devices[$number]:-} ]] || die "${DEVICE_PATH[$1]} backs protected path $path"
  done
}

reinstall_probe() {
  local disk=$1
  probe_idle_disk "$disk"
  reinstall_check_media "$disk"
  DISK_SIGNATURES=$(signature_state "$disk") || die "cannot read signatures on ${DEVICE_PATH[disk]}"
}

reinstall_data_choices() {
  local i tty answer
  [[ $REINSTALL_PREVIEW == 0 && $REINSTALL_PRESERVE == 0 ]] || return 0
  for i in "${!D_NAME[@]}"; do
    [[ $i != "$REINSTALL_SYSTEM_DISK" && ! ${REINSTALL_FORMAT_DATA[i]:-} ]] || continue
    if ! { exec {tty}<> /dev/tty; } 2>/dev/null || [[ ! -t $tty ]]; then
      return 0
    fi
    local note=''
    if (( ${REINSTALL_BLANK[i]:-0} )); then note=', blank disk'; fi
    printf 'Allow erasing data disk %s (%s%s)? [y/N] ' "${D_NAME[i]}" "${DEVICE_PATH[i]}" "$note" >&"$tty"
    if IFS= read -r -u "$tty" answer && [[ $answer == y || $answer == yes ]]; then
      REINSTALL_FORMAT_DATA[i]=yes
    fi
    exec {tty}>&-
  done
}

reinstall_choices() {
  local p j disk key selected sub root_partition='' root_mount=''
  local -a explicit=()
  for p in "${!REINSTALL_PART_CHOICE[@]}"; do explicit[${P_DISK[p]}]=1; done
  for j in "${!REINSTALL_MOUNT_CHOICE[@]}"; do explicit[${P_DISK[${M_PART[j]}]}]=1; done
  for disk in "${!D_NAME[@]}"; do
    selected=${REINSTALL_DISK_CHOICE[disk]:-}
    if [[ ! $selected && ! ${explicit[disk]:-} ]]; then
      if [[ ${REINSTALL_FORMAT_DATA[disk]:-} || $disk == "$REINSTALL_SYSTEM_DISK" && ${REINSTALL_BLANK[disk]} == 1 ]]; then
        selected=rebuild
      fi
    fi
    REINSTALL_DISK_ACTION[disk]=${selected:-keep}
  done
  p=${M_PART[REINSTALL_ROOT]}
  if [[ ${REINSTALL_DISK_ACTION[REINSTALL_SYSTEM_DISK]} == keep && ! ${REINSTALL_PART_CHOICE[p]:-} ]]; then
    if [[ ${M_SUBVOL[REINSTALL_ROOT]} ]]; then
      root_mount=${REINSTALL_CANONICAL_MOUNT[REINSTALL_ROOT]}
    else
      root_partition=$p
    fi
  fi
  for p in "${!P_DISK[@]}"; do
    disk=${P_DISK[p]}
    selected=${REINSTALL_PART_CHOICE[p]:-}
    if [[ ! $selected && $p == "$root_partition" ]]; then selected=rebuild; fi
    if [[ ${REINSTALL_DISK_ACTION[disk]} == rebuild ]]; then
      [[ $selected != keep ]] || die "cannot rebuild ${D_NAME[disk]} and keep partition ${P_NAME[p]}"
      selected=rebuild
    fi
    REINSTALL_PART_ACTION[p]=${selected:-keep}
  done
  for j in "${!M_PART[@]}"; do
    p=${M_PART[j]}
    disk=${P_DISK[p]}
    key=${REINSTALL_CANONICAL_MOUNT[j]}
    sub=${M_SUBVOL[j]}
    selected=${REINSTALL_MOUNT_CHOICE[key]:-}
    if [[ ! $selected && $key == "$root_mount" ]]; then selected=rebuild; fi
    if [[ ${REINSTALL_PART_ACTION[p]} == rebuild ]]; then
      [[ $selected != keep ]] || die "cannot rebuild ${D_NAME[disk]}/${P_NAME[p]} and keep subvolume $sub"
      if [[ $sub && ${REINSTALL_DISK_ACTION[disk]} == keep && $selected != rebuild ]]; then
        die "cannot format ${D_NAME[disk]}/${P_NAME[p]} while keeping subvolume $sub; select each subvolume to rebuild"
      fi
      selected=rebuild
    fi
    REINSTALL_MOUNT_ACTION[j]=${selected:-keep}
  done
}

reinstall_validate_choices() {
  local defer_data_authorization=${1:-0} p j disk action
  local -A writes=()
  for disk in "${!D_NAME[@]}"; do
    if [[ ${REINSTALL_DISK_ACTION[disk]} == rebuild ]]; then writes[$disk]=1; fi
  done
  for p in "${!P_DISK[@]}"; do
    disk=${P_DISK[p]}
    action=${REINSTALL_PART_ACTION[p]}
    [[ ${REINSTALL_DISK_ACTION[disk]} != rebuild || $action == rebuild ]] ||
      die "cannot rebuild ${D_NAME[disk]} and keep partition ${P_NAME[p]}"
    if [[ $action == rebuild ]]; then writes[$disk]=1; fi
  done
  for j in "${!M_PART[@]}"; do
    p=${M_PART[j]}
    disk=${P_DISK[p]}
    action=${REINSTALL_MOUNT_ACTION[j]}
    [[ $action == "${REINSTALL_MOUNT_ACTION[${REINSTALL_CANONICAL_MOUNT[j]}]}" ]] ||
      die "inconsistent choices for aliases of ${M_SUBVOL[j]}"
    [[ ${REINSTALL_PART_ACTION[p]} != rebuild || $action == rebuild ]] ||
      die "cannot rebuild ${D_NAME[disk]}/${P_NAME[p]} and keep ${M_PATH[j]}"
    [[ ${M_SUBVOL[j]} || $action == "${REINSTALL_PART_ACTION[p]}" ]] ||
      die "inconsistent selection for partition ${P_NAME[p]}"
    if [[ $action == rebuild ]]; then writes[$disk]=1; fi
  done
  for disk in "${!writes[@]}"; do
    [[ $disk == "$REINSTALL_SYSTEM_DISK" || ${REINSTALL_FORMAT_DATA[disk]:-} == yes ]] ||
      (( defer_data_authorization && ! REINSTALL_PRESERVE )) ||
      die "data disk ${D_NAME[disk]} has no erase authorization"
    if (( REINSTALL_RESUME )); then
      [[ ${REINSTALL_APPROVED_DISK[disk]:-} == yes ]] ||
        die "reinstall state has no ERASE confirmation for ${D_NAME[disk]}"
    fi
  done
}

# An inspection mount must stay read-only even when the old filesystem has a
# log. For Btrfs, require one device before opening the filesystem.
reinstall_btrfs_single() {
  local node=$1 count
  count=$(btrfs inspect-internal dump-super "$node" | awk '$1 == "num_devices" { print $2 }') ||
    die "cannot inspect Btrfs devices on $node"
  [[ $count == 1 ]] || die "Btrfs filesystem on $node must have exactly one device"
}

reinstall_open_partition() {
  local part=$1 subtree=$2 mode=$3 fs=${P_FS[$1]} options number current
  [[ ! $CLEANUP_TEMP ]] || die 'an inspection mount is already open'
  options=nosuid,nodev,noexec
  if [[ $mode == ro ]]; then
    options+=,ro
    case $fs in
      btrfs) options+=,rescue=nologreplay ;;
      xfs) options+=,norecovery ;;
      ext4) options+=,noload ;;
    esac
  fi
  if [[ $fs == btrfs ]]; then
    reinstall_btrfs_single "${VERIFIED_PATH[part]}"
    if [[ $subtree == / ]]; then options+=,subvolid=5; else options+=",subvol=${subtree#/}"; fi
  fi
  number=$(device_number "${VERIFIED_PATH[part]}") || die 'cannot identify the inspection partition'
  current=$(blkid -p -s UUID -o value -- "${VERIFIED_PATH[part]}") || die 'cannot recheck the inspection partition UUID'
  [[ $number == "${VERIFIED_NUMBER[part]}" && $current == "${VERIFIED_UUID[part]}" ]] ||
    die 'partition changed before inspection'
  CLEANUP_TEMP_NUMBER=$number
  CLEANUP_TEMP_FS=$fs
  CLEANUP_TEMP_FSROOT=$subtree
  CLEANUP_TEMP=$(mktemp -d /run/dotm-reinstall.XXXXXXXX) || die 'cannot make an inspection directory'
  mount -t "$fs" -o "$options" -- "${VERIFIED_PATH[part]}" "$CLEANUP_TEMP" ||
    die "cannot mount ${VERIFIED_PATH[part]} for reinstall inspection"
  read_exact_mount "$CLEANUP_TEMP"
  number=$MOUNT_DEVICE
  if [[ $fs == btrfs ]]; then number=$(device_number "$MOUNT_SOURCE") || die 'cannot identify inspection source'; fi
  [[ $MOUNT_PRESENT == 1 && $number == "$CLEANUP_TEMP_NUMBER" && $MOUNT_TYPE == "$fs" &&
    $MOUNT_FSROOT == "$subtree" && $MOUNT_OPTIONS == *,"$mode",* ]] ||
    die "unexpected mount at $CLEANUP_TEMP"
}

reinstall_open_inspection() {
  local j=$1 sub=${M_SUBVOL[$1]:-}
  [[ ${M_PART[j]+defined} ]] || die "unknown inspection mount row $j"
  reinstall_open_partition "${M_PART[j]}" "/$sub" ro
}

reinstall_close_inspection() {
  cleanup_mount "$CLEANUP_TEMP" "$CLEANUP_TEMP_NUMBER" "$CLEANUP_TEMP_FS" "$CLEANUP_TEMP_FSROOT" ||
    die "cannot unmount $CLEANUP_TEMP"
  rmdir -- "$CLEANUP_TEMP" || die "cannot remove $CLEANUP_TEMP"
  CLEANUP_TEMP=''
}

reinstall_subvolume_identity() {
  local path=$1 include_parent=${2:-0} info uuid id parent
  [[ -d $path && ! -L $path ]] || die "missing Btrfs subvolume $path"
  info=$(btrfs subvolume show -- "$path") || die "cannot identify Btrfs subvolume $path"
  uuid=$(awk '$1 == "UUID:" && NF == 2 { print $2 }' <<< "$info")
  id=$(awk '$1 == "Subvolume" && $2 == "ID:" && NF == 3 { print $3 }' <<< "$info")
  [[ $uuid =~ ^[[:xdigit:]]{8}(-[[:xdigit:]]{4}){3}-[[:xdigit:]]{12}$ && $id =~ ^[0-9]+$ ]] ||
    die "invalid Btrfs subvolume identity at $path"
  if (( include_parent )); then
    parent=$(awk '$1 == "Parent" && $2 == "UUID:" && NF == 3 { print $3 }' <<< "$info")
    [[ $parent =~ ^[[:xdigit:]]{8}(-[[:xdigit:]]{4}){3}-[[:xdigit:]]{12}$ ]] ||
      die "missing Btrfs snapshot parent at $path"
    printf '%s %s %s\n' "$uuid" "$id" "$parent"
  else
    printf '%s %s\n' "$uuid" "$id"
  fi
}

reinstall_check_undeclared_history() (
  local top=$1 part=$2 volume name entry number inode j parent info
  shift 2
  local -A known=() replaced_sources=()
  for j in "${!M_PART[@]}"; do
    if [[ ${M_PART[j]} == "$part" && ${REINSTALL_MOUNT_ACTION[j]} == rebuild && ${REINSTALL_SUBVOL_ID[j]:-} ]]; then
      if reinstall_mount_rebuilt "$j"; then continue; fi
      replaced_sources[${REINSTALL_SUBVOL_ID[j]%% *}]=1
    fi
  done
  for name in "$@"; do known[$name]=1; done
  shopt -s nullglob dotglob
  for volume in "$top"/*; do
    name=${volume##*/}
    [[ ! ${known[$name]:-} && -d $volume && ! -L $volume ]] || continue
    inode=$(stat -c %i -- "$volume") || die "cannot inspect Btrfs object $name"
    [[ $inode == 256 ]] || continue
    for entry in "$volume"/*; do
      number=${entry##*/}
      [[ $number =~ ^[1-9][0-9]*$ && -d $entry && ! -L $entry ]] || continue
      if [[ -f $entry/info.xml && ! -L $entry/info.xml ]] &&
         awk '/<snapshot([[:space:]>])/{ found=1 } END { exit !found }' "$entry/info.xml"; then
        die "unknown snapshot history in undeclared Snapper storage $name"
      fi
      [[ -d $entry/snapshot && ! -L $entry/snapshot ]] || continue
      inode=$(stat -c %i -- "$entry/snapshot") || die "cannot inspect Btrfs object $name/$number/snapshot"
      [[ $inode == 256 ]] || continue
      info=$(btrfs subvolume show -- "$entry/snapshot") || die "cannot identify $name/$number/snapshot"
      parent=$(awk '$1 == "Parent" && $2 == "UUID:" { print $3 }' <<< "$info")
      if [[ $parent && ${replaced_sources[$parent]:-} ]]; then
        die "unknown snapshot history linked to a selected source in $name"
      fi
    done
  done
)

reinstall_btrfs_inventory() {
  local part=$1 j path tree id sub key store history
  local -A declared=() stores=()
  reinstall_open_partition "$part" / ro
  for j in "${!M_PART[@]}"; do
    [[ ${M_PART[j]} == "$part" ]] || continue
    key=${REINSTALL_CANONICAL_MOUNT[j]}
    sub=${M_SUBVOL[j]}
    if [[ $key != "$j" ]]; then
      REINSTALL_SUBVOL_ID[j]=${REINSTALL_SUBVOL_ID[key]}
      REINSTALL_HISTORY[j]=${REINSTALL_HISTORY[key]:-}
      REINSTALL_HISTORY_PARENTS[j]=${REINSTALL_HISTORY_PARENTS[key]:-}
      continue
    fi
    path=$CLEANUP_TEMP/$sub
    REINSTALL_SUBVOL_ID[j]=$(reinstall_subvolume_identity "$path") || exit $?
    declared[$sub]=1
    if [[ ${M_STORE[j]} == 1 ]]; then
      [[ $(stat -c '%u:%g:%a' -- "$path") == 0:0:700 ]] || die "expected root-owned 0700 snapshot storage at $path"
      history=$(reinstall_history_listing "$path") || exit $?
      REINSTALL_HISTORY[j]=${history:+$(reinstall_digest printf '%s\n' "$history")}
      REINSTALL_HISTORY_PARENTS[j]=$(awk '$1 == "snapshot" { print $5 }' <<< "$history")
      stores[$sub]=1
    fi
    if [[ ${REINSTALL_DISK_ACTION[${P_DISK[part]}]} == keep && ${REINSTALL_MOUNT_ACTION[j]} == rebuild &&
      ( ${REINSTALL_STAGE_MOUNT[j]:-} && ${REINSTALL_STAGE_MOUNT[j]} -ge $REINSTALL_POSITION ) ]]; then
      tree=$(btrfs subvolume list -o -- "$path") || die "cannot check for subvolumes below $sub"
      if [[ $tree ]]; then
        [[ ${M_STORE[j]} == 1 ]] || die "refusing to remove subvolume $sub with nested subvolumes"
      fi
    fi
  done
  if [[ ${REINSTALL_PART_ACTION[part]} == keep ]]; then
    reinstall_check_undeclared_history "$CLEANUP_TEMP" "$part" "${!stores[@]}" || exit $?
  fi
  if [[ ${REINSTALL_DISK_ACTION[${P_DISK[part]}]} == keep && ${REINSTALL_PART_ACTION[part]} == rebuild &&
    ${REINSTALL_STAGE_PART[part]} -ge $REINSTALL_POSITION ]]; then
    tree=$(btrfs subvolume list -a -- "$CLEANUP_TEMP") || die 'cannot list Btrfs subvolumes before format'
    while IFS= read -r id; do
      [[ $id ]] || continue
      sub=${id#* path }
      sub=${sub#<FS_TREE>/}
      store=${sub%%/*}
      [[ ${declared[$sub]:-} || ( ${stores[$store]:-} && $sub == "$store/"[0-9]*/snapshot ) ]] ||
        die "refusing to format ${VERIFIED_PATH[part]} with unselected subvolume $sub"
    done <<< "$tree"
  fi
  reinstall_close_inspection
}

reinstall_inventory() {
  local disk p state
  VERIFIED_PATH=() VERIFIED_NUMBER=() VERIFIED_UUID=() REINSTALL_SUBVOL_ID=() REINSTALL_HISTORY=() REINSTALL_HISTORY_PARENTS=()
  for disk in "${!D_NAME[@]}"; do
    reinstall_probe "$disk"
    [[ $DISK_IDENTITY == "${REINSTALL_DISK_ID[disk]}" ]] || die "disk identity changed for ${D_NAME[disk]}"
    state=$(printf '%s\n' "$DISK_PARTITIONS" "$DISK_SIGNATURES" | sha256sum) || die 'cannot hash disk state'
    REINSTALL_DISK_EVIDENCE[disk]=${state%% *}
    REINSTALL_TABLE_EVIDENCE[disk]=$(reinstall_digest printf '%s\n' "$DISK_PARTITIONS")
    compute_layout "$disk"
    if [[ ${REINSTALL_DISK_ACTION[disk]} == rebuild && ${REINSTALL_STAGE_DISK[disk]} -ge $REINSTALL_POSITION ]]; then
      continue
    fi
    if (( ! REINSTALL_RESUME )) && [[ ${REINSTALL_DISK_ACTION[disk]:-} != rebuild ]]; then
      if [[ $disk == "$REINSTALL_SYSTEM_DISK" ]]; then
        DISK_ERROR_HINT="To erase and rebuild the whole disk, re-run with --rebuild ${D_NAME[disk]}."
      else
        DISK_ERROR_HINT="To erase and rebuild this data disk, re-run with --format-data ${D_NAME[disk]}."
      fi
    fi
    verify_table "$disk"
    DISK_ERROR_HINT=''
    for p in "${!P_DISK[@]}"; do
      [[ ${P_DISK[p]} == "$disk" ]] || continue
      verify_filesystem "$p"
    done
  done
  require_unique_uuids
  for p in "${!VERIFIED_PATH[@]}"; do
    if [[ ${P_FS[p]} == btrfs ]]; then reinstall_btrfs_inventory "$p"; fi
  done
}

reinstall_fingerprint() {
  local i
  for i in "${!D_NAME[@]}"; do printf '%s\n' "${REINSTALL_DISK_ID[i]}" "${REINSTALL_DISK_EVIDENCE[i]}"; done
  for i in "${!P_DISK[@]}"; do printf '%s\n' "${VERIFIED_UUID[i]:--}"; done
  for i in "${!M_PATH[@]}"; do printf '%s\n' "${REINSTALL_SUBVOL_ID[i]:--}" "${REINSTALL_HISTORY[i]:--}"; done
}

reinstall_digest() {
  local digest
  digest=$("$@" | sha256sum) || die "cannot calculate $1 digest"
  printf '%s\n' "${digest%% *}"
}

reinstall_step_list() {
  local i
  for i in "${!D_NAME[@]}"; do
    if [[ ${REINSTALL_DISK_ACTION[i]} == rebuild ]]; then
      REINSTALL_STAGE_DISK[i]=${#REINSTALL_STEPS[@]}
      REINSTALL_STEPS+=("disk $i")
    fi
  done
  for i in "${!P_DISK[@]}"; do
    if [[ ${REINSTALL_DISK_ACTION[${P_DISK[i]}]} == keep && ${REINSTALL_PART_ACTION[i]} == rebuild ]]; then
      REINSTALL_STAGE_PART[i]=${#REINSTALL_STEPS[@]}
      REINSTALL_STEPS+=("partition $i")
    fi
  done
  for i in "${!M_PART[@]}"; do
    if [[ ${REINSTALL_CANONICAL_MOUNT[i]} == "$i" && ${REINSTALL_PART_ACTION[${M_PART[i]}]} == keep &&
      ${REINSTALL_MOUNT_ACTION[i]} == rebuild ]]; then
      REINSTALL_STAGE_MOUNT[i]=${#REINSTALL_STEPS[@]}
      REINSTALL_STEPS+=("subvolume $i")
    fi
  done
}

reinstall_history_listing() (
  local store=$1 entry number item snapshot info listed id listed_id uuid parent
  local -A snapshots=()
  shopt -s dotglob nullglob
  for entry in "$store"/*; do
    number=${entry##*/}
    [[ $number =~ ^[1-9][0-9]*$ && -d $entry && ! -L $entry ]] ||
      die "unknown snapshot history entry at $entry"
    snapshot=$entry/snapshot
    info=$entry/info.xml
    [[ -f $info && ! -L $info ]] || die "missing Snapper metadata at $info"
    item=$(reinstall_subvolume_identity "$snapshot" 1) || exit $?
    read -r uuid id parent <<< "$item"
    snapshots[$id]=1
    printf 'snapshot %s %s %s %s\nmeta ' "$number" "$uuid" "$id" "$parent"
    sha256sum < "$info" || die "cannot read Snapper metadata at $info"
    for item in "$entry"/*; do
      case ${item##*/} in
        snapshot|info.xml) ;;
        filelist-*.txt|filelist-*.txt.gz)
          [[ -f $item && ! -L $item ]] || die "unexpected Snapper entry $item"
          ;;
        *) die "unknown snapshot history entry at $item" ;;
      esac
    done
  done
  listed=$(btrfs subvolume list -o -- "$store") || die "cannot list snapshot subvolumes in $store"
  while IFS=' ' read -r _ listed_id _; do
    [[ $listed_id ]] || continue
    [[ $listed_id =~ ^[0-9]+$ && ${snapshots[$listed_id]:-} ]] ||
      die "unrecognized nested snapshot under $store"
    unset 'snapshots[$listed_id]'
  done <<< "$listed"
  ((${#snapshots[@]} == 0)) || die "incomplete snapshot inventory under $store"
)

reinstall_history_digest() {
  local inventory
  inventory=$(reinstall_history_listing "$1") || exit $?
  if [[ ! $inventory ]]; then
    printf '%s\n' -
  else
    reinstall_digest printf '%s\n' "$inventory"
  fi
}

reinstall_path_mount() {
  local path=$1 i prefix best='' length=-1
  for i in "${!M_PATH[@]}"; do
    [[ ${P_FS[${M_PART[i]}]} != swap ]] || continue
    prefix=${M_PATH[i]%/}
    if [[ ( $path == "$prefix" || $path == "$prefix"/* ) && ${#prefix} -gt $length ]]; then
      best=$i
      length=${#prefix}
    fi
  done
  [[ $best ]] || die "no mounted filesystem provides $path"
  printf '%s\n' "$best"
}

reinstall_mount_relative() {
  local j=$1 path=$2 prefix=${M_PATH[$1]%/}
  printf '%s%s\n' "$CLEANUP_TEMP" "${path#"$prefix"}"
}

# Inspect the pre-install root or a separate /etc or /var by its declared
# backing mount. Keep a proof outside the root before any source is deleted.
reinstall_snapper_proof() {
  local s=$1 name=${S_NAME[$1]} source=${S_SOURCE[$1]} store=${S_STORE[$1]} mount part
  local config=/etc/snapper/configs/$name owner=/var/lib/dotm-disk/config.$name file digest identity prior uuid
  local -a record=() parents=()
  local -A allowed=()
  part=${M_PART[source]}
  identity=$(printf '%s\t%s\t%s\t%s\t%s' "$HOST" "$name" "${VERIFIED_UUID[part]}" \
    "${REINSTALL_SUBVOL_ID[source]%% *}" "${REINSTALL_SUBVOL_ID[store]%% *}")
  mount=$(reinstall_path_mount "$config") || exit $?
  reinstall_old_mount "$mount"
  file=$(reinstall_mount_relative "$mount" "$config")
  snap_require_file "$file"
  [[ -f $file && $(stat -c %u -- "$file") == 0 ]] || die "unknown snapshot history for $name: missing trusted $config"
  awk -v mountpath="${M_PATH[source]}" '
    /^SUBVOLUME=/ { if ($0 == "SUBVOLUME=\"" mountpath "\"") source++; else bad=1 }
    /^FSTYPE=/ { if ($0 == "FSTYPE=\"btrfs\"") fs++; else bad=1 }
    END { exit bad || source != 1 || fs != 1 }' "$file" ||
    die "unknown snapshot history for $name: mismatched source in $config"
  digest=$(snap_digest "$file") || exit $?
  reinstall_close_inspection

  mount=$(reinstall_path_mount "$owner") || exit $?
  reinstall_old_mount "$mount"
  file=$(reinstall_mount_relative "$mount" "$owner")
  snap_require_file "$file"
  [[ -f $file && $(stat -c %u -- "$file") == 0 ]] || die "unknown snapshot history for $name: missing trusted $owner"
  mapfile -t record < "$file" || die "cannot read $owner"
  [[ ${record[0]-} == "$identity" && ( ${record[1]-} == "$digest" || ${record[2]-} == "$digest" ) ]] ||
    die "unknown snapshot history for $name: owner record and source or storage identity differ"
  prior=${file%/*}/history.$name
  uuid=${REINSTALL_SUBVOL_ID[source]%% *}
  allowed[$uuid]=1
  if [[ -e $prior || -L $prior ]]; then
    snap_require_file "$prior"
    [[ $(stat -c '%u:%a' -- "$prior") == 0:600 ]] || die "untrusted Snapper history record for $name"
    mapfile -t parents < "$prior" || die "cannot read Snapper history for $name"
    [[ ${parents[0]-} == "$identity" ]] || die "Snapper history record identity differs for $name"
    for uuid in "${parents[@]:1}"; do
      [[ $uuid =~ ^[[:xdigit:]]{8}(-[[:xdigit:]]{4}){3}-[[:xdigit:]]{12}$ ]] ||
        die "invalid prior Snapper source for $name"
      allowed[$uuid]=1
    done
  fi
  reinstall_close_inspection
  while IFS= read -r uuid; do
    [[ $uuid && ${allowed[$uuid]:-} ]] || die "unknown snapshot history for $name: snapshot parent $uuid"
  done <<< "${REINSTALL_HISTORY_PARENTS[store]}"
  REINSTALL_SNAP_OLD[s]=$identity
  REINSTALL_SNAP_HISTORY[s]=${REINSTALL_HISTORY[store]}
  REINSTALL_SNAP_PARENTS[s]="${!allowed[*]}"
}

# Check old ownership metadata before replacing its backing mount. Known
# nonempty stores are also verified against their old source and ownership below.
reinstall_check_old_configs() (
  local directory=$1 logical=$2 file name
  local -A declared=()
  for name in "${S_NAME[@]}"; do declared[$name]=1; done
  shopt -s nullglob dotglob
  if [[ $logical == /etc/snapper/configs ]]; then
    for file in "$directory"/*; do
      name=${file##*/}
      [[ ${declared[$name]:-} ]] || die "undeclared Snapper configuration at $logical/$name"
    done
  else
    for file in "$directory"/config.* "$directory"/history.*; do
      name=${file##*/}
      [[ ${declared[${name#*.}]:-} ]] || die "undeclared Snapper ownership record at $logical/$name"
    done
  fi
)

reinstall_check_old_snapper() {
  local s j logical mount directory has_retained_btrfs=0
  for j in "${!P_FS[@]}"; do
    if [[ ${P_FS[j]} == btrfs && ${REINSTALL_PART_ACTION[j]} == keep ]]; then has_retained_btrfs=1; break; fi
  done
  (( has_retained_btrfs )) || return 0
  [[ ${REINSTALL_DISK_ACTION[REINSTALL_SYSTEM_DISK]} == keep ]] || return 0
  for logical in /etc/snapper/configs /var/lib/dotm-disk; do
    mount=$(reinstall_path_mount "$logical") || exit $?
    [[ ${REINSTALL_MOUNT_ACTION[mount]} == rebuild ]] || continue
    if reinstall_mount_rebuilt "$mount"; then continue; fi
    reinstall_old_mount "$mount"
    directory=$(reinstall_mount_relative "$mount" "$logical")
    if [[ -e $directory || -L $directory ]]; then
      assert_safe_path "$directory"
      reinstall_check_old_configs "$directory" "$logical" || exit $?
    fi
    reinstall_close_inspection
  done
}

reinstall_check_snapper_proofs() {
  local mode=$1 s source store config owner old history parents
  reinstall_check_old_snapper
  for s in "${!S_NAME[@]}"; do
    store=${S_STORE[s]}
    history=${REINSTALL_HISTORY[store]:-}
    [[ $history ]] || continue
    if [[ $mode == collect ]]; then
      reinstall_snapper_proof "$s"
      continue
    fi
    [[ ${REINSTALL_SNAP_HISTORY[s]:-} == "$history" ]] ||
      die "snapshot history changed for ${S_NAME[s]} since the reviewed plan"
    source=${S_SOURCE[s]}
    config=$(reinstall_path_mount "/etc/snapper/configs/${S_NAME[s]}") || exit $?
    owner=$(reinstall_path_mount "/var/lib/dotm-disk/config.${S_NAME[s]}") || exit $?
    if reinstall_mount_rebuilt "$source" || reinstall_mount_rebuilt "$config" || reinstall_mount_rebuilt "$owner"; then
      # The authenticated plan already verified these original paths. After a
      # checkpoint their old content may no longer be reachable.
      continue
    fi
    old=${REINSTALL_SNAP_OLD[s]}
    parents=${REINSTALL_SNAP_PARENTS[s]}
    reinstall_snapper_proof "$s"
    [[ ${REINSTALL_SNAP_OLD[s]} == "$old" && ${REINSTALL_SNAP_PARENTS[s]} == "$parents" ]] ||
      die "Snapper ownership changed after preview for ${S_NAME[s]}"
  done
}

reinstall_old_mount() {
  local mount=$1 p=${M_PART[$1]} disk=${P_DISK[${M_PART[$1]}]}
  if [[ ! ${VERIFIED_PATH[p]:-} ]]; then
    compute_layout "$disk"
    if (( ! REINSTALL_RESUME )) && [[ ${REINSTALL_DISK_ACTION[disk]:-} != rebuild ]]; then
      if [[ $disk == "$REINSTALL_SYSTEM_DISK" ]]; then
        DISK_ERROR_HINT="To erase and rebuild the whole disk, re-run with --rebuild ${D_NAME[disk]}."
      else
        DISK_ERROR_HINT="To erase and rebuild this data disk, re-run with --format-data ${D_NAME[disk]}."
      fi
    fi
    verify_table "$disk"
    DISK_ERROR_HINT=''
  fi
  verify_filesystem "$p"
  reinstall_open_inspection "$mount"
}

reinstall_empty_dir() (
  local path=$1 allow_lost_found=$2 file item
  shopt -s nullglob dotglob
  for file in "$path"/*; do
    if [[ $allow_lost_found == 1 && ${file##*/} == lost+found && -d $file && ! -L $file ]]; then
      for item in "$file"/*; do return 1; done
    else
      return 1
    fi
  done
)

reinstall_check_home() (
  local path=$1 dir name owner account
  shopt -s nullglob dotglob
  for dir in "$path"/*; do
    name=${dir##*/}
    if [[ ${REINSTALL_HOME_OWNER[$name]+defined} ]]; then
      [[ -d $dir && ! -L $dir ]] || die "HOME identity conflict at /home/$name"
      owner=$(stat -c '%u:%g' -- "$dir") || die "cannot inspect HOME identity at /home/$name"
      [[ $owner == "${REINSTALL_HOME_OWNER[$name]}" ]] ||
        die "HOME identity conflict at /home/$name (found $owner, expected ${REINSTALL_HOME_OWNER[$name]})"
    elif [[ -d $dir && ! -L $dir && $name != .snapshots && $name != lost+found ]]; then
      owner=$(stat -c '%u:%g' -- "$dir") || die "cannot inspect HOME identity at /home/$name"
      for account in "${!REINSTALL_HOME_OWNER[@]}"; do
        [[ ${owner%%:*} != "${REINSTALL_HOME_OWNER[$account]%%:*}" ]] ||
          die "HOME identity conflict: /home/$name already uses the UID of $account ($owner)"
      done
    fi
  done
)

# A rebuilt filesystem only becomes available to inspection after readback.
reinstall_mount_rebuilt() {
  local j=$1 disk=${P_DISK[${M_PART[$1]}]} part=${M_PART[$1]} stage
  stage=${REINSTALL_STAGE_DISK[disk]:-${REINSTALL_STAGE_PART[part]:-}}
  stage=${stage:-${REINSTALL_STAGE_MOUNT[${REINSTALL_CANONICAL_MOUNT[j]}]:-}}
  [[ $stage && $stage -lt $REINSTALL_POSITION ]]
}

reinstall_mount_ready() {
  [[ ${REINSTALL_MOUNT_ACTION[$1]} == keep ]] || reinstall_mount_rebuilt "$1"
}

reinstall_check_sensitive() {
  local j=$1 path=$2 physical
  reinstall_mount_ready "$j" || return 0
  if [[ ${REINSTALL_MOUNT_ACTION[j]} == rebuild && $REINSTALL_COMPLETE == 1 ]]; then return 0; fi
  reinstall_open_inspection "$j"
  physical=$(reinstall_mount_relative "$j" "$path")
  if [[ -e $physical || -L $physical ]]; then
    if [[ $physical != "$CLEANUP_TEMP" ]]; then assert_safe_path "${physical%/*}"; fi
    local lost=0
    if [[ $physical == "$CLEANUP_TEMP" && ${P_FS[${M_PART[j]}]} == ext4 ]]; then lost=1; fi
    [[ -d $physical && ! -L $physical ]] && reinstall_empty_dir "$physical" "$lost" ||
      die "existing installer or package state at $path; select a different mount or rebuild its backing object"
  fi
  reinstall_close_inspection
}

reinstall_check_retained() {
  local j p path mount parent prefix lost=0 installed=0
  local -a sensitive=(/var/lib/pacman /var/lib/dotm /var/lib/dotm-login-shells)
  if (( REINSTALL_COMPLETE && REINSTALL_EMBEDDED_RETRY )); then installed=1; fi
  if (( ! installed )) && { [[ ${REINSTALL_MOUNT_ACTION[REINSTALL_ROOT]} == keep ]] ||
     { (( ! REINSTALL_COMPLETE )) && reinstall_mount_rebuilt "$REINSTALL_ROOT"; }; }; then
    p=${M_PART[REINSTALL_ROOT]}
    [[ ${P_FS[p]} != ext4 ]] || lost=1
    reinstall_open_inspection "$REINSTALL_ROOT"
    reinstall_empty_dir "$CLEANUP_TEMP" "$lost" ||
      die 'existing root / is nonempty; select the root for rebuilding'
    reinstall_close_inspection
  fi
  if (( ! installed )); then
    for path in "${sensitive[@]}"; do
      mount=$(reinstall_path_mount "$path") || exit $?
      reinstall_check_sensitive "$mount" "$path"
      for j in "${!M_PATH[@]}"; do
        [[ ${M_PATH[j]} == "$path/"* ]] || continue
        reinstall_check_sensitive "$j" "${M_PATH[j]}"
      done
    done
  fi
  for j in "${!M_PATH[@]}"; do
    [[ ${P_FS[${M_PART[j]}]} != swap ]] || continue
    path=${M_PATH[j]}
    if [[ $path == /home && ${REINSTALL_MOUNT_ACTION[j]} == keep && ${#REINSTALL_HOME_OWNER[@]} != 0 ]]; then
      reinstall_open_inspection "$j"
      reinstall_check_home "$CLEANUP_TEMP" || exit $?
      reinstall_close_inspection
    fi
    [[ $path != / ]] || continue
    parent=$(reinstall_path_mount "${path%/*}/") || exit $?
    reinstall_mount_ready "$parent" || continue
    if [[ ${REINSTALL_MOUNT_ACTION[parent]} == rebuild && $REINSTALL_COMPLETE == 1 ]]; then continue; fi
    reinstall_open_inspection "$parent"
    prefix=$(reinstall_mount_relative "$parent" "$path")
    if [[ -e $prefix || -L $prefix ]]; then
      assert_safe_path "$prefix"
      reinstall_empty_dir "$prefix" 0 || die "requested mount would hide existing data at $path"
    fi
    reinstall_close_inspection
  done
}

reinstall_state_dir() {
  local dir=$1
  assert_safe_path "$dir"
  [[ -d $dir && $(stat -c '%u:%a' -- "$dir") == 0:700 ]] ||
    die "reinstall state directory must be owned by root with mode 0700: $dir"
}

reinstall_state_read() {
  local path=$1
  [[ -f $path && ! -L $path && $(stat -c '%u:%a:%h' -- "$path") == 0:600:1 ]] ||
    die "invalid reinstall state file $path"
  cat -- "$path" || die "cannot read reinstall state $path"
}

reinstall_state_write() (
  local name=$1 value=$2 tmp
  umask 077
  tmp=$(mktemp -- "$REINSTALL_STATE/.state.XXXXXXXX") || die 'cannot stage reinstall state'
  trap 'rm -f -- "$tmp"' EXIT
  printf '%s\n' "$value" > "$tmp" && sync -f -- "$tmp" &&
    mv -fT -- "$tmp" "$REINSTALL_STATE/$name" && sync -f -- "$REINSTALL_STATE" ||
    die "cannot save reinstall state $name"
)

reinstall_selection() {
  printf '%s\n' "${REINSTALL_DISK_ACTION[@]}" "${REINSTALL_PART_ACTION[@]}" "${REINSTALL_MOUNT_ACTION[@]}"
}

reinstall_authorization() {
  local dir=$1 file i
  local -a files=(context layout selection approvals home-owners)
  for i in "${!D_NAME[@]}"; do files+=("device.$i"); done
  for i in "${!S_NAME[@]}"; do
    if [[ -e $dir/history.$i || -L $dir/history.$i ]]; then files+=("history.$i"); fi
  done
  for file in "${files[@]}"; do
    printf '%s ' "$file"
    reinstall_state_read "$dir/$file" | sha256sum || return 1
  done
}

reinstall_approvals() {
  local i
  for i in "${!D_NAME[@]}"; do
    printf '%s %s\n' "${REINSTALL_FORMAT_DATA[i]:-no}" "${REINSTALL_APPROVED_DISK[i]:-no}"
  done
}

reinstall_home_owners() {
  local account
  for account in "${!REINSTALL_HOME_OWNER[@]}"; do
    printf '%s=%s\n' "$account" "${REINSTALL_HOME_OWNER[$account]}"
  done
}

reinstall_checkpoint() {
  local dir=$1 data extra
  data=$(reinstall_state_read "$dir/checkpoint") || exit $?
  read -r REINSTALL_POSITION REINSTALL_EXPECTED REINSTALL_AUTHORIZATION extra <<< "$data"
  [[ $REINSTALL_POSITION =~ ^(0|[1-9][0-9]{0,8})$ && $REINSTALL_EXPECTED =~ ^[a-f0-9]{64}$ &&
    $REINSTALL_AUTHORIZATION =~ ^[a-f0-9]{64}$ && ! $extra ]] || die 'invalid reinstall checkpoint'
  [[ $(reinstall_digest reinstall_authorization "$dir") == "$REINSTALL_AUTHORIZATION" ]] ||
    die 'reinstall authorization record changed since the checkpoint'
}

reinstall_load_state() {
  local selections approvals accounts i value pending authorized confirmed extra
  reinstall_state_dir "$REINSTALL_STATE"
  exec {REINSTALL_STATE_LOCK}< "$REINSTALL_STATE" || die 'cannot open reinstall state'
  flock -n -x "$REINSTALL_STATE_LOCK" || die 'this reinstall state is already in use'
  [[ $(reinstall_state_read "$REINSTALL_STATE/context") == "$REINSTALL_CONTEXT" ]] ||
    die 'reinstall state belongs to another layout, binding or protected medium'
  reinstall_checkpoint "$REINSTALL_STATE"
  if [[ -e $REINSTALL_STATE/complete || -L $REINSTALL_STATE/complete ]]; then
    [[ $(reinstall_state_read "$REINSTALL_STATE/complete") == "$REINSTALL_EXPECTED $REINSTALL_AUTHORIZATION" ]] ||
      die 'reinstall completion record does not match its authorization and checkpoint'
    REINSTALL_COMPLETE=1
  fi
  selections=$(reinstall_state_read "$REINSTALL_STATE/selection") || exit $?
  local -a values=()
  mapfile -t values <<< "$selections"
  for value in "${values[@]}"; do [[ $value == keep || $value == rebuild ]] || die 'invalid recorded reinstall selection'; done
  i=${#D_NAME[@]}
  REINSTALL_DISK_ACTION=("${values[@]:0:i}")
  REINSTALL_PART_ACTION=("${values[@]:i:${#P_DISK[@]}}")
  i=$((i + ${#P_DISK[@]}))
  REINSTALL_MOUNT_ACTION=("${values[@]:i:${#M_PATH[@]}}")
  (( ${#values[@]} == i + ${#M_PATH[@]} )) || die 'incomplete recorded reinstall selection'
  for i in "${!D_NAME[@]}"; do
    [[ $(reinstall_state_read "$REINSTALL_STATE/device.$i") == "${REINSTALL_DISK_ID[i]}" ]] ||
      die "disk identity changed for ${D_NAME[i]} since the original authorization"
  done
  approvals=$(reinstall_state_read "$REINSTALL_STATE/approvals") || exit $?
  mapfile -t values <<< "$approvals"
  (( ${#values[@]} == ${#D_NAME[@]} )) || die 'incomplete reinstall approvals'
  for i in "${!D_NAME[@]}"; do
    read -r authorized confirmed extra <<< "${values[i]}"
    [[ ( $authorized == yes || $authorized == no ) && ( $confirmed == yes || $confirmed == no ) && ! $extra ]] ||
      die 'invalid reinstall approvals'
    REINSTALL_FORMAT_DATA[i]=$authorized
    REINSTALL_APPROVED_DISK[i]=$confirmed
  done
  accounts=$(reinstall_state_read "$REINSTALL_STATE/home-owners") || exit $?
  if [[ $accounts ]]; then
    while IFS= read -r value; do reinstall_home_owner "$value"; done <<< "$accounts"
  fi
  if [[ -e $REINSTALL_STATE/pending || -L $REINSTALL_STATE/pending ]]; then
    pending=$(reinstall_state_read "$REINSTALL_STATE/pending") || exit $?
    read -r i value <<< "$pending"
    [[ $i =~ ^(0|[1-9][0-9]{0,8})$ ]] || die 'invalid pending reinstall operation'
    (( i < REINSTALL_POSITION )) ||
      die "interrupted operation $value has no verified checkpoint; inspect its disk before choosing a new plan"
  fi
  for i in "${!S_NAME[@]}"; do
    if [[ -e $REINSTALL_STATE/history.$i || -L $REINSTALL_STATE/history.$i ]]; then
      value=$(reinstall_state_read "$REINSTALL_STATE/history.$i") || exit $?
      local -a proof=()
      mapfile -t proof <<< "$value"
      (( ${#proof[@]} == 3 )) || die 'invalid saved Snapper proof'
      REINSTALL_SNAP_OLD[i]=${proof[0]}
      REINSTALL_SNAP_HISTORY[i]=${proof[1]}
      REINSTALL_SNAP_PARENTS[i]=${proof[2]}
    fi
  done
}

reinstall_print_plan() {
  local disk p j target action code line title first=1
  title="=== Final reinstall plan for $HOST ==="
  printf '\n%s\n%s\n' \
    "$(_disk_paint 1 '1' "$title")" \
    "$(_disk_paint 1 '2' "${title//?/-}")"
  for disk in "${!D_NAME[@]}"; do
    if (( ! first )); then printf '\n'; fi
    first=0
    action=${REINSTALL_DISK_ACTION[disk]}
    if [[ $action == rebuild ]]; then code='1;33'; else code='32'; fi
    printf '  %s\n' "$(_disk_paint 1 "$code" "$action ${D_NAME[disk]} (${DEVICE_PATH[disk]})")"
    for p in "${!P_DISK[@]}"; do
      [[ ${P_DISK[p]} == "$disk" ]] || continue
      action=${REINSTALL_PART_ACTION[p]}
      if [[ $action == rebuild ]]; then code='33'; else code='2'; fi
      printf -v line '%s partition %s as %s, UUID %s' "$action" "${P_NAME[p]}" "${P_FS[p]}" "${VERIFIED_UUID[p]:-(new)}"
      printf '    %s\n' "$(_disk_paint 1 "$code" "$line")"
      for j in "${!M_PART[@]}"; do
        [[ ${M_PART[j]} == "$p" ]] || continue
        target=${M_PATH[j]}
        action=${REINSTALL_MOUNT_ACTION[j]}
        if [[ $action == rebuild ]]; then code='33'; else code='2'; fi
        if [[ -n ${M_SUBVOL[j]} ]]; then
          printf -v line '%s %s %s' "$action" "${M_SUBVOL[j]}" "$target"
        else
          printf -v line '%s %s' "$action" "$target"
        fi
        printf '      %s\n' "$(_disk_paint 1 "$code" "$line")"
      done
    done
  done
  if [[ ${REINSTALL_MOUNT_ACTION[REINSTALL_ROOT]} == rebuild ]]; then
    for target in "${M_PATH[@]}"; do [[ $target != /home ]] || return 0; done
    printf '  %s\n' "$(_disk_paint 1 '33' '[!] /home is inside the root filesystem. Rebuilding root will erase its data.')"
  fi
}

# The embedded installer supplies its published script and can retain locks
# until all target mounts have been removed. Standalone disk_main passes neither.
reinstall_install_plan() {
  local script=$1 retry=$2
  shift 2
  reinstall_plan_for "$script" "$retry" "$@"
}

reinstall_plan() {
  reinstall_plan_for "" 0 "$@"
}

reinstall_initialize() {
  local retry=$1 i j key
  shift
  declare -ga DEVICE_BINDING=() DEVICE_INPUT=() DEVICE_PATH=() DEVICE_NUMBER=() DEVICE_SYS=()
  declare -ga PART_PATH=() PART_NUMBER=() PART_START=() PART_SECTORS=()
  declare -ga EXPECTED_TYPE=() EXPECTED_START=() EXPECTED_SECTORS=() VERIFIED_PATH=() VERIFIED_NUMBER=() VERIFIED_UUID=()
  declare -ga REINSTALL_FORMAT_DATA=() REINSTALL_APPROVED_DISK=() REINSTALL_PROTECT=() REINSTALL_BLANK=() REINSTALL_DISK_ID=() REINSTALL_DISK_EVIDENCE=() REINSTALL_TABLE_EVIDENCE=()
  declare -ga REINSTALL_DISK_CHOICE=() REINSTALL_PART_CHOICE=() REINSTALL_MOUNT_CHOICE=() REINSTALL_CANONICAL_MOUNT=()
  declare -ga REINSTALL_DISK_ACTION=() REINSTALL_PART_ACTION=() REINSTALL_MOUNT_ACTION=() REINSTALL_STEPS=()
  declare -ga REINSTALL_STAGE_DISK=() REINSTALL_STAGE_PART=() REINSTALL_STAGE_MOUNT=() REINSTALL_LOCK=()
  declare -ga REINSTALL_SUBVOL_ID=() REINSTALL_HISTORY=() REINSTALL_HISTORY_PARENTS=() REINSTALL_SNAP_OLD=() REINSTALL_SNAP_HISTORY=() REINSTALL_SNAP_PARENTS=()
  declare -gA REINSTALL_HOME_OWNER=()
  declare -A canonical=()
  declare -g REINSTALL_ROOT='' REINSTALL_SYSTEM_DISK REINSTALL_EXPECTED='' REINSTALL_CONTEXT='' REINSTALL_AUTHORIZATION='' REINSTALL_COMPLETE=0
  declare -g REINSTALL_STATE='' REINSTALL_SCRIPT='' REINSTALL_PREVIEW=0 REINSTALL_PRESERVE=0 REINSTALL_RESUME=0 REINSTALL_POSITION=0
  declare -g REINSTALL_CONFIRMED=0 PROVISION_STEP='' PROVISION_DONE=''
  declare -g REINSTALL_EMBEDDED_RETRY=$retry REINSTALL_HOLD_LOCKS=0
  for j in "${!M_PATH[@]}"; do
    if [[ ${M_PATH[j]} == / ]]; then
      [[ ! $REINSTALL_ROOT ]] || die 'reinstall requires exactly one root mount'
      REINSTALL_ROOT=$j
    fi
    key=${M_PART[j]}/${M_SUBVOL[j]}
    if [[ ! ${M_SUBVOL[j]} || ! ${canonical[$key]:-} ]]; then canonical[$key]=$j; fi
    REINSTALL_CANONICAL_MOUNT[j]=${canonical[$key]}
  done
  [[ $REINSTALL_ROOT ]] || die 'reinstall requires exactly one root mount'
  i=${M_PART[REINSTALL_ROOT]}
  REINSTALL_SYSTEM_DISK=${P_DISK[i]}
  case ${P_FS[i]} in
    btrfs|xfs|ext4) ;;
    *) die 'reinstall requires a root filesystem of type Btrfs, XFS or ext4' ;;
  esac
  [[ ,${M_OPTS[REINSTALL_ROOT]}, != *,ro,* ]] || die 'reinstall requires a writable root filesystem'
  reinstall_parse "$@"
}

# A generated installer can show the exact D2 selection rules without mounting
# filesystems, contacting the network, or requesting erase authorization.
reinstall_preview_choices() {
  local directory=$1 disk path blank
  local -a pending=()
  shift
  reinstall_initialize 0 --plan "$@"
  for disk in "${!D_NAME[@]}"; do
    REINSTALL_BLANK[disk]=0
    pending[disk]=none
    if [[ $disk == "$REINSTALL_SYSTEM_DISK" ]]; then
      path=${DEVICE_BINDING[disk]:-${D_DEVICE[disk]}}
      if blank=$(reinstall_preview_blank "$disk" "$path" 2>/dev/null); then
        REINSTALL_BLANK[disk]=$blank
      else
        pending[disk]=system
      fi
    elif (( ! REINSTALL_PRESERVE )) && [[ ! ${REINSTALL_FORMAT_DATA[disk]:-} ]]; then
      pending[disk]=data
    fi
  done
  reinstall_choices
  reinstall_validate_choices 1
  reinstall_selection > "$directory/preview-default" || return
  printf '%s\n' "${pending[@]}" > "$directory/preview-pending" || return
  for disk in "${!D_NAME[@]}"; do
    case ${pending[disk]} in
      system) REINSTALL_BLANK[disk]=1 ;;
      data) REINSTALL_FORMAT_DATA[disk]=yes ;;
    esac
  done
  reinstall_choices
  reinstall_validate_choices
  reinstall_selection > "$directory/preview-alternate"
}

reinstall_preview_blank() {
  local disk=$1 device=$2
  resolve_disk "$device" || return 1
  DEVICE_PATH[disk]=$LIVE_DISK
  read_partitions "$SYS_DISK" || return 1
  DISK_PARTITIONS=$(partition_state "$disk") || return 1
  reinstall_disk_blank "$disk" || return 1
  printf '%s\n' "${REINSTALL_BLANK[disk]}"
}

reinstall_disk_blank() {
  local disk=$1 signatures usage_lines usage type line
  local has_pmbr=0 has_gpt=0 has_other_pt=0 pmbr_only=0 saw_label=0 ee_count=0
  REINSTALL_BLANK[disk]=0
  [[ ! ${PART_PATH[*]} ]] || return 0
  signatures=$(signature_types "${DEVICE_PATH[disk]}") || return 1
  if [[ ! $signatures && ! $DISK_PARTITIONS ]]; then
    REINSTALL_BLANK[disk]=1
    return 0
  fi
  # A disk carrying only an empty partition table (and no filesystem, RAID,
  # crypto, or other signatures) is treated as blank. Require a readable sfdisk
  # dump so a wiped primary GPT with an intact backup GPT is not treated as blank.
  [[ $DISK_PARTITIONS ]] || return 0
  usage_lines=$(wipefs --noheadings --output USAGE,TYPE -- "${DEVICE_PATH[disk]}") || return 1
  [[ $usage_lines ]] || return 0
  while read -r usage type; do
    [[ $usage || $type ]] || continue
    [[ $usage == partition-table ]] || return 0
    case $type in
      PMBR) has_pmbr=1 ;;
      gpt) has_gpt=1 ;;
      *) has_other_pt=1 ;;
    esac
  done <<< "$usage_lines"
  # A lone PMBR (no GPT header and no other table) exposes one synthetic
  # type=ee entry in sfdisk --dump. Any other table must have zero entries.
  if (( has_pmbr && ! has_gpt && ! has_other_pt )); then
    pmbr_only=1
  fi
  while IFS= read -r line; do
    [[ $line ]] || continue
    if [[ $line =~ ^label:[[:space:]] ]]; then
      saw_label=1
      continue
    fi
    if [[ $line =~ ^[a-z-]+:[[:space:]] ]]; then
      continue
    fi
    if (( pmbr_only && ee_count == 0 )) && [[ $line =~ (^|,[[:space:]])type=[eE][eE]([[:space:]]*,|$) ]]; then
      ee_count=1
      continue
    fi
    return 0
  done <<< "$DISK_PARTITIONS"
  (( saw_label )) || return 0
  REINSTALL_BLANK[disk]=1
}

reinstall_plan_for() {
  local script=$1 retry=$2
  shift 2
  local disk j i key parent node part
  local LC_ALL=C.UTF-8
  export LC_ALL
  reinstall_initialize "$retry" "$@"
  if [[ $script ]]; then REINSTALL_HOLD_LOCKS=1; fi
  (( EUID == 0 )) || die 'reinstall requires root to inspect block devices'
  need_tools lsblk realpath stat blockdev blkid sfdisk wipefs readlink flock sleep awk sha256sum \
    mount umount mkdir rmdir mktemp chmod chown cat mv rm sync || die 'reinstall dependencies are missing'
  for i in "${!P_FS[@]}"; do
    if [[ ${P_FS[i]} == btrfs ]]; then
      need_tools btrfs || die 'cannot inspect Btrfs filesystems'
      kernel_supports_btrfs || die 'cannot verify Btrfs kernel support'
      break
    fi
  done
  script=${script:-${BASH_SOURCE[0]}}
  if [[ -f $script ]]; then
    REINSTALL_SCRIPT=$(realpath -e -- "$script") || die 'cannot resolve script media'
    REINSTALL_PROTECT+=("$REINSTALL_SCRIPT")
  fi
  if [[ $REINSTALL_STATE ]]; then
    parent=${REINSTALL_STATE%/*}
    assert_safe_path "$REINSTALL_STATE"
    if (( REINSTALL_HOLD_LOCKS )); then parent=${parent%/*}; fi
    [[ -d ${parent:-/} ]] || die 'reinstall state parent must exist'
    if (( ! REINSTALL_RESUME )); then
      [[ ! -e $REINSTALL_STATE ]] || die 'reinstall state already exists; use --resume with the same installation'
    fi
    REINSTALL_PROTECT+=("${parent:-/}")
  fi
  choose_disks ''
  REINSTALL_CONTEXT=$(reinstall_digest reinstall_context)
  for disk in "${!D_NAME[@]}"; do
    reinstall_probe "$disk"
    REINSTALL_DISK_ID[disk]=$DISK_IDENTITY
    reinstall_disk_blank "$disk" || die 'cannot identify existing disk signatures'
    local status_tag lsblk_out sig_line
    local -a sig_lines=()
    if (( REINSTALL_BLANK[disk] )); then
      status_tag=$(_disk_paint 1 '32' '[blank]')
    else
      status_tag=$(_disk_paint 1 '33' '[existing]')
    fi
    if [[ ${DEVICE_INPUT[disk]} == "${DEVICE_PATH[disk]}" ]]; then
      printf '\n%s %s\n' "$(_disk_paint 1 '1' "Disk ${D_NAME[disk]} (${DEVICE_PATH[disk]})")" "$status_tag"
    else
      printf '\n%s %s\n' "$(_disk_paint 1 '1' "Disk ${D_NAME[disk]} (${DEVICE_INPUT[disk]} -> ${DEVICE_PATH[disk]})")" "$status_tag"
    fi
    lsblk_out=$(lsblk -o PATH,SIZE,TYPE,RO,MODEL,SERIAL,FSTYPE,PARTLABEL,MOUNTPOINTS -- "${DEVICE_PATH[disk]}") ||
      die 'cannot list selected disk'
    while IFS= read -r sig_line; do
      printf '  %s\n' "$sig_line"
    done <<< "$lsblk_out"
    sig_lines=()
    while IFS= read -r sig_line; do
      [[ $sig_line && $sig_line != "disk ${DEVICE_PATH[disk]}" ]] || continue
      sig_lines+=("$sig_line")
    done <<< "$DISK_SIGNATURES"
    if (( ${#sig_lines[@]} == 0 )); then
      printf '  %s\n' "$(_disk_paint 1 '2' 'Signatures: none')"
    else
      printf '  %s\n' "$(_disk_paint 1 '2' 'Signatures:')"
      for sig_line in "${sig_lines[@]}"; do
        printf '    %s\n' "$sig_line"
      done
    fi
  done
  if (( REINSTALL_RESUME )); then
    reinstall_load_state
  else
    reinstall_data_choices
    reinstall_choices
  fi
  reinstall_validate_choices
  reinstall_step_list
  (( REINSTALL_POSITION <= ${#REINSTALL_STEPS[@]} )) || die 'checkpoint exceeds the recorded reinstall operations'
  (( ! REINSTALL_COMPLETE || REINSTALL_POSITION == ${#REINSTALL_STEPS[@]} )) ||
    die 'reinstall completion record is ahead of the verified operations'
  reinstall_inventory
  reinstall_check_retained
  if (( REINSTALL_RESUME )); then
    reinstall_check_snapper_proofs compare
    reinstall_inventory
    [[ $(reinstall_digest reinstall_fingerprint) == "$REINSTALL_EXPECTED" ]] ||
      die 'devices or preserved objects changed since the last reinstall checkpoint'
  else
    reinstall_check_snapper_proofs collect
    # The old-root proof may open a filesystem on a disk selected for a
    # whole-disk rebuild. Refresh the inventory before saving the fingerprint.
    reinstall_inventory
    REINSTALL_EXPECTED=$(reinstall_digest reinstall_fingerprint)
  fi
  for ((i = REINSTALL_POSITION; i < ${#REINSTALL_STEPS[@]}; i++)); do
    read -r key j <<< "${REINSTALL_STEPS[i]}"
    case $key in
      disk)
        check_formatters "$j"
        read_partitions "${DEVICE_SYS[j]}" || die "cannot inspect old partitions on ${D_NAME[j]}"
        for node in "${PART_PATH[@]}"; do
          [[ $(blockdev --getro "$node") == 0 ]] || die "partition is read-only or unreadable: $node"
        done
        compute_layout "$j"
        local sfdisk_check
        if ! sfdisk_check=$(sfdisk --no-act --lock=no --wipe=always --wipe-partitions=always -- "${DEVICE_PATH[j]}" <<< "$SFDISK_INPUT" 2>&1); then
          [[ -z $sfdisk_check ]] || printf '%s\n' "$sfdisk_check" >&2
          die "sfdisk rejected the proposed table for ${D_NAME[j]}"
        fi
        ;;
      partition|subvolume)
        part=$j
        if [[ $key == subvolume ]]; then part=${M_PART[j]}; fi
        [[ $(blockdev --getro "${VERIFIED_PATH[part]}") == 0 ]] ||
          die "partition is read-only or unreadable: ${VERIFIED_PATH[part]}"
        if [[ $key == partition ]]; then
          need_tools "$(fs_tool "${P_FS[j]}")" || die "cannot format ${P_NAME[j]}"
        fi
        ;;
    esac
  done
  reinstall_print_plan
}

reinstall_confirm() {
  local i key j disk tty response expected
  local -A writes=()
  (( ! REINSTALL_PREVIEW )) || die 'a read-only reinstall plan cannot be applied'
  for ((i = REINSTALL_POSITION; i < ${#REINSTALL_STEPS[@]}; i++)); do
    read -r key j <<< "${REINSTALL_STEPS[i]}"
    case $key in
      disk) disk=$j ;;
      partition) disk=${P_DISK[j]} ;;
      subvolume) disk=${P_DISK[${M_PART[j]}]} ;;
    esac
    writes[$disk]=1
  done
  if (( ! REINSTALL_RESUME && ${#writes[@]} )); then
    exec {tty}<> /dev/tty || die 'reinstall requires a controlling terminal'
    [[ -t $tty ]] || die 'reinstall requires a controlling terminal'
    for disk in "${!D_NAME[@]}"; do
      [[ ${writes[$disk]:-} ]] || continue
      expected="ERASE $HOST/${D_NAME[disk]} ${DEVICE_PATH[disk]}"
      printf '\n%s\nType exactly: %s\n> ' \
        "$(_disk_paint "$tty" '1;31' "! WARNING: Selected data on ${D_NAME[disk]} (${DEVICE_PATH[disk]}) will be permanently erased.")" \
        "$expected" >&"$tty"
      IFS= read -r -u "$tty" response && [[ $response == "$expected" ]] || die 'reinstall cancelled'
      REINSTALL_APPROVED_DISK[disk]=yes
    done
    exec {tty}>&-
  fi
  # Take all disk locks in a consistent order for this host and avoid waiting
  # indefinitely on a concurrent installation with another host's ordering.
  for disk in "${!D_NAME[@]}"; do
    exec {i}< "${DEVICE_PATH[disk]}" || die "cannot open ${DEVICE_PATH[disk]} for locking"
    flock -n -x "$i" || die "cannot lock ${DEVICE_PATH[disk]}"
    [[ $(device_number "/proc/$$/fd/$i") == "${DEVICE_NUMBER[disk]}" ]] || die 'locked disk changed'
    REINSTALL_LOCK[disk]=$i
  done
  reinstall_inventory
  [[ $(reinstall_digest reinstall_fingerprint) == "$REINSTALL_EXPECTED" ]] || die 'disk or preserved objects changed after preview'
  [[ $(reinstall_digest reinstall_context) == "$REINSTALL_CONTEXT" ]] || die 'protected installation media changed after preview'
  reinstall_check_retained
  reinstall_check_snapper_proofs compare
  reinstall_inventory
  [[ $(reinstall_digest reinstall_fingerprint) == "$REINSTALL_EXPECTED" ]] || die 'disk changed during locked inspection'
  if (( REINSTALL_RESUME )); then
    [[ $(reinstall_digest reinstall_authorization "$REINSTALL_STATE") == "$REINSTALL_AUTHORIZATION" ]] ||
      die 'reinstall authorization record changed since the checkpoint'
  else
    (umask 077; mkdir -- "$REINSTALL_STATE") || die 'cannot create private reinstall state'
    exec {REINSTALL_STATE_LOCK}< "$REINSTALL_STATE" || die 'cannot open created reinstall state'
    flock -n -x "$REINSTALL_STATE_LOCK" || die 'cannot lock created reinstall state'
    reinstall_state_write context "$REINSTALL_CONTEXT" || exit $?
    reinstall_state_write layout "$(reinstall_digest reinstall_layout_context)" || exit $?
    reinstall_state_write selection "$(reinstall_selection)" || exit $?
    reinstall_state_write approvals "$(reinstall_approvals)" || exit $?
    reinstall_state_write home-owners "$(reinstall_home_owners)" || exit $?
    for disk in "${!D_NAME[@]}"; do
      reinstall_state_write "device.$disk" "${REINSTALL_DISK_ID[disk]}" || exit $?
    done
    for i in "${!REINSTALL_SNAP_OLD[@]}"; do
      reinstall_state_write "history.$i" "${REINSTALL_SNAP_OLD[i]}"$'\n'"${REINSTALL_SNAP_HISTORY[i]}"$'\n'"${REINSTALL_SNAP_PARENTS[i]}" ||
        exit $?
    done
    REINSTALL_AUTHORIZATION=$(reinstall_digest reinstall_authorization "$REINSTALL_STATE")
    reinstall_state_write checkpoint "0 $REINSTALL_EXPECTED $REINSTALL_AUTHORIZATION" || exit $?
  fi
  REINSTALL_CONFIRMED=1
}

reinstall_clear_history() (
  local path=$1 entry
  reinstall_history_digest "$path" > /dev/null || exit $?
  shopt -s nullglob dotglob
  for entry in "$path"/*; do
    btrfs subvolume delete -- "$entry/snapshot" || die "cannot remove selected snapshot $entry"
  done
)

reinstall_create_subvolume() {
  local mount=$1 path=$2
  btrfs subvolume create -- "$path" || die "cannot create $path"
  if [[ ${M_STORE[mount]} == 1 ]]; then
    chown 0:0 -- "$path" && chmod 0700 -- "$path" || die "cannot protect snapshot storage $path"
  fi
}

reinstall_write_guard() {
  local disk=$1 evidence
  reinstall_probe "$disk"
  [[ $DISK_IDENTITY == "${REINSTALL_DISK_ID[disk]}" &&
    $(device_number "/proc/$$/fd/${REINSTALL_LOCK[disk]}") == "${DEVICE_NUMBER[disk]}" ]] ||
    die "locked disk identity changed for ${D_NAME[disk]}"
  evidence=$(reinstall_digest printf '%s\n' "$DISK_PARTITIONS" "$DISK_SIGNATURES")
  [[ $evidence == "${REINSTALL_DISK_EVIDENCE[disk]}" ]] ||
    die "partition state changed on ${D_NAME[disk]} before writing"
}

reinstall_apply_step() {
  local kind=$1 i=$2 disk path j seen
  case $kind in
    disk)
      disk=$i
      # Retain the mounted-media, disk sequence and partition checks of
      # standalone provision while all selected devices remain locked.
      local DISK_LOCK=${REINSTALL_LOCK[disk]} CONFIRMED_IDENTITY=${REINSTALL_DISK_ID[disk]} CONFIRMED_PARTITIONS
      reinstall_write_guard "$disk"
      CONFIRMED_PARTITIONS=$DISK_PARTITIONS
      compute_layout "$disk"
      provision_apply_confirmed "$disk"
      ;;
    partition)
      path=${VERIFIED_PATH[i]}
      PROVISION_STEP="format partition $path"
      reinstall_write_guard "${P_DISK[i]}"
      wipefs --all --lock=no -- "$path" || die "cannot clear signatures on $path"
      make_filesystem "$i" || die "cannot format $path"
      verify_filesystem "$i"
      if [[ ${P_FS[i]} == btrfs ]]; then
        reinstall_open_partition "$i" / rw
        for j in "${!M_PART[@]}"; do
          [[ ${M_PART[j]} == "$i" && ${REINSTALL_CANONICAL_MOUNT[j]} == "$j" ]] || continue
          reinstall_create_subvolume "$j" "$CLEANUP_TEMP/${M_SUBVOL[j]}"
        done
        reinstall_close_inspection
      fi
      record_provision_step
      ;;
    subvolume)
      disk=${M_PART[i]}
      PROVISION_STEP="replace subvolume ${M_SUBVOL[i]} on ${VERIFIED_PATH[disk]}"
      reinstall_write_guard "${P_DISK[disk]}"
      reinstall_open_partition "$disk" / rw
      path=$CLEANUP_TEMP/${M_SUBVOL[i]}
      seen=$(reinstall_subvolume_identity "$path") || exit $?
      [[ $seen == "${REINSTALL_SUBVOL_ID[i]}" ]] || die "selected subvolume changed at $path"
      if [[ ${M_STORE[i]} == 1 ]]; then reinstall_clear_history "$path" || exit $?; fi
      btrfs subvolume delete -- "$path" || die "cannot remove selected subvolume $path"
      reinstall_create_subvolume "$i" "$path"
      reinstall_close_inspection
      record_provision_step
      ;;
  esac
}

reinstall_verify_step() {
  local kind=$1 i=$2 disk part p j
  local -a before_disk=("${REINSTALL_DISK_EVIDENCE[@]}") before_table=("${REINSTALL_TABLE_EVIDENCE[@]}")
  local -a before_uuid=() before_subvol=() before_history=()
  for p in "${!VERIFIED_UUID[@]}"; do before_uuid[p]=${VERIFIED_UUID[p]}; done
  for j in "${!REINSTALL_SUBVOL_ID[@]}"; do before_subvol[j]=${REINSTALL_SUBVOL_ID[j]}; done
  for j in "${!REINSTALL_HISTORY[@]}"; do before_history[j]=${REINSTALL_HISTORY[j]}; done
  case $kind in
    disk) disk=$i ;;
    partition) disk=${P_DISK[i]} ;;
    subvolume) disk=${P_DISK[${M_PART[i]}]} ;;
  esac
  reinstall_apply_step "$kind" "$i"
  REINSTALL_POSITION=$((REINSTALL_POSITION + 1))
  reinstall_inventory
  for p in "${!D_NAME[@]}"; do
    if [[ $p != "$disk" || $kind == subvolume ]]; then
      [[ ${before_disk[p]} == "${REINSTALL_DISK_EVIDENCE[p]}" ]] || die "unexpected change on ${D_NAME[p]}"
    fi
    if [[ $p != "$disk" || $kind != disk ]]; then
      [[ ${before_table[p]} == "${REINSTALL_TABLE_EVIDENCE[p]}" ]] || die "partition table changed on ${D_NAME[p]}"
    fi
  done
  for p in "${!P_DISK[@]}"; do
    [[ $kind != disk || ${P_DISK[p]} != "$i" ]] || continue
    if [[ $kind == partition && $p == "$i" ]]; then
      [[ ${before_uuid[p]} != "${VERIFIED_UUID[p]}" ]] || die "format did not replace the filesystem UUID on ${VERIFIED_PATH[p]}"
    else
      [[ ${before_uuid[p]-} == "${VERIFIED_UUID[p]-}" ]] || die "unexpected filesystem UUID change for ${P_NAME[p]}"
    fi
  done
  for j in "${!M_PART[@]}"; do
    part=${M_PART[j]}
    [[ $kind != disk || ${P_DISK[part]} != "$i" ]] || continue
    [[ $kind != partition || $part != "$i" ]] || continue
    if [[ $kind == subvolume && ${REINSTALL_CANONICAL_MOUNT[j]} == "$i" ]]; then
      [[ ${before_subvol[j]} != "${REINSTALL_SUBVOL_ID[j]}" && ${REINSTALL_HISTORY[j]:--} == - ]] ||
        die "subvolume replacement was not verified for ${M_SUBVOL[j]}"
    else
      [[ ${before_subvol[j]-} == "${REINSTALL_SUBVOL_ID[j]-}" &&
        ${before_history[j]-} == "${REINSTALL_HISTORY[j]-}" ]] ||
        die "unexpected identity change for ${M_PATH[j]}"
    fi
  done
  REINSTALL_EXPECTED=$(reinstall_digest reinstall_fingerprint)
  reinstall_state_write checkpoint "$REINSTALL_POSITION $REINSTALL_EXPECTED $REINSTALL_AUTHORIZATION" || exit $?
}

reinstall_write_grants() {
  local s name source store part old new old_host old_name old_fs old_source old_store
  for s in "${!REINSTALL_SNAP_OLD[@]}"; do
    source=${S_SOURCE[s]}
    store=${S_STORE[s]}
    [[ ${REINSTALL_MOUNT_ACTION[store]} == keep ]] || continue
    part=${M_PART[source]}
    name=${S_NAME[s]}
    old=${REINSTALL_SNAP_OLD[s]}
    IFS=$'\t' read -r old_host old_name old_fs old_source old_store <<< "$old"
    [[ $old_host == "$HOST" && $old_name == "$name" && $old_fs == "${VERIFIED_UUID[part]}" &&
      $old_store == "${REINSTALL_SUBVOL_ID[store]%% *}" &&
      ${REINSTALL_SNAP_HISTORY[s]} == "${REINSTALL_HISTORY[store]}" ]] ||
      die "preserved snapshot identity changed for $name"
    if [[ ${REINSTALL_MOUNT_ACTION[source]} == keep ]]; then
      [[ $old_source == "${REINSTALL_SUBVOL_ID[source]%% *}" ]] || die "preserved snapshot source changed for $name"
    fi
    new=$(printf '%s\t%s\t%s\t%s\t%s' "$HOST" "$name" "$old_fs" "${REINSTALL_SUBVOL_ID[source]%% *}" "$old_store")
    reinstall_state_write "snapper.$name" "$old"$'\n'"$new"$'\n'"${REINSTALL_HISTORY[store]}"$'\n'"${REINSTALL_SNAP_PARENTS[s]}" ||
      exit $?
  done
}

reinstall_apply() {
  local kind i p root part lock lost=0
  (( REINSTALL_CONFIRMED )) || die 'reinstall plan was not confirmed'
  while (( REINSTALL_POSITION < ${#REINSTALL_STEPS[@]} )); do
    reinstall_inventory
    [[ $(reinstall_digest reinstall_fingerprint) == "$REINSTALL_EXPECTED" ]] || die 'disk or preserved object changed before reinstall operation'
    [[ $(reinstall_digest reinstall_context) == "$REINSTALL_CONTEXT" ]] || die 'protected media changed before reinstall operation'
    [[ $(reinstall_digest reinstall_authorization "$REINSTALL_STATE") == "$REINSTALL_AUTHORIZATION" ]] ||
      die 'reinstall authorization record changed since the checkpoint'
    reinstall_check_retained
    reinstall_check_snapper_proofs compare
    reinstall_inventory
    [[ $(reinstall_digest reinstall_fingerprint) == "$REINSTALL_EXPECTED" ]] || die 'disk changed during locked inspection'
    read -r kind i <<< "${REINSTALL_STEPS[REINSTALL_POSITION]}"
    reinstall_state_write pending "$REINSTALL_POSITION $kind $i" || exit $?
    reinstall_verify_step "$kind" "$i"
  done
  if (( ! REINSTALL_COMPLETE )); then
    p=${M_PART[REINSTALL_ROOT]}
    [[ ${P_FS[p]} != ext4 ]] || lost=1
    reinstall_open_inspection "$REINSTALL_ROOT"
    reinstall_empty_dir "$CLEANUP_TEMP" "$lost" || die 'the selected root / is not clean after reinstall'
    reinstall_close_inspection
    reinstall_write_grants
    reinstall_state_write complete "$REINSTALL_EXPECTED $REINSTALL_AUTHORIZATION" || exit $?
    REINSTALL_COMPLETE=1
  fi
  part=${M_PART[REINSTALL_ROOT]}
  printf 'Reinstall checkpoint: %s\nBoot root: root=UUID=%s' "$REINSTALL_STATE" "${VERIFIED_UUID[part]}"
  root=${M_SUBVOL[REINSTALL_ROOT]}
  [[ ! $root ]] || printf ' rootflags=subvol=%s' "$root"
  printf '\n'
  PROVISION_DONE=''
  REINSTALL_CONFIRMED=0
  if (( ! REINSTALL_HOLD_LOCKS )); then
    for lock in "${REINSTALL_LOCK[@]}"; do exec {lock}<&-; done
    REINSTALL_LOCK=()
    exec {REINSTALL_STATE_LOCK}<&-
  fi
}

reinstall_check_complete() {
  local dir=$1 REINSTALL_POSITION REINSTALL_EXPECTED REINSTALL_AUTHORIZATION
  reinstall_state_dir "$dir"
  reinstall_checkpoint "$dir"
  [[ $(reinstall_state_read "$dir/complete") == "$REINSTALL_EXPECTED $REINSTALL_AUTHORIZATION" ]] ||
    die 'incomplete reinstall state for Snapper setup'
  [[ $(reinstall_state_read "$dir/layout") == "$(reinstall_digest reinstall_layout_context)" ]] ||
    die 'reinstall state belongs to another host or disk layout'
}

reinstall_snapper_grant() {
  local dir=$1 name=$2 expected=$3 store=$4 grant history i found=''
  for i in "${!S_NAME[@]}"; do
    if [[ ${S_NAME[i]} == "$name" ]]; then found=$i; break; fi
  done
  [[ $found ]] || die "unknown reinstall Snapper config $name"
  grant=$(reinstall_state_read "$dir/snapper.$name") || exit $?
  history=$(reinstall_state_read "$dir/history.$found") || exit $?
  local -a rows=()
  mapfile -t rows <<< "$grant"
  [[ ${#rows[@]} == 4 && ${rows[1]} == "$expected" &&
    ${rows[2]} == "$(reinstall_history_digest "$store")" &&
    "$history" == "${rows[0]}"$'\n'"${rows[2]}"$'\n'"${rows[3]}" ]] ||
    die "preserved Snapper history or its new source differs for $name"
  printf '%s\n' "${rows[0]}" "${rows[3]}"
}
