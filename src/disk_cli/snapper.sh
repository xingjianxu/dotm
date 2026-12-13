
# Snapper is installed only by the explicit setup subcommand.
snapper_requirements() {
    printf '%s\n' \
        'Snapper payload: base64, sha256sum, uname, stat, mktemp' \
        'Snapper setup (live installer): arch-chroot, unshare, systemctl, tar, awk, btrfs, blkid, findmnt, flock, find, diff, cmp, coreutils' \
        'Snapper setup (mounted Arch x86_64 system): Bash, pacman, trusted populated pacman keyring, GnuPG, bsdtar, tar, mount, coreutils'
}

snap_digest() {
    local record
    record=$(sha256sum < "$1") || die "could not hash $1"
    printf '%s\n' "${record%% *}"
}

snap_unpack() {
    local output=$1 index file
    for index in "${!SNAP_FILES[@]}"; do
        file="$output/${SNAP_FILES[index]}"
        snap_payload "$index" > "$file" || die "broken embedded archive ${SNAP_FILES[index]}"
        [[ $(stat -c %s -- "$file") == "${SNAP_FILE_SIZE[index]}" ]] ||
            die "size mismatch for embedded file ${SNAP_FILES[index]}"
        [[ $(snap_digest "$file") == "${SNAP_FILE_SHA[index]}" ]] ||
            die "SHA-256 mismatch for embedded file ${SNAP_FILES[index]}"
    done
}

snapper_preflight() (
    local work
    snap_validate_live_tools
    work=$(mktemp -d) || die 'could not stage embedded Arch packages'
    trap 'rm -rf -- "$work"' EXIT
    snap_unpack "$work"
    printf 'Verified %s embedded Arch archives. Target versions and signature trust are checked during setup.\n' \
        "${#SNAP_PKG_NAME[@]}" >&2
)

# Executed in a private mount/network namespace inside the target Arch system.
snap_target_transaction() {
    set -Eeuo pipefail
    export PATH=/usr/bin LC_ALL=C
    umask 077
    local mode=$1 work name release archive installed status filesize available bytes=0
    local -a packages=() options=() dependencies=()
    target_error() { printf 'Snapper setup: %s\n' "$*" >&2; exit 1; }

    # arch-chroot binds the live /run. Hide its sockets before starting package tools.
    mount -t tmpfs -o mode=0755,nodev,nosuid tmpfs /run
    if [[ $(findmnt -n -o FSTYPE --mountpoint /tmp) != tmpfs ]]; then
        target_error 'arch-chroot must provide temporary memory-backed /tmp'
    fi
    work=$(mktemp -d /tmp/dotm-disk.XXXXXXXX)
    tar -xf - -C "$work" --no-same-owner --no-same-permissions
    printf '%s\n' \
        '[options]' 'Architecture = x86_64' 'CheckSpace' 'SigLevel = Required TrustedOnly' \
        'LocalFileSigLevel = Required TrustedOnly' > "$work/pacman.conf"
    mkdir "$work/cache"
    options=(--config "$work/pacman.conf" --cachedir "$work/cache" --noconfirm --color never)
    [[ ! -e /var/lib/pacman/db.lck ]] || target_error 'target pacman is busy'
    while IFS=$'\t' read -r name release; do
        installed=$(pacman "${options[@]}" -Q "$name") ||
            target_error "baseline package missing: $name $release"
        [[ $installed == "$name $release" ]] ||
            target_error "expected baseline $name $release, found $installed"
    done < "$work/required"
    if [[ -s $work/packages ]]; then
        [[ -f /etc/pacman.d/gnupg/trustdb.gpg ]] || target_error 'missing pacman trust database'
        mkdir -m 0700 "$work/gpg"
        cp -L -- /etc/pacman.d/gnupg/trustdb.gpg "$work/gpg/"
        for name in pubring.gpg pubring.kbx; do
            if [[ -f /etc/pacman.d/gnupg/$name ]]; then
                cp -L -- "/etc/pacman.d/gnupg/$name" "$work/gpg/"
            fi
        done
        [[ -f $work/gpg/pubring.gpg || -f $work/gpg/pubring.kbx ]] ||
            target_error 'missing pacman public keyring'
        options+=(--gpgdir "$work/gpg")
    fi

    while IFS=$'\t' read -r name release archive; do
        archive="$work/$archive"
        status=$(gpg --no-options --batch --no-auto-key-retrieve --no-auto-check-trustdb \
            --homedir "$work/gpg" --status-fd 1 --verify "$archive.sig" "$archive") ||
            target_error "invalid signature for ${archive##*/}"
        if ! awk '/^\[GNUPG:\] TRUST_(FULLY|ULTIMATE) / { trusted = 1 } END { exit !trusted }' <<< "$status"; then
            target_error "untrusted signing key for ${archive##*/}"
        fi
        installed=$(pacman "${options[@]}" -Qp "$archive") ||
            target_error "invalid package archive ${archive##*/}"
        [[ $installed == "$name $release" ]] ||
            target_error "archive ${archive##*/} does not contain $name $release"
        if installed=$(pacman "${options[@]}" -Q "$name" 2>/dev/null); then
            [[ $installed == "$name $release" ]] ||
                target_error "refusing to change package version: $installed → $name $release"
            continue
        fi
        filesize=$(bsdtar -xOf "$archive" .PKGINFO | awk '$1 == "size" && $2 == "=" { print $3 }')
        [[ $filesize =~ ^[0-9]{1,12}$ ]] || target_error "cannot determine installed size of $name"
        bytes=$((bytes + 10#$filesize))
        packages+=("$archive")
    done < "$work/packages"
    mapfile -t dependencies < "$work/dependencies"
    if (( ${#packages[@]} == 0 )); then
        if (( ${#dependencies[@]} )); then
            pacman "${options[@]}" -T -- "${dependencies[@]}" ||
                target_error 'preinstalled Snapper dependencies do not satisfy the package manifest'
        fi
        printf 'Snapper package versions already match the payload.\n'
        return 0
    fi

    # Check the principal installation filesystem even during download-only validation.
    available=$(df -B1 --output=avail -- /usr | awk 'NR == 2 { print $1 }')
    [[ $available =~ ^[0-9]+$ && $available -ge $bytes ]] ||
        target_error 'not enough free space in the target /usr for the Arch packages'
    if [[ $mode == plan ]]; then
        mkdir "$work/db"
        cp -a -- /var/lib/pacman/local "$work/db/"
        pacman "${options[@]}" --dbpath "$work/db" --logfile "$work/pacman.log" \
            -Uw --needed -- "${packages[@]}"
    else
        pacman "${options[@]}" -U --needed -- "${packages[@]}"
        while IFS=$'\t' read -r name release archive; do
            installed=$(pacman "${options[@]}" -Q "$name")
            [[ $installed == "$name $release" ]] || target_error "failed to install $name $release"
        done < "$work/packages"
        if (( ${#dependencies[@]} )); then
            pacman "${options[@]}" -T -- "${dependencies[@]}" ||
                target_error 'installed Snapper dependencies do not satisfy the package manifest'
        fi
    fi
}

snap_chroot() {
    local root=$1
    shift
    env -u BASH_ENV -u ENV LC_ALL=C \
        unshare --mount --net --propagation private -- arch-chroot -r -- "$root" "$@"
}

snap_package_run() {
    local root=$1 payload=$2 mode=$3
    tar -cf - -C "$payload" -- "${SNAP_FILES[@]}" required packages dependencies |
        snap_chroot "$root" /usr/bin/bash --noprofile --norc -c \
            "$(declare -f snap_target_transaction)"$'\nsnap_target_transaction "$@"' \
            dotm-snapper "$mode"
}

snap_require_dir() {
    local path=$1
    assert_safe_path "$path"
    [[ ! -e $path || -d $path ]] || die "expected a directory: $path"
}

snap_require_file() {
    local path=$1
    assert_safe_path "${path%/*}"
    [[ ! -L $path && ( ! -e $path || -f $path ) ]] || die "expected a regular file: $path"
}

snap_hash_or_absent() {
    if [[ -f $1 ]]; then
        snap_digest "$1"
    else
        printf '%s\n' -
    fi
}

snap_replace() {
    local source=$1 target=$2 backup=$3 tmp
    snap_require_file "$target"
    cmp -s -- "$source" "$target" && return 0
    tmp=$(mktemp -- "${target%/*}/.dotm-disk.XXXXXXXX") || die "could not stage $target"
    if ! cp -- "$source" "$tmp"; then
        rm -f -- "$tmp"
        die "could not write replacement for $target"
    fi
    if [[ -e $target ]]; then
        if [[ -n $backup ]]; then
            local backup_path
            backup_path=$(mktemp -- "$backup.XXXXXXXX") || {
                rm -f -- "$tmp"
                die "could not create a backup for $target"
            }
            if ! cp --preserve=mode,ownership,timestamps -- "$target" "$backup_path"; then
                rm -f -- "$tmp" "$backup_path"
                die "could not back up $target"
            fi
        fi
        if ! chown --reference="$target" -- "$tmp" || ! chmod --reference="$target" -- "$tmp"; then
            rm -f -- "$tmp"
            die "could not preserve metadata for $target"
        fi
    fi
    if ! mv -fT -- "$tmp" "$target"; then
        rm -f -- "$tmp"
        die "could not replace $target"
    fi
}

snap_emit_config() {
    local i=$1 source=${S_SOURCE[$1]}
    cat <<EOF
SUBVOLUME="${M_PATH[source]}"
FSTYPE="btrfs"
ALLOW_USERS=""
ALLOW_GROUPS=""
SYNC_ACL="no"
TIMELINE_CREATE="${S_TIMELINE[i]}"
TIMELINE_CLEANUP="${S_TIMELINE[i]}"
TIMELINE_MIN_AGE="${S_AGE[i]}"
TIMELINE_LIMIT_HOURLY="${S_HOURLY[i]}"
TIMELINE_LIMIT_DAILY="${S_DAILY[i]}"
TIMELINE_LIMIT_WEEKLY="${S_WEEKLY[i]}"
TIMELINE_LIMIT_MONTHLY="${S_MONTHLY[i]}"
TIMELINE_LIMIT_QUARTERLY="${S_QUARTERLY[i]}"
TIMELINE_LIMIT_YEARLY="${S_YEARLY[i]}"
NUMBER_CLEANUP="no"
EMPTY_PRE_POST_CLEANUP="no"
EOF
}

snap_subvolume_uuid() {
    local result
    result=$(btrfs subvolume show -- "$1" | awk '$1 == "UUID:" && NF == 2 { print $2 }') ||
        die "could not identify the Btrfs subvolume at $1"
    [[ $result =~ ^[[:xdigit:]]{8}(-[[:xdigit:]]{4}){3}-[[:xdigit:]]{12}$ ]] ||
        die "missing Btrfs subvolume UUID at $1"
    printf '%s\n' "$result"
}

snap_plan_config() {
    local root=$1 work=$2 state=$3 i=$4
    local name=${S_NAME[i]} source=${S_SOURCE[i]} store=${S_STORE[i]}
    local source_path="$root${M_PATH[source]%/}" store_path="$root${M_PATH[store]}"
    local old="$root/etc/snapper/configs/$name" record="$state/config.$name"
    local identity filesystem source_uuid store_uuid backup_files current wanted grant old_identity=''
    local -a previous=() parents=()
    snap_require_file "$old"
    snap_require_file "$record"
    filesystem=$(findmnt -n -o UUID --mountpoint "$source_path") ||
        die "missing source filesystem identity at $source_path"
    [[ $filesystem =~ ^[[:xdigit:]]{8}(-[[:xdigit:]]{4}){3}-[[:xdigit:]]{12}$ ]] ||
        die "missing Btrfs filesystem UUID for $name"
    [[ $(findmnt -n -o UUID --mountpoint "$store_path") == "$filesystem" ]] ||
        die "$name source and storage must be on the same Btrfs filesystem"
    [[ $(stat -c '%u:%g:%a' -- "$store_path") == 0:0:700 ]] ||
        die "expected root-owned 0700 storage at $store_path"
    source_uuid=$(snap_subvolume_uuid "$source_path") || die "could not identify the source of $name"
    store_uuid=$(snap_subvolume_uuid "$store_path") || die "could not identify storage for $name"
    identity=$(printf '%s\t%s\t%s\t%s\t%s' "$HOST" "$name" "$filesystem" "$source_uuid" "$store_uuid")

    snap_emit_config "$i" > "$work/config.$name" || die "could not stage config for $name"
    wanted=$(snap_digest "$work/config.$name")
    current=$(snap_hash_or_absent "$old")
    if [[ ${reinstall_state:-} && ( -e $reinstall_state/snapper.$name || -L $reinstall_state/snapper.$name ) ]]; then
        grant=$(reinstall_snapper_grant "$reinstall_state" "$name" "$identity" "$store_path") || exit $?
        old_identity=${grant%%$'\n'*}
        read -r -a parents <<< "${grant#*$'\n'}"
        printf '%s\n' "$identity" "${parents[@]}" > "$work/history.$name" ||
            die "could not stage Snapper history record for $name"
    fi
    if [[ -f $record ]]; then
        mapfile -t previous < "$record" || die "could not read owner record for $name"
        if [[ ${previous[0]-} != "$identity" ]]; then
            [[ $old_identity && ${previous[0]-} == "$old_identity" ]] ||
                die "source or storage identity changed for $name; migrate it separately"
        fi
        [[ $current == "${previous[1]-}" || $current == "${previous[2]-}" ||
            ( $old_identity && $current == - ) ]] ||
            die "existing Snapper configuration was changed outside dotm: $name"
    else
        backup_files=$(find "$store_path" -mindepth 1 -maxdepth 1 -print -quit) ||
            die "could not inspect snapshot storage for $name"
        [[ ! $backup_files || $old_identity ]] || die "refusing to take over nonempty snapshot storage for $name"
        [[ $current == - || $current == "$wanted" ]] ||
            die "Snapper configuration already exists with different settings: $name"
    fi
    printf '%s\n%s\n%s\n' "$identity" "$current" "$wanted" > "$work/pending.$name" ||
        die "could not stage owner record for $name"
    printf '%s\n%s\n' "$identity" "$wanted" > "$work/owner.$name" ||
        die "could not stage owner record for $name"
}

snap_read_index() {
    local source=$1 destination=$2 line name seen=0
    local prefix='^[[:blank:]]*SNAPPER_CONFIGS[[:blank:]]*='
    local assignment='^[[:blank:]]*SNAPPER_CONFIGS[[:blank:]]*=[[:blank:]]*"([a-z0-9_ -]*)"([[:blank:]]*(#.*)?)$'
    local empty_assignment='^[[:blank:]]*SNAPPER_CONFIGS[[:blank:]]*=[[:blank:]]*(#.*)?$'
    local -a names=() original=()
    local -A present=()
    local tail=''
    if [[ -f $source ]]; then
        while IFS= read -r line || [[ -n $line ]]; do
            if [[ $line =~ $prefix ]]; then
                (( seen == 0 )) || die 'multiple SNAPPER_CONFIGS assignments'
                seen=1
                if [[ $line =~ $assignment ]]; then
                    tail=${BASH_REMATCH[2]}
                    read -r -a original <<< "${BASH_REMATCH[1]}"
                elif [[ ! $line =~ $empty_assignment ]]; then
                    die 'cannot safely parse SNAPPER_CONFIGS'
                fi
            fi
        done < "$source"
    fi
    for name in "${original[@]}" "${S_NAME[@]}"; do
        [[ $name =~ ^[a-z][a-z0-9_-]*$ ]] || die "invalid Snapper config name $name"
        if [[ -z ${present[$name]+exists} ]]; then
            names+=("$name")
            present[$name]=1
        fi
    done
    index_names=("${original[@]}")
    if [[ -f $source ]]; then
        while IFS= read -r line || [[ -n $line ]]; do
            if [[ $line =~ $prefix ]]; then
                printf 'SNAPPER_CONFIGS="%s"%s\n' "${names[*]}" "$tail"
            else
                printf '%s\n' "$line"
            fi
        done < "$source" > "$destination"
    else
        : > "$destination"
    fi
    if (( ! seen )); then
        printf 'SNAPPER_CONFIGS="%s"\n' "${names[*]}" >> "$destination"
    fi
}

snap_check_config_conflicts() {
    local root=$1 state=$2 name path value timer unit_state i other
    declare -A managed=() registered=() sources=()
    for i in "${!S_NAME[@]}"; do
        managed["${S_NAME[i]}"]=1
        sources["${M_PATH[S_SOURCE[i]]}"]=1
    done
    for path in "$state"/config.*; do
        [[ -e $path || -L $path ]] || continue
        name=${path##*/config.}
        [[ -n ${managed[$name]+exists} ]] ||
            die "previously managed Snapper config $name was removed from the declaration; migrate it separately"
    done
    for name in "${index_names[@]}"; do
        [[ -z ${registered[$name]+exists} ]] || die "duplicate Snapper config registration $name"
        registered[$name]=1
        [[ -n ${managed[$name]+exists} || -f $root/etc/snapper/configs/$name ]] ||
            die "registered Snapper config $name is missing"
    done

    needs_timeline=0
    for value in "${S_TIMELINE[@]}"; do
        if [[ $value == yes ]]; then
            needs_timeline=1
        fi
    done
    new_create=0
    new_cleanup=0
    if (( needs_timeline )); then
        for timer in timeline cleanup; do
            unit_state=$(systemctl --root="$root" is-enabled "snapper-$timer.timer" 2>/dev/null) || :
            case "$unit_state" in
                enabled) ;;
                masked*) die "snapper-$timer.timer is masked in the installation root" ;;
                *)
                    if [[ $timer == timeline ]]; then new_create=1; else new_cleanup=1; fi ;;
            esac
        done
    fi
    local root_assignment='^[[:blank:]]*SUBVOLUME[[:blank:]]*=[[:blank:]]*"([^"]+)"[[:blank:]]*(#.*)?$'
    local assignment='^[[:blank:]]*(TIMELINE_CREATE|TIMELINE_CLEANUP|NUMBER_CLEANUP|EMPTY_PRE_POST_CLEANUP)[[:blank:]]*=[[:blank:]]*"(no|yes)"[[:blank:]]*(#.*)?$'
    local -A policy=()
    for path in "$root"/etc/snapper/configs/*; do
        [[ -e $path || -L $path ]] || continue
        name=${path##*/}
        [[ -z ${managed[$name]+exists} ]] || continue
        snap_require_file "$path"
        policy=()
        other=''
        while IFS= read -r value || [[ -n $value ]]; do
            if [[ $value =~ $root_assignment ]]; then
                other=${BASH_REMATCH[1]}
            fi
            if [[ $value =~ $assignment ]]; then
                policy["${BASH_REMATCH[1]}"]=${BASH_REMATCH[2]}
            fi
        done < "$path"
        [[ -n $other && $other == /* && -z ${sources[$other]+exists} ]] ||
            die "cannot safely use existing Snapper config $name alongside the declared sources"
        if [[ -n ${registered[$name]+exists} ]]; then
            if (( new_create )) && [[ ${policy[TIMELINE_CREATE]-} != no ]]; then
                die "enabling the Snapper timeline would affect unmanaged configuration $name"
            fi
            if (( new_cleanup )) && [[ ${policy[TIMELINE_CLEANUP]-} != no ||
                ${policy[NUMBER_CLEANUP]-} != no || ${policy[EMPTY_PRE_POST_CLEANUP]-} != no ]]; then
                die "enabling Snapper cleanup would affect unmanaged configuration $name"
            fi
        fi
    done
}



# Translate fstab escapes without interpreting other backslash syntax.
snap_decode_swap_source() {
    local raw=$1 output='' byte escaped
    while [[ $raw == *\\* ]]; do
        output+=${raw%%\\*}
        raw=${raw#*\\}
        [[ ${raw:0:3} =~ ^[0-7]{3}$ ]] || return 1
        byte=$((8#${raw:0:3}))
        (( byte == 9 || byte >= 32 && byte <= 255 && byte != 127 )) || return 1
        printf -v escaped '%b' "\\0${raw:0:3}"
        output+=$escaped
        raw=${raw:3}
    done
    printf '%s%s\n' "$output" "$raw"
}

snap_swap_device_uuid() {
    local device=$1 details key value kind='' uuid=''
    [[ -b $device ]] || return 1
    details=$(blkid -p -s TYPE -s UUID -o export -- "$device") || return 1
    while IFS='=' read -r key value; do
        case "$key" in
            TYPE) kind=$value ;;
            UUID) uuid=$value ;;
        esac
    done <<< "$details"
    [[ $kind == swap && $uuid =~ ^[[:xdigit:]]{8}(-[[:xdigit:]]{4}){3}-[[:xdigit:]]{12}$ ]] ||
        return 1
    printf 'UUID=%s\n' "${uuid,,}"
}

snap_swap_source_identity() {
    local raw=$1 root=$2 source device uuid
    source=$(snap_decode_swap_source "$raw") || return 1
    case "$source" in
        UUID=*)
            uuid=${source#UUID=}
            if [[ $uuid == \"*\" ]]; then uuid=${uuid:1:-1}; fi
            [[ $uuid =~ ^[[:xdigit:]]{8}(-[[:xdigit:]]{4}){3}-[[:xdigit:]]{12}$ ]] ||
                return 1
            printf 'UUID=%s\n' "${uuid,,}"
            ;;
        LABEL=*|PARTLABEL=*|PARTUUID=*)
            # Do not let blkid use cached tags or select the first of duplicate labels.
            device=$(blkid -c /dev/null -t "$source" -o device) || return 1
            [[ $device == /* && $device != *$'\n'* ]] || return 1
            snap_swap_device_uuid "$device"
            ;;
        /*)
            [[ $source != */../* && $source != */.. ]] || return 1
            source=$(realpath --canonicalize-missing --no-symlinks -- "$source") || return 1
            if [[ $source == /dev/* ]]; then
                snap_swap_device_uuid "$source"
            else
                # A regular swapfile in the target is separate from block swap.
                [[ -n $root && -f $root$source && ! -L $root$source ]] || return 1
                [[ $(realpath -e -- "$root$source") == "$root$source" ]] || return 1
                printf 'file:%s\n' "$raw"
            fi
            ;;
        *) return 1 ;;
    esac
}

snap_swap_aliases() {
    local wanted=$1 existing=$2 root=$3 sources raw identity
    # Any existing swap entry is irrelevant when the layout declares none.
    if ! LC_ALL=C awk '$1 !~ /^#/ && $3 == "swap" { found = 1 } END { exit !found }' "$wanted"; then
        return 0
    fi
    sources=$(LC_ALL=C awk '$1 !~ /^#/ && $3 == "swap" && !seen[$1]++ { print $1 }' "$existing") ||
        die 'could not read existing fstab swap sources'
    while IFS= read -r raw; do
        [[ -n $raw ]] || continue
        identity=$(snap_swap_source_identity "$raw" "$root") ||
            die "cannot identify existing swap source $raw; resolve it before merging fstab"
        printf '%s\t%s\n' "$raw" "$identity"
    done <<< "$sources"
}


# Match fstab fields without executing or mounting entries.
snap_merge_fstab() {
    local wanted=$1 existing=$2 begin=$3 end=$4 write=$5 root=${6-} aliases
    aliases=$(snap_swap_aliases "$wanted" "$existing" "$root") || return 1
    LC_ALL=C awk -v begin="$begin" -v end="$end" -v change="$write" '
        function fail(message) { print "fstab: " message > "/dev/stderr"; failed = 1; exit 1 }
        function order_options(raw, type, set, parts, n, i, j, value, ordered, output, main) {
            n = split(raw, parts, ",")
            for (i = 1; i <= n; i++) {
                value = parts[i]
                if (value == "" || value == "defaults" || value == "rw" || type == "swap" && value == "sw") continue
                if (value ~ /^subvol=\//) sub(/^subvol=\//, "subvol=", value)
                main = value
                sub(/=.*/, "", main)
                if (main in set) fail("option specified more than once: " main)
                set[main] = 1
                for (j = ordered; j > 0 && parts[j] > value; j--) parts[j+1] = parts[j]
                parts[j+1] = value
                ordered++
            }
            for (i = 1; i <= ordered; i++) output = output "," parts[i]
            return output
        }
        function fields(line, cols) {
            sub(/^[[:blank:]]+/, "", line)
            sub(/[[:blank:]]+#.*/, "", line)
            sub(/[[:blank:]]+$/, "", line)
            return split(line, cols, /[[:blank:]]+/)
        }
        function decoded(raw, i, ch, octal, byte, output) {
            for (i = 1; i <= length(raw); i++) {
                ch = substr(raw, i, 1)
                if (ch == "\\") {
                    octal = substr(raw, i+1, 3)
                    if (octal !~ /^[0-7][0-7][0-7]$/) fail("unrecognized fstab escape: " raw)
                    byte = 64 * substr(octal, 1, 1) + 8 * substr(octal, 2, 1) + substr(octal, 3, 1)
                    if (byte < 32 && byte != 9 || byte == 127 || byte > 255)
                        fail("unsupported control character in fstab field: " raw)
                    ch = sprintf("%c", byte)
                    i += 3
                }
                output = output ch
            }
            return output
        }
        function normalized_path(path, parts, n, i, output) {
            if (path !~ /^\//) {
                if (path != "none") fail("non-absolute mountpoint: " path)
                return path
            }
            n = split(path, parts, "/")
            for (i = 1; i <= n; i++) {
                if (parts[i] == "..") fail("ambiguous parent traversal in mountpoint: " path)
                if (parts[i] != "" && parts[i] != ".") output = output "/" parts[i]
            }
            return (output == "" ? "/" : output)
        }
        function source_identity(cols, source) {
            if (cols[3] != "swap") return decoded(cols[1])
            if (cols[1] in swap_id) return swap_id[cols[1]]
            source = decoded(cols[1])
            if (source ~ /^UUID=/) return "UUID=" tolower(substr(source, 6))
            return source
        }
        function key(cols) {
            if (cols[3] == "swap") return "swap " source_identity(cols)
            return normalized_path(decoded(cols[2]))
        }
        function spec(cols, count, set) {
            count = cols[3]
            return source_identity(cols) "\t" count "\t" order_options(cols[4], count, set) "\t" \
                (cols[5] + 0) "\t" (cols[6] + 0)
        }
        FILENAME == ARGV[1] {
            if (NF > 0) {
                split($0, alias, "\t")
                swap_id[alias[1]] = alias[2]
            }
            next
        }
        FILENAME == ARGV[2] {
            n = fields($0, field)
            if (n != 6) fail("invalid generated entry")
            if (field[3] == "swap") declared_swap = 1
            target = key(field)
            if (target in expected) fail("generated duplicate " target)
            expected[target] = spec(field)
            layout[++entries] = target
            wanted_line[target] = $0
            next
        }
        $0 == begin {
            if (open_block || found_block) fail("duplicate managed block")
            open_block = found_block = 1
            next
        }
        $0 == end {
            if (!open_block) fail("orphaned end marker")
            open_block = 0
            next
        }
        /^[[:blank:]]*(#|$)/ {
            if (!open_block) print
            next
        }
        {
            n = fields($0, field)
            if (n < 3 || n > 6) fail("could not parse line " FNR)
            if (field[3] == "swap" && !declared_swap) {
                if (open_block) fail("stale managed swap entry")
                print
                next
            }
            target = key(field)
            if (target in expected) {
                if ((n >= 5 && field[5] !~ /^[0-9]+$/) || (n == 6 && field[6] !~ /^[0-9]+$/))
                    fail("invalid dump or pass number for " target)
                if (seen[target]++) fail("multiple entries for " target)
                if (spec(field) != expected[target]) fail("conflicting entry for " target)
                if (!open_block) external[target] = 1
            } else if (open_block) {
                fail("stale managed entry for " target)
            }
            if (!open_block) print
        }
        END {
            if (failed) exit 1
            if (open_block) fail("unterminated managed block")
            for (i = 1; i <= entries; i++) {
                target = layout[i]
                if (!change && !seen[target]) fail("missing " target " (use --write-fstab to add entries)")
                if (change && !external[target]) {
                    if (!wrote++) print begin
                    print wanted_line[target]
                }
            }
            if (wrote) print end
        }
    ' <(printf '%s\n' "$aliases") "$wanted" "$existing"
}

snap_fstab_block() {
    LC_ALL=C awk -v begin="$2" -v end="$3" '
        $0 == begin { in_block = 1 }
        in_block { print }
        $0 == end { in_block = 0 }
    ' "$1"
}

snap_plan_fstab() {
    local root=$1 work=$2 state=$3 write=$4
    local source="$root/etc/fstab" record="$state/fstab" current wanted
    local begin="# BEGIN dotm disk $HOST" end="# END dotm disk $HOST"
    local -a previous=()
    snap_require_file "$source"
    snap_require_file "$record"
    if [[ ! -f $source ]]; then
        source=/dev/null
    fi
    emit_fstab > "$work/layout.fstab" || die 'could not export fstab'
    snap_fstab_block "$source" "$begin" "$end" > "$work/previous.fstab" ||
        die 'could not read the managed fstab block'
    current=-
    if [[ -s $work/previous.fstab ]]; then
        current=$(snap_digest "$work/previous.fstab")
    fi
    if [[ -f $record ]]; then
        mapfile -t previous < "$record" || die 'could not read owner record for fstab'
        [[ $current == "${previous[0]-}" || $current == "${previous[1]-}" ]] ||
            die 'the managed fstab block was edited; reconcile it before setup'
    elif [[ $current != - ]]; then
        die 'the target has a managed fstab block without an ownership record'
    fi
    snap_merge_fstab "$work/layout.fstab" "$source" "$begin" "$end" "$write" "$root" > "$work/fstab" ||
        die 'could not verify or merge the target fstab'
    if (( write )); then
        snap_fstab_block "$work/fstab" "$begin" "$end" > "$work/next.fstab" ||
            die 'could not read the planned fstab block'
        wanted=-
        if [[ -s $work/next.fstab ]]; then
            wanted=$(snap_digest "$work/next.fstab")
        fi
        printf '%s\n%s\n' "$current" "$wanted" > "$work/fstab.pending"
        printf '%s\n' "$wanted" > "$work/fstab.owner"
    fi
}

snap_check_root() {
    local root=$1 item
    # The packaged arch-chroot evaluates a quoted root path during API filesystem setup.
    [[ $root != *"'"* ]] || die "setup root path may not contain an apostrophe"
    for item in etc etc/conf.d etc/snapper etc/snapper/configs etc/pacman.d \
        etc/pacman.d/gnupg etc/systemd etc/systemd/system \
        etc/systemd/system/timers.target.wants usr usr/bin usr/lib \
        usr/lib/systemd usr/lib/systemd/system var var/lib var/lib/pacman \
        var/lib/pacman/local var/lib/dotm-disk var/lib/dotm-disk/backups; do
        snap_require_dir "$root/$item"
    done
    for item in dev proc sys run tmp; do
        [[ ! -L $root/$item && -d $root/$item ]] || die "missing safe chroot directory $root/$item"
    done
    for item in usr/bin/bash usr/bin/pacman usr/lib/os-release var/log/pacman.log; do
        snap_require_file "$root/$item"
    done
    [[ -x $root/usr/bin/bash && -x $root/usr/bin/pacman && -d $root/var/lib/pacman/local ]] ||
        die "install base Arch Linux before running setup with root $root"
    awk '/^ID="?arch"?$/ { arch=1 } END { exit !arch }' "$root/usr/lib/os-release" ||
        die "expected an Arch Linux installation at $root"
}

snap_validate_live_tools() {
    local tool
    for tool in arch-chroot unshare systemctl tar awk btrfs blkid realpath findmnt flock base64 \
        sha256sum uname stat mktemp find chmod chown rm mv cmp cp mkdir cat diff; do
        command -v "$tool" >/dev/null || die "Snapper setup needs $tool on the live installer"
    done
    [[ $(uname -m) == x86_64 ]] || die 'Snapper payload targets Arch Linux x86_64'
}

setup_snapper() {
    _setup_snapper 0 "$@"
}

setup_installed_snapper() {
    _setup_snapper 1 "$1" 0 1 "$2"
}

_setup_snapper() (
    local packages_ready=$1
    shift
    local root=$1 plan=$2 write=$3 state="$1/var/lib/dotm-disk" reinstall_state=${4:-}
    local work i name value lock confirmed explicit_root=0
    local needs_timeline=0 new_create=0 new_cleanup=0
    local -a index_names=()
    umask 077
    snap_validate_live_tools
    if [[ $reinstall_state ]]; then reinstall_check_complete "$reinstall_state"; fi
    snap_check_root "$root"
    exec {lock}<"$root" || die "could not open the target root $root"
    flock -n "$lock" || die "another Snapper setup is using $root"
    work=$(mktemp -d) || die 'could not create a Snapper setup workspace'
    trap 'rm -rf -- "$work"' EXIT
    if (( ! packages_ready )); then
        mkdir "$work/packages" || die 'could not create a package workspace'
        snap_unpack "$work/packages"
        for i in "${!SNAP_REQUIRED_NAME[@]}"; do
            printf '%s\t%s\n' "${SNAP_REQUIRED_NAME[i]}" "${SNAP_REQUIRED_VERSION[i]}"
        done > "$work/packages/required"
        for i in "${!SNAP_PKG_NAME[@]}"; do
            printf '%s\t%s\t%s\n' "${SNAP_PKG_NAME[i]}" "${SNAP_PKG_VERSION[i]}" "${SNAP_PKG_FILENAME[i]}"
        done > "$work/packages/packages"
        : > "$work/packages/dependencies"
        if (( ${#SNAP_DEPENDENCIES[@]} )); then
            printf '%s\n' "${SNAP_DEPENDENCIES[@]}" > "$work/packages/dependencies" ||
                die 'could not stage Arch dependency requirements'
        fi
    fi

    for value in "${M_PATH[@]}"; do
        if [[ $value == / ]]; then explicit_root=1; fi
    done
    printf 'Snapper setup for %s in the mounted Arch root %s (%s)\n' \
        "$HOST" "$root" "$(findmnt -n -o SOURCE --mountpoint "$root")"
    if (( ! plan && ! explicit_root )); then
        value="SETUP $root $HOST"
        printf 'Type %s to configure this Arch installation: ' "$value" > /dev/tty ||
            die 'an interactive terminal is required to confirm the installation root'
        IFS= read -r confirmed < /dev/tty && [[ $confirmed == "$value" ]] ||
            die 'installation root confirmation cancelled'
    fi
    local global="$root/etc/conf.d/snapper"
    snap_require_file "$global"
    for i in "${!S_NAME[@]}"; do
        snap_plan_config "$root" "$work" "$state" "$i"
    done
    snap_read_index "$global" "$work/index"
    snap_check_config_conflicts "$root" "$state"
    snap_plan_fstab "$root" "$work" "$state" "$write"
    if (( ! packages_ready )); then
        snap_package_run "$root" "$work/packages" plan ||
            die 'offline package validation failed before changes. Correct the target baseline and retry setup.'
    fi
    if (( plan )); then
        printf 'Snapper configuration plan for %s\n' "$root"
        for i in "${!S_NAME[@]}"; do
            printf '  %s from %s; timeline=%s\n' \
                "${S_NAME[i]}" "${M_PATH[S_SOURCE[i]]}" "${S_TIMELINE[i]}"
        done
        if (( needs_timeline )); then
            printf '%s\n' '  Enable the timeline and cleanup timers'
        fi
        if (( write )); then
            local original_fstab="$root/etc/fstab" diff_status=0
            [[ -f $original_fstab ]] || original_fstab=/dev/null
            diff -u -- "$original_fstab" "$work/fstab" || diff_status=$?
            (( diff_status < 2 )) || die 'could not show the proposed fstab diff'
        fi
        return 0
    fi

    if (( ! packages_ready )); then
        snap_package_run "$root" "$work/packages" install ||
            die 'offline package installation failed. Review pacman output and retry setup.'
        printf 'Arch package transaction completed. Configuring Snapper for %s.\n' "$HOST" >&2
    fi
    snap_check_root "$root"
    [[ -x $root/usr/bin/snapper && -d $root/etc/conf.d && -d $root/etc/snapper/configs ]] ||
        die 'installed package did not provide the expected Snapper paths'
    snap_require_file "$global"
    snap_read_index "$global" "$work/index"
    snap_check_config_conflicts "$root" "$state"
    snap_plan_fstab "$root" "$work" "$state" "$write"
    mkdir -p -- "$state" "$state/backups" || die 'could not create private Snapper setup state'
    if (( write )); then
        snap_replace "$work/fstab.pending" "$state/fstab" ""
        snap_replace "$work/fstab" "$root/etc/fstab" "$state/backups/fstab"
        snap_replace "$work/fstab.owner" "$state/fstab" ""
    fi
    for i in "${!S_NAME[@]}"; do
        name=${S_NAME[i]}
        snap_plan_config "$root" "$work" "$state" "$i"
        snap_replace "$work/pending.$name" "$state/config.$name" ""
        snap_replace "$work/config.$name" "$root/etc/snapper/configs/$name" "$state/backups/config.$name"
        snap_replace "$work/owner.$name" "$state/config.$name" ""
        if [[ -f $work/history.$name ]]; then
            snap_replace "$work/history.$name" "$state/history.$name" ""
        fi
    done
    snap_replace "$work/index" "$global" "$state/backups/snapper-index"

    snap_chroot "$root" /usr/bin/snapper --no-dbus list-configs ||
        die 'Snapper global verification failed. Inspect the output and retry setup.'
    for name in "${S_NAME[@]}"; do
        snap_chroot "$root" /usr/bin/snapper --no-dbus -c "$name" list ||
            die "Snapper could not access configuration $name. Correct the cause and retry setup."
    done
    if (( needs_timeline )); then
        systemctl --root="$root" enable snapper-timeline.timer snapper-cleanup.timer ||
            die 'could not enable the Snapper timers in the installation root'
    fi
    printf 'Snapper setup completed in %s.\n' "$root"
)
