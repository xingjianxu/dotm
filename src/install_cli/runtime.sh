# shellcheck shell=bash

install_usage() {
    printf '%s\n' \
        "$(_install_paint 1 '1' 'Usage:')" \
        '  bash SCRIPT [plan] [--online | --offline] [--resources PATH]' \
        '              [--mirror URL] [--identity PATH] [--device DISK=PATH ...]' \
        '              [--preserve-data | --format-data DISK ...]' \
        '              [--rebuild OBJECT ...] [--keep OBJECT ...]' \
        '              [--work-dir DIR] [--state DIR] [--resume]' \
        '' \
        "$(_install_paint 1 '1' 'Notes:')" \
        '  - --mirror overrides the Arch pacman mirror for online mode (default: TUNA or build-time setting).' \
        '  - plan accepts --unlock to verify the included identity interactively.' \
        '  - --resume uses saved disk selections; supply the same device bindings and state directory.' \
        '  - Work defaults to /tmp and state to /run/dotm-install-HOST.'
}

install_main() {
    local plan=0 mode=auto archive='' mirror='' identity='' unlock=0 preserve=0 resume=0
    local state='' work=''
    local -a devices=() format_disks=() choices=() policies=()
    local -A objects=()
    if [[ ${1:-} == plan ]]; then
        plan=1
        shift
    fi
    if [[ ${1:-} == --help || ${1:-} == -h ]]; then install_usage; return 0; fi
    local -a arguments=("$@")
    while (($#)); do
        case $1 in
            --online|--offline)
                [[ $mode == auto ]] || { install_error 'select only one installation mode'; return 1; }
                mode=${1#--}
                shift
                ;;
            --resources|--mirror|--identity|--device|--format-data|--keep|--rebuild|--state|--work-dir)
                [[ ${2:-} && $2 != --* ]] || { install_error "$1 requires a value"; return 1; }
                case $1 in
                    --resources)
                        [[ -z $archive ]] || { install_error '--resources was provided twice'; return 1; }
                        archive=$2 ;;
                    --mirror)
                        [[ -z $mirror ]] || { install_error '--mirror was provided twice'; return 1; }
                        mirror=$2 ;;
                    --identity)
                        [[ -z $identity ]] || { install_error '--identity was provided twice'; return 1; }
                        identity=$2 ;;
                    --state)
                        [[ -z $state ]] || { install_error '--state was provided twice'; return 1; }
                        state=$2 ;;
                    --work-dir)
                        [[ -z $work ]] || { install_error '--work-dir was provided twice'; return 1; }
                        work=$2 ;;
                    --device) devices+=(--device "$2") ;;
                    --format-data) format_disks+=(--format-data "$2") ;;
                    --keep|--rebuild)
                        [[ ! ${objects[$2]+present} ]] ||
                            { install_error "conflicting or duplicate selection for $2"; return 1; }
                        objects[$2]=$1
                        choices+=("$1" "$2") ;;
                esac
                shift 2
                ;;
            --preserve-data)
                (( ! preserve )) || { install_error '--preserve-data was provided twice'; return 1; }
                preserve=1
                policies+=(--preserve-data)
                shift ;;
            --resume)
                (( ! resume && ! plan )) || { install_error '--resume is accepted once with installation'; return 1; }
                resume=1
                shift ;;
            --unlock)
                ((plan && !unlock)) || { install_error '--unlock is accepted once with plan'; return 1; }
                unlock=1
                shift ;;
            *) install_error "unknown argument $1"; return 1 ;;
        esac
    done
    if ((preserve && ${#format_disks[@]})); then
        install_error '--preserve-data and --format-data are mutually exclusive'; return 1
    fi
    if ((resume && (preserve || ${#format_disks[@]} || ${#choices[@]}))); then
        install_error '--resume uses the saved disk selections and cannot change them'; return 1
    fi
    if [[ $mode == online && $archive ]]; then
        install_error '--resources and --online are mutually exclusive'; return 1
    fi
    if [[ -n $mirror && ( $mode == offline || -n $archive ) ]]; then
        install_error '--mirror cannot be used with --offline or --resources'; return 1
    fi
    if ((resume)) && [[ -n $mirror ]]; then
        install_error '--mirror cannot be used with --resume'; return 1
    fi
    if ((plan)); then
        install_select_resources "$mode" "$archive" || return
        if [[ -n $mirror ]]; then
            [[ $INSTALL_MODE == online ]] || {
                install_error '--mirror cannot be used with offline resources; pass --online to install from a mirror'
                return 1
            }
            export DOTM_ARCH_MIRROR=$mirror
        fi
        if [[ $INSTALL_MODE == online ]]; then
            python3 -I "$INSTALL_DIR/resources.py" arch-mirror "$INSTALL_DIR/install.json" >/dev/null || return
        fi
        if ((unlock)) || [[ -n $identity ]]; then install_unlock "$identity" || return; fi
        install_plan "${devices[@]}" "${policies[@]}" "${format_disks[@]}" "${choices[@]}"
        return
    fi

    ((EUID == 0)) || { install_error 'installation requires root in the Arch LiveCD'; return 1; }
    if [[ -z ${DOTM_INSTALL_PRIVATE_MOUNT_NS:-} ||
          ${DOTM_INSTALL_PRIVATE_MOUNT_NS} != "$(readlink /proc/$PPID/ns/mnt)" ]]; then
        # Keep installation mounts out of the LiveCD (including on SIGKILL).
        DOTM_INSTALL_PRIVATE_MOUNT_NS=$(readlink /proc/self/ns/mnt) \
            unshare --mount --propagation private -- bash "$INSTALL_SCRIPT" "${arguments[@]}"
        return
    fi
    [[ $(readlink /proc/self/ns/mnt) != "$DOTM_INSTALL_PRIVATE_MOUNT_NS" ]] ||
        { install_error 'could not isolate installation mounts'; return 1; }
    unset DOTM_INSTALL_PRIVATE_MOUNT_NS
    install_run "$resume" "$mode" "$archive" "$mirror" "$identity" "$state" "$work" \
        "${devices[@]}" "${policies[@]}" "${format_disks[@]}" "${choices[@]}"
}

install_check_root() {
    install_metadata path "$INSTALL_ROOT" empty || return
    if mountpoint -q -- "$INSTALL_ROOT" ||
       findmnt -rn -o TARGET | awk -v root="$INSTALL_ROOT/" 'index($0, root) == 1 { found=1 } END { exit !found }'; then
        install_error "installation root $INSTALL_ROOT already has mounts"; return 1
    fi
    exec {INSTALL_ROOT_LOCK}<"$INSTALL_ROOT" || return
    flock -nx "$INSTALL_ROOT_LOCK" ||
        { install_error "another installer is using $INSTALL_ROOT"; return 1; }
}

install_live_media() {
    local item medium
    local -a command_line=()
    if [[ -d /run/archiso/bootmnt ]] && mountpoint -q -- /run/archiso/bootmnt; then
        printf '%s\n' /run/archiso/bootmnt
    fi
    read -r -a command_line </proc/cmdline || return
    for item in "${command_line[@]}"; do
        case $item in
            archisolabel=*) medium="/dev/disk/by-label/${item#*=}" ;;
            archisosearchuuid=*) medium="/dev/disk/by-uuid/${item#*=}" ;;
            archisodevice=*|img_dev=*) medium=${item#*=} ;;
            *) continue ;;
        esac
        if [[ -b $medium ]]; then realpath -e -- "$medium" || return; fi
    done
}

install_preflight_boot() {
    local system=${DEVICE_PATH[REINSTALL_SYSTEM_DISK]} esp part path
    esp=$(jq -r '.esp.mountpoint // empty' "$INSTALL_BOOT_PLAN/boot.json") || return
    if [[ $esp ]]; then
        for path in "${!M_PATH[@]}"; do
            [[ ${M_PATH[path]} == "$esp" ]] || continue
            part=${M_PART[path]}
            if [[ ${REINSTALL_PART_ACTION[part]} == rebuild ]]; then
                compute_layout "${P_DISK[part]}"
                boot_preflight "$INSTALL_BOOT_PLAN" "$system" format \
                    --esp-bytes "$((EXPECTED_SECTORS[part] * 512))" >/dev/null || return
            elif [[ $INSTALL_BOOT_STRATEGY == systemd-boot-native ]]; then
                boot_preflight "$INSTALL_BOOT_PLAN" "$system" preserve >/dev/null || return
            else
                reinstall_open_inspection "$path"
                boot_preflight "$INSTALL_BOOT_PLAN" "$system" preserve "$CLEANUP_TEMP" >/dev/null || return
                reinstall_close_inspection
            fi
            break
        done
    elif [[ ${REINSTALL_DISK_ACTION[REINSTALL_SYSTEM_DISK]} == rebuild ]]; then
        boot_preflight "$INSTALL_BOOT_PLAN" "$system" none --rebuild >/dev/null || return
    else
        # A selective non-Btrfs root rebuild did not populate VERIFIED_PATH
        # for the replaced filesystem. Restore its original read-only view.
        reinstall_old_mount "$REINSTALL_ROOT"
        boot_preflight "$INSTALL_BOOT_PLAN" "$system" none --preserved-bios-root "$CLEANUP_TEMP" >/dev/null || return
        reinstall_close_inspection
    fi

}

install_check_space() {
    local row bytes part disk stage free raw
    local -a needed=() mounts=() sized=()
    while IFS=$'\t' read -r row bytes; do
        part=${M_PART[row]}
        needed[part]=$(("${needed[part]:-0}" + bytes))
        mounts[part]+="${mounts[part]:+ and }${M_PATH[row]}"
    done <"$INSTALL_DIR/target-space.tsv"
    for part in "${!needed[@]}"; do
        disk=${P_DISK[part]}
        stage=${REINSTALL_STAGE_DISK[disk]:-${REINSTALL_STAGE_PART[part]:-}}
        if [[ $stage && $stage -ge $REINSTALL_POSITION ]]; then
            if [[ ! ${sized[disk]:-} ]]; then
                compute_layout "$disk"
                sized[disk]=1
            fi
            raw=$((EXPECTED_SECTORS[part] * 512))
            free=$((raw * 9 / 10))
        else
            # A Btrfs partition can contain several target subvolumes. Inspect
            # its shared free space once, including data and snapshots it will retain.
            reinstall_open_partition "$part" / ro
            free=$(df -B1 --output=avail -- "$CLEANUP_TEMP" | tail -n 1) || return
            reinstall_close_inspection
        fi
        bytes=${needed[part]}
        (( free >= bytes )) ||
            { install_error "mount ${mounts[part]} requires at least $(((bytes + 1048575) / 1048576)) MiB of available space; $((free / 1048576)) MiB available"; return 1; }
    done
}

install_check_homes() {
    local recorded=$1 i passwd_mount passwd_path
    if ((INSTALL_LEVEL >= 2)) && [[ ! -f $INSTALL_DIR/local-accounts.json ]]; then
        passwd_mount=$(reinstall_path_mount /etc/passwd) || return
        reinstall_open_inspection "$passwd_mount"
        passwd_path=$(reinstall_mount_relative "$passwd_mount" /etc/passwd) || return
        install_metadata local-accounts "$passwd_path" "$INSTALL_DIR/local-accounts.json" || return
        reinstall_close_inspection
    fi
    : >"$INSTALL_DIR/homes.list"
    for i in "${!M_PATH[@]}"; do
        [[ ${REINSTALL_MOUNT_ACTION[i]} == keep && ${M_PATH[i]} != / &&
           ${P_FS[${M_PART[i]}]} != swap ]] || continue
        reinstall_open_inspection "$i"
        install_metadata home-check "$INSTALL_DIR" "$CLEANUP_TEMP" "${M_PATH[i]}" "$recorded" \
            >>"$INSTALL_DIR/homes.list" || return
        reinstall_close_inspection
    done
    if [[ -z $recorded ]]; then
        jq -s 'from_entries' "$INSTALL_DIR/homes.list" >"$INSTALL_DIR/homes.json" || return
    fi
}

install_recheck_boot() {
    local recorded=$INSTALL_BOOT_PLAN
    if [[ $(jq -r .firmware "$recorded/boot.json") == bios &&
          ${REINSTALL_DISK_ACTION[REINSTALL_SYSTEM_DISK]} == keep ]] &&
       reinstall_mount_rebuilt "$REINSTALL_ROOT"; then
        install_metadata mbr "$recorded/preflight.json" "${DEVICE_PATH[REINSTALL_SYSTEM_DISK]}"
        return
    fi
    local INSTALL_BOOT_PLAN="$INSTALL_DIR/boot-locked"
    mkdir -m 0700 -- "$INSTALL_BOOT_PLAN" || return
    cp -- "$recorded/boot.json" "$INSTALL_BOOT_PLAN/boot.json" || return
    install_preflight_boot || return
    cmp -s -- "$recorded/preflight.json" "$INSTALL_BOOT_PLAN/preflight.json" ||
        { install_error 'locked boot preflight differs from the reviewed installation'; return 1; }
}

install_sync_target() {
    local i path
    for i in "${!M_PATH[@]}"; do
        [[ ${P_FS[${M_PART[i]}]} != swap ]] || continue
        path=$(mount_path "$INSTALL_ROOT" "$i") || return
        sync -f -- "$path" || return
    done
}

install_login_preflight() {
    local options tty response expected
    options=$(install_metadata login "$INSTALL_DIR") || return
    read -r INSTALL_LOGIN_ACCOUNT INSTALL_LOGIN_MODE <<< "$options"
    if [[ ${INSTALL_RESUME_CONTEXT:-} ]]; then
        [[ $(jq -er .login "$INSTALL_RESUME_CONTEXT") == "$INSTALL_LOGIN_ACCOUNT" &&
           $(jq -er .login_mode "$INSTALL_RESUME_CONTEXT") == "$INSTALL_LOGIN_MODE" ]] ||
            { install_error 'console login selection differs from the recorded installation'; return 1; }
    else
        exec {tty}<>/dev/tty || { install_error 'installation requires a controlling terminal'; return 1; }
        expected="LOGIN $INSTALL_LOGIN_ACCOUNT"
        printf '\n%s\nConfirm the local console login (%s, mode: %s).\nType exactly: %s\n> ' \
            "$(_install_paint "$tty" '1;33' '--- Console login confirmation ---')" \
            "$INSTALL_LOGIN_ACCOUNT" "$INSTALL_LOGIN_MODE" "$expected" >&"$tty"
        if ! IFS= read -r -u "$tty" response || [[ $response != "$expected" ]]; then
            exec {tty}>&-
            install_error 'console login confirmation cancelled'; return 1
        fi
        exec {tty}>&-
    fi
    if [[ $INSTALL_LOGIN_MODE == initial ]] && (( INSTALL_LEVEL < 3 )); then
        install_metadata password "$INSTALL_DIR" "$INSTALL_LOGIN_ACCOUNT" || return
    fi
}

install_disk_summary() {
    local i p m
    for i in "${!D_NAME[@]}"; do
        jq -cn --arg name "${D_NAME[i]}" --arg device "${DEVICE_PATH[i]}" \
            --arg decision "${REINSTALL_DISK_ACTION[i]}" '{name:$name,device:$device,decision:$decision}' || return
    done >"$INSTALL_DIR/disks.jsonl"
    for p in "${!P_DISK[@]}"; do
        jq -cn --arg disk "${D_NAME[P_DISK[p]]}" --arg name "${P_NAME[p]}" --arg fs "${P_FS[p]}" \
            --arg decision "${REINSTALL_PART_ACTION[p]}" '{disk:$disk,name:$name,fs:$fs,decision:$decision}' || return
    done >"$INSTALL_DIR/partitions.jsonl"
    for m in "${!M_PATH[@]}"; do
        p=${M_PART[m]}
        jq -cn --arg disk "${D_NAME[P_DISK[p]]}" --arg partition "${P_NAME[p]}" \
            --arg path "${M_PATH[m]}" --arg subvolume "${M_SUBVOL[m]}" \
            --arg decision "${REINSTALL_MOUNT_ACTION[m]}" \
            '{disk:$disk,partition:$partition,path:$path,subvolume:$subvolume,decision:$decision}' || return
    done >"$INSTALL_DIR/mounts.jsonl"
    jq -cn --slurpfile disks "$INSTALL_DIR/disks.jsonl" --slurpfile partitions "$INSTALL_DIR/partitions.jsonl" \
        --slurpfile mounts "$INSTALL_DIR/mounts.jsonl" \
        '$disks | map(.name as $disk | . + {partitions: [$partitions[] | select(.disk == $disk) |
          .name as $partition | {name,fs,decision,mounts: [$mounts[] |
          select(.disk == $disk and .partition == $partition) | {path,subvolume,decision}]}]})'
}

install_network_close() {
    local work=${1:-$INSTALL_NETWORK_WORK}
    [[ $work ]] || return 0
    if ! live_network_cleanup "$work"; then
        install_error "temporary network cleanup still needed at $work; retry online with the same --work-dir"
        return 1
    fi
    rmdir -- "$work" || return
    if [[ $work == "$INSTALL_NETWORK_WORK" ]]; then INSTALL_NETWORK_WORK=''; fi
}

install_network_open() {
    local work="$INSTALL_WORK_BASE/dotm-live-network-$HOST"
    local record="$work/live-network.json"
    if [[ -e $work || -L $work ]]; then
        install_metadata path "$work" private || return
        if [[ ! -e $record && ! -L $record ]]; then
            install_error "existing temporary network directory has no recovery record: $work"
            return 1
        fi
        install_metadata control "$record" || return
        install_network_close "$work" || return
    fi
    mkdir -m 0700 -- "$work" || return
    INSTALL_NETWORK_WORK=$work
}

install_check_key_path() {
    local path=$1 expect=${2:-0}
    assert_safe_path "${path%/*}"
    if [[ -e $path || -L $path ]]; then
        [[ -n $INSTALL_IDENTITY && -f $path && ! -L $path && $(stat -c '%u:%g:%a:%h' -- "$path") == 0:0:600:1 ]] &&
            cmp -s -- "$INSTALL_IDENTITY" "$path" ||
            { install_error 'target workspace identity differs or its permissions are unsafe'; return 1; }
    elif [[ $INSTALL_IDENTITY && $expect == 1 ]]; then
        install_error 'target workspace identity is missing'; return 1
    fi
}

install_preflight_key() {
    local logical=/etc/dotm/age/keys.txt row path expect=0
    row=$(reinstall_path_mount "$logical") || return
    if (( INSTALL_LEVEL >= 3 )); then
        expect=1
    elif [[ ${REINSTALL_MOUNT_ACTION[row]} != keep ]]; then
        return 0
    fi
    reinstall_open_inspection "$row"
    path=$(reinstall_mount_relative "$row" "$logical") || return
    install_check_key_path "$path" "$expect" || return
    reinstall_close_inspection
}

install_key() {
    local path="$INSTALL_ROOT/etc/dotm/age/keys.txt"
    install_check_key_path "$path" || return
    if [[ $INSTALL_IDENTITY && ! -e $path ]]; then
        install -d -m 0700 -- "${path%/*}" || return
        install_metadata write "$path" <"$INSTALL_IDENTITY" || return
    fi
    install_check_key_path "$path" 1
}

install_target_state() {
    local phase=$1
    shift
    python3 -I "$INSTALL_DIR/install_state.py" "$phase" "$INSTALL_ROOT" "$INSTALL_STATE" \
        "$HOST" "$INSTALL_ID" "$INSTALL_BUNDLE_SHA" "$@"
}

install_preflight_state() {
    (( INSTALL_LEVEL >= 2 )) || return 0
    local logical=/var/lib/dotm/state.db row path phase=precheck
    if (( INSTALL_LEVEL >= 3 )); then phase=preverify; fi
    row=$(reinstall_path_mount "$logical") || return
    reinstall_open_inspection "$row"
    path=$(reinstall_mount_relative "$row" "$logical") || return
    python3 -I "$INSTALL_DIR/install_state.py" "$phase" "$CLEANUP_TEMP" "$INSTALL_STATE" \
        "$HOST" "$INSTALL_ID" "$INSTALL_BUNDLE_SHA" "$path" || return
    reinstall_close_inspection
}

install_configure() {
    local status=0 summary_status=0
    install_key || return
    install_target_state begin || return
    install_apply "$INSTALL_ROOT" "$INSTALL_ID" "$INSTALL_DIR/bundle.tar.zst" "$INSTALL_BUNDLE_SHA" \
        >"$INSTALL_DIR/configuration.raw" 2>"$INSTALL_DIR/configuration.err" || status=$?
    install_target_state capture "$INSTALL_DIR/configuration.raw" || return
    if [[ -s $INSTALL_DIR/configuration.raw ]]; then
        install_metadata summarize "$INSTALL_DIR/configuration.raw" "$INSTALL_STATE/configuration.json" \
            "$INSTALL_ID" || summary_status=$?
    else
        summary_status=1
    fi
    rm -f -- "$INSTALL_DIR/configuration.raw" "$INSTALL_DIR/configuration.err"
    ((status == 0 && summary_status == 0)) ||
        { install_error 'target configuration failed; check the action statuses in the installation report'; return 1; }
    if [[ $INSTALL_LOGIN_MODE == initial ]]; then
        chpasswd -R "$INSTALL_ROOT" -e <"$INSTALL_DIR/initial-password" >/dev/null 2>&1 ||
            { install_error 'could not install the initial console password'; return 1; }
        rm -f -- "$INSTALL_DIR/initial-password"
    fi
    install_metadata login-verify "$INSTALL_ROOT" "$INSTALL_LOGIN_ACCOUNT"
}

install_on_exit() {
    local status=$1 problem=0 finalizing=0
    [[ ${INSTALL_STAGE:-} ]] || return 0
    if (( status == 0 )) && [[ $INSTALL_STAGE == cleanup ]]; then finalizing=1; fi
    cleanup_disk_mounts || problem=1
    install_network_close || problem=1
    if [[ ${INSTALL_BATCH:-} ]]; then
        if (( ! INSTALL_STATE_ACTIVE )) || [[ $INSTALL_ONLINE_CACHE != "$INSTALL_BATCH/"* ]]; then
            rm -rf --one-file-system -- "$INSTALL_BATCH" || problem=1
        else
            rm -rf --one-file-system -- "$INSTALL_BATCH/prepare" || problem=1
        fi
    fi
    if (( finalizing && problem == 0 )) && [[ ${INSTALL_ONLINE_CACHE:-} && -d $INSTALL_ONLINE_CACHE ]]; then
        rm -rf --one-file-system -- "${INSTALL_ONLINE_CACHE%/*}" || problem=1
    fi
    if (( ! INSTALL_STATE_ACTIVE )); then
        if (( INSTALL_STATE_CREATED )); then rm -rf --one-file-system -- "$INSTALL_STATE" || problem=1; fi
        if (( status != 0 )); then
            printf '%s\n' "$(_install_paint 2 '31' "Installation stopped at $INSTALL_STAGE before disk operations.")" >&2
        fi
        return "$problem"
    fi
    if (( finalizing && problem == 0 )); then
        INSTALL_STAGE=complete
        if INSTALL_FINAL_REPORT=$(install_report_data succeeded) &&
           INSTALL_FINAL_CHECKPOINT=$(install_phase_proof 5); then
            INSTALL_FINALIZE=1
            return 0
        fi
        INSTALL_STAGE=cleanup
        problem=1
    fi
    if install_report failed; then
        printf '%s\n' "$(_install_paint 2 '1;31' "Installation stopped at $INSTALL_STAGE. Report: $INSTALL_STATE/report.json")" >&2
    else
        printf '%s\n' "$(_install_paint 2 '1;31' "Installation stopped at $INSTALL_STAGE. Could not update $INSTALL_STATE/report.json.")" >&2
        problem=1
    fi
    if [[ $INSTALL_STAGE == cleanup ]]; then
        printf '%s\n' "$(_install_paint 2 '33' 'The installed system passed verification. Check remaining installer mounts and temporary data before rebooting.')" >&2
        [[ ! $INSTALL_BATCH || ! -d $INSTALL_BATCH ]] ||
            printf 'Installer work directory: %s\n' "$INSTALL_BATCH" >&2
        [[ ! $INSTALL_ONLINE_CACHE || ! -d ${INSTALL_ONLINE_CACHE%/*} ]] ||
            printf 'Online resource directory: %s\n' "${INSTALL_ONLINE_CACHE%/*}" >&2
    else
        printf '%s\n' "$(_install_paint 2 '36' "Reuse this state with --resume --state $INSTALL_STATE and the same device bindings.")" >&2
    fi
    return "$problem"
}

# The bootstrap has removed the payload by now. Publish the prepared JSON
# using D2's atomic state writer, which depends only on the live shell tools.
install_finalize() {
    local status=$1 REINSTALL_STATE=$INSTALL_STATE failed
    if ((status == 0)) &&
       reinstall_state_write report.json "$INSTALL_FINAL_REPORT" &&
       reinstall_state_write checkpoint "$INSTALL_FINAL_CHECKPOINT"; then
        local rule='========================================'
        printf '\n%s\n%s\n%s\n%s\n' \
            "$(_install_paint 1 '32' "$rule")" \
            "$(_install_paint 1 '1;32' '[ok] Installation complete')" \
            "$(_install_paint 1 '32' "$rule")" \
            "$(_install_paint 1 '32' "Installed dotm $(jq -r '.version + "-" + (.pkgrel | tostring)' <<< "$INSTALL_RELEASE") with $INSTALL_BOOT_STRATEGY. Report: $INSTALL_STATE/report.json")"
        printf '%s\n' 'Remove the LiveCD and installation media, then reboot when ready.'
        return 0
    fi
    failed=$(jq -c '.stage = "cleanup" | .status = "failed"' <<< "$INSTALL_FINAL_REPORT") &&
        reinstall_state_write report.json "$failed" || :
    install_error 'the installed system passed verification; inspect the private payload cleanup and state directory before rebooting'
}

install_run() {
    local resume=$1 mode=$2 archive=$3 mirror=$4 identity=$5 state=$6 work=$7
    shift 7
    local i network_status=0 accounts mount live_media arch_mirror=''
    local -a inspect=() protections=()

    source "$INSTALL_DIR/disk-data.sh"
    source "$INSTALL_DIR/disk-runtime.sh"
    source "$INSTALL_DIR/reinstall.sh"
    source "$INSTALL_DIR/snapper.sh"
    source "$INSTALL_DIR/apply.sh"
    source "$INSTALL_DIR/network.sh"
    source "$INSTALL_DIR/online.sh"
    source "$INSTALL_DIR/recovery.sh"
    INSTALL_STAGE=preflight
    INSTALL_LEVEL=0
    INSTALL_STATE_ACTIVE=0
    INSTALL_STATE_CREATED=0
    INSTALL_ROOT=/mnt
    INSTALL_WORK_BASE=${work:-/tmp}
    INSTALL_STATE=${state:-/run/dotm-install-$HOST}
    INSTALL_BOOT_PLAN=$INSTALL_DIR/boot
    INSTALL_RESUME_CONTEXT=''
    INSTALL_RESOURCE_SHA=''
    INSTALL_NETWORK_WORK=''
    INSTALL_ONLINE_CACHE=''
    INSTALL_BATCH=''
    INSTALL_RELEASE=null
    INSTALL_DECISIONS='[]'
    INSTALL_NO_AUTOCONNECT='[]'
    INSTALL_BUNDLE_SHA=$(install_field .bundle_sha256) || return
    INSTALL_LAYOUT_SHA=$(install_hash "$INSTALL_DIR/layout.json") || return
    INSTALL_SCRIPT_SHA=$(install_hash "$INSTALL_SCRIPT") || return
    mkdir -m 0700 -- "$INSTALL_BOOT_PLAN" || return
    if ((resume)); then
        printf '\n%s\n' "$(_install_paint 1 '1;36' "==> dotm installer: $HOST (resuming)")"
    else
        printf '\n%s\n' "$(_install_paint 1 '1;36' "==> dotm installer: $HOST")"
    fi
    install_info 'Checking LiveCD environment and installation paths'
    need_tools jq bsdtar openssl pacman pacman-key arch-chroot unshare flock findmnt sync chpasswd mountpoint ||
        { install_error 'missing Arch LiveCD installation tools'; return 1; }
    [[ $(uname -m) == x86_64 && -f /etc/arch-release ]] ||
        { install_error 'installation requires an Arch Linux x86_64 LiveCD'; return 1; }
    install_check_root || return
    install_metadata path "$INSTALL_WORK_BASE" directory || return
    if ((resume)); then
        install_read_state || return
        install_recover_resources "$mode" "$archive" || return
        inspect+=(--resume)
    else
        install_metadata path "$INSTALL_STATE" new || return
        install_select_resources "$mode" "$archive" || return
        if [[ -n $mirror ]]; then
            [[ $INSTALL_MODE == online ]] || {
                install_error '--mirror cannot be used with offline resources; pass --online to install from a mirror'
                return 1
            }
            export DOTM_ARCH_MIRROR=$mirror
        fi
        if [[ $INSTALL_MODE == online ]]; then
            arch_mirror=$(python3 -I "$INSTALL_DIR/resources.py" arch-mirror "$INSTALL_DIR/install.json") || return
        fi
        INSTALL_ID=$(install_metadata id) || return
    fi
    for i in "$INSTALL_STATE" "$INSTALL_WORK_BASE"; do
        [[ $i != "$INSTALL_ROOT" && $i != "$INSTALL_ROOT/"* &&
           $i != "$INSTALL_DIR" && $i != "$INSTALL_DIR/"* ]] ||
            { install_error 'state and work directories must be outside the target and private extraction directory'; return 1; }
    done
    [[ $INSTALL_WORK_BASE != "$INSTALL_STATE" && $INSTALL_WORK_BASE != "$INSTALL_STATE/"* ]] ||
        { install_error 'work directory must be outside installation state'; return 1; }
    if [[ $identity ]]; then
        [[ -f $identity && ! -L $identity ]] || { install_error 'identity must be a regular file'; return 1; }
        identity=$(realpath -e -- "$identity") || return
    fi
    install_unlock "$identity" || return
    install_metadata accounts "$INSTALL_DIR" || return
    accounts=$(install_metadata home-owners "$INSTALL_DIR") || return
    if ((!resume)) && [[ $accounts ]]; then
        while IFS= read -r i; do inspect+=(--home-owner "$i"); done <<< "$accounts"
    fi
    protections=(--protect "$INSTALL_WORK_BASE")
    for i in "$INSTALL_RESOURCES_ARCHIVE" "$identity"; do
        [[ ! $i ]] || protections+=(--protect "$i")
    done
    live_media=$(install_live_media) || return
    if [[ $live_media ]]; then
        while IFS= read -r i; do protections+=(--protect "$i"); done <<< "$live_media"
    fi
    boot_plan "$INSTALL_DIR" "$INSTALL_DIR" >"$INSTALL_BOOT_PLAN/boot.json" || return
    INSTALL_BOOT_STRATEGY=$(jq -er .strategy "$INSTALL_BOOT_PLAN/boot.json") || return
    install_info "Mode: $INSTALL_MODE; boot strategy: $INSTALL_BOOT_STRATEGY"
    if [[ -n $arch_mirror ]]; then
        install_info "Arch mirror: $arch_mirror"
    fi
    install_info 'Inspecting target disks and verifying layout'
    reinstall_install_plan "$INSTALL_SCRIPT" "$resume" --state "$INSTALL_STATE/disk" "${inspect[@]}" "${protections[@]}" "$@" ||
        return
    ((INSTALL_LEVEL == 0 || REINSTALL_COMPLETE)) ||
        { install_error 'disk state is incomplete for the recorded installation stage'; return 1; }
    if ((!resume)) && [[ $INSTALL_BOOT_STRATEGY == systemd-boot-native ]]; then
        install_preflight_boot || return
    fi

    if ((resume)); then
        install_check_homes "$INSTALL_STATE/homes.json" || return
    else
        install_check_homes '' || return
    fi

    install_preflight_key || return
    install_preflight_state || return
    INSTALL_BATCH=$(mktemp -d -- "$INSTALL_WORK_BASE/dotm-stage.XXXXXXXX") || return
    export DOTM_ARCH_WORK_DIR="$INSTALL_BATCH"
    if [[ $INSTALL_MODE == online ]] && ((!resume)); then
        install_network_open || return
        live_network_connect "$INSTALL_DIR" "$INSTALL_NETWORK_WORK" || network_status=$?
        if ((network_status == 20)); then
            install_network_close || return
            install_select_resources offline '' || return
            # Add the newly chosen medium to D2's protected inventory.
            REINSTALL_PROTECT+=("$INSTALL_RESOURCES_ARCHIVE")
            for i in "${!D_NAME[@]}"; do reinstall_probe "$i"; done
            REINSTALL_CONTEXT=$(reinstall_digest reinstall_context) || return
        elif ((network_status != 0)); then
            return "$network_status"
        else
            install_prepare_online "$INSTALL_DIR" "$INSTALL_BATCH/prepare" "$INSTALL_BATCH/resources" || return
            install_network_close || return
            INSTALL_ONLINE_CACHE=$INSTALL_BATCH/resources
        fi
    fi

    if [[ $INSTALL_MODE == offline ]]; then
        INSTALL_RESOURCES=$INSTALL_BATCH/resources
        install_info 'Unpacking and verifying offline resources'
        install_metadata archive-space "$INSTALL_RESOURCES_ARCHIVE" "$INSTALL_BATCH" || return
        install_check_resources "$INSTALL_RESOURCES" || return
    else
        INSTALL_RESOURCES=$INSTALL_ONLINE_CACHE
    fi
    INSTALL_RESOURCE_SHA=$(resources_check "$INSTALL_RESOURCES" "$INSTALL_DIR") || return
    if ((resume)); then
        [[ $INSTALL_RESOURCE_SHA == "$(jq -er .resources "$INSTALL_RESUME_CONTEXT")" ]] ||
            { install_error 'resource manifest SHA-256 differs from the recorded installation'; return 1; }
        install_recover_boot || return
    elif [[ $INSTALL_BOOT_STRATEGY != systemd-boot-native ]]; then
        install_preflight_boot || return
    fi
    resources_preflight "$INSTALL_RESOURCES" "$INSTALL_DIR" >/dev/null || return
    if ((!REINSTALL_COMPLETE)); then
        python3 -I "$INSTALL_DIR/mounts.py" space "$INSTALL_RESOURCES" "$INSTALL_DIR" "$INSTALL_BOOT_PLAN" \
            >"$INSTALL_DIR/target-space.tsv" || return
        install_check_space || return
    fi
    INSTALL_RELEASE=$(jq -cer '.dotm | {version,pkgrel,git_sha,sha256}' "$INSTALL_RESOURCES/manifest.json") || return
    INSTALL_DECISIONS=$(install_disk_summary) || return
    INSTALL_NO_AUTOCONNECT=$(install_metadata no-autoconnect "$INSTALL_DIR") || return
    if [[ $INSTALL_NO_AUTOCONNECT != '[]' ]]; then
        install_warn "Target connections with autoconnect disabled: $INSTALL_NO_AUTOCONNECT"
    fi
    install_login_preflight || return
    if ((!resume)); then install_record_state || return; fi
    reinstall_confirm
    install_preflight_state || return
    INSTALL_STATE_ACTIVE=1

    install_stage disks || return
    if ((!REINSTALL_COMPLETE)); then
        install_check_homes "$INSTALL_STATE/homes.json" || return
        install_preflight_key || return
        install_recheck_boot || return
        if (( INSTALL_LEVEL < 2 )); then install_check_space || return; fi
        reinstall_apply || return
    fi
    if ((INSTALL_LEVEL < 1)); then install_checkpoint 1 || return; fi

    install_stage mount || return
    check_install_root "$INSTALL_ROOT" 0
    verify_layout
    apply_mounts "$INSTALL_ROOT"
    # apply_mounts clears its rollback list on success. The target was
    # checked empty before this run, so all declared mounts are ours.
    for mount in "${!M_PATH[@]}"; do
        [[ ${P_FS[${M_PART[mount]}]} == swap ]] ||
            CLEANUP_MOUNTS+=("$mount ${VERIFIED_NUMBER[M_PART[mount]]}")
    done

    if (( INSTALL_LEVEL >= 3 )); then
        install_check_key_path "$INSTALL_ROOT/etc/dotm/age/keys.txt" 1 || return
    fi
    if [[ ! -f $INSTALL_BOOT_PLAN/bound.json ]]; then
        boot_bind "$INSTALL_ROOT" "$INSTALL_BOOT_PLAN" "${DEVICE_PATH[REINSTALL_SYSTEM_DISK]}" >/dev/null || return
    fi
    emit_fstab >"$INSTALL_DIR/fstab.expected" || return
    if ((INSTALL_LEVEL < 2)); then
        install_stage packages || return
        boot_prepare "$INSTALL_ROOT" "$INSTALL_BOOT_PLAN" >/dev/null || return
        resources_install "$INSTALL_RESOURCES" "$INSTALL_DIR" "$INSTALL_ROOT" || return
        install_metadata packages "$INSTALL_RESOURCES" "$INSTALL_ROOT" || return
        install_sync_target || return
        install_checkpoint 2 || return
    else
        install_metadata packages "$INSTALL_RESOURCES" "$INSTALL_ROOT" || return
    fi
    if ((INSTALL_LEVEL < 3)); then
        install_stage configure || return
        if (( ${#S_NAME[@]} )); then setup_installed_snapper "$INSTALL_ROOT" "$INSTALL_STATE/disk" || return; fi
        install_metadata fstab "$INSTALL_ROOT" "$INSTALL_DIR/fstab.expected" write || return
        install_configure || return
        install_sync_target || return
        install_checkpoint 3 || return
    fi
    install_target_state verify || return
    install_metadata cleanup-rust "$INSTALL_RESOURCES" "$INSTALL_ROOT" "$INSTALL_RESOURCE_SHA" || return
    if ((INSTALL_LEVEL < 4)); then
        install_stage boot || return
        boot_install "$INSTALL_ROOT" "$INSTALL_BOOT_PLAN" >/dev/null || return
        install_sync_target || return
        install_checkpoint 4 || return
    fi
    install_stage verify || return
    install_target_state verify || return
    ensure_existing_mounts "$INSTALL_ROOT" 1
    install_metadata fstab "$INSTALL_ROOT" "$INSTALL_DIR/fstab.expected" verify || return
    install_metadata login-verify "$INSTALL_ROOT" "$INSTALL_LOGIN_ACCOUNT" || return
    install_check_key_path "$INSTALL_ROOT/etc/dotm/age/keys.txt" 1 || return
    boot_verify "$INSTALL_ROOT" "$INSTALL_BOOT_PLAN" >/dev/null || return
    install_sync_target || return
    INSTALL_STAGE=cleanup
}
