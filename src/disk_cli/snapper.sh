
# Snapper is installed only by the explicit setup subcommand.
snapper_requirements() {
    printf '%s\n' \
        'Snapper 载荷: base64, sha256sum, uname, stat, mktemp' \
        'Snapper 配置（LiveCD）: arch-chroot, unshare, systemctl, tar, awk, btrfs, blkid, findmnt, flock, find, diff, cmp, coreutils' \
        'Snapper 配置（已挂载的 Arch x86_64 目标系统）: Bash, pacman, 可信 pacman 密钥环, GnuPG, bsdtar, tar, mount, coreutils'
}

snap_digest() {
    local record
    record=$(sha256sum < "$1") || die "无法计算 $1 的摘要"
    printf '%s\n' "${record%% *}"
}

snap_unpack() {
    local output=$1 index file
    for index in "${!SNAP_FILES[@]}"; do
        file="$output/${SNAP_FILES[index]}"
        snap_payload "$index" > "$file" || die "内嵌归档损坏: ${SNAP_FILES[index]}"
        [[ $(stat -c %s -- "$file") == "${SNAP_FILE_SIZE[index]}" ]] ||
            die "内嵌文件大小不匹配: ${SNAP_FILES[index]}"
        [[ $(snap_digest "$file") == "${SNAP_FILE_SHA[index]}" ]] ||
            die "内嵌文件 SHA-256 校验失败: ${SNAP_FILES[index]}"
    done
}

snapper_preflight() (
    local work
    snap_validate_live_tools
    work=$(mktemp -d) || die '无法暂存内嵌 Arch 软件包'
    trap 'rm -rf -- "$work"' EXIT
    snap_unpack "$work"
    printf '已校验 %s 个内嵌 Arch 软件包，目标版本与签名信任将在 setup 阶段核验。\n' \
        "${#SNAP_PKG_NAME[@]}" >&2
)

# Executed in a private mount/network namespace inside the target Arch system.
snap_target_transaction() {
    set -Eeuo pipefail
    export PATH=/usr/bin LC_ALL=C
    umask 077
    local mode=$1 work name release archive installed status filesize available bytes=0
    local -a packages=() options=() dependencies=()
    target_error() { printf 'Snapper 配置: %s\n' "$*" >&2; exit 1; }

    # arch-chroot binds the live /run. Hide its sockets before starting package tools.
    mount -t tmpfs -o mode=0755,nodev,nosuid tmpfs /run
    if [[ $(findmnt -n -o FSTYPE --mountpoint /tmp) != tmpfs ]]; then
        target_error 'arch-chroot 必须提供基于内存的 tmpfs /tmp'
    fi
    work=$(mktemp -d /tmp/dotm-disk.XXXXXXXX)
    tar -xf - -C "$work" --no-same-owner --no-same-permissions
    printf '%s\n' \
        '[options]' 'Architecture = x86_64' 'CheckSpace' 'SigLevel = Required TrustedOnly' \
        'LocalFileSigLevel = Required TrustedOnly' > "$work/pacman.conf"
    mkdir "$work/cache"
    options=(--config "$work/pacman.conf" --cachedir "$work/cache" --noconfirm --color never)
    [[ ! -e /var/lib/pacman/db.lck ]] || target_error '目标系统 pacman 正忙'
    while IFS=$'\t' read -r name release; do
        installed=$(pacman "${options[@]}" -Q "$name") ||
            target_error "缺少基线软件包: $name $release"
        [[ $installed == "$name $release" ]] ||
            target_error "预期基线软件 $name $release，实际为 $installed"
    done < "$work/required"
    if [[ -s $work/packages ]]; then
        [[ -f /etc/pacman.d/gnupg/trustdb.gpg ]] || target_error '缺少 pacman 信任数据库'
        mkdir -m 0700 "$work/gpg"
        cp -L -- /etc/pacman.d/gnupg/trustdb.gpg "$work/gpg/"
        for name in pubring.gpg pubring.kbx; do
            if [[ -f /etc/pacman.d/gnupg/$name ]]; then
                cp -L -- "/etc/pacman.d/gnupg/$name" "$work/gpg/"
            fi
        done
        [[ -f $work/gpg/pubring.gpg || -f $work/gpg/pubring.kbx ]] ||
            target_error '缺少 pacman 公钥环'
        options+=(--gpgdir "$work/gpg")
    fi

    while IFS=$'\t' read -r name release archive; do
        archive="$work/$archive"
        status=$(gpg --no-options --batch --no-auto-key-retrieve --no-auto-check-trustdb \
            --homedir "$work/gpg" --status-fd 1 --verify "$archive.sig" "$archive") ||
            target_error "软件包签名无效: ${archive##*/}"
        if ! awk '/^\[GNUPG:\] TRUST_(FULLY|ULTIMATE) / { trusted = 1 } END { exit !trusted }' <<< "$status"; then
            target_error "软件包签名密钥不受信任: ${archive##*/}"
        fi
        installed=$(pacman "${options[@]}" -Qp "$archive") ||
            target_error "软件包归档无效: ${archive##*/}"
        [[ $installed == "$name $release" ]] ||
            target_error "归档 ${archive##*/} 不包含预期版本 $name $release"
        if installed=$(pacman "${options[@]}" -Q "$name" 2>/dev/null); then
            [[ $installed == "$name $release" ]] ||
                target_error "拒绝变更已安装软件包版本: $installed → $name $release"
            continue
        fi
        filesize=$(bsdtar -xOf "$archive" .PKGINFO | awk '$1 == "size" && $2 == "=" { print $3 }')
        [[ $filesize =~ ^[0-9]{1,12}$ ]] || target_error "无法获取 $name 的安装大小"
        bytes=$((bytes + 10#$filesize))
        packages+=("$archive")
    done < "$work/packages"
    mapfile -t dependencies < "$work/dependencies"
    if (( ${#packages[@]} == 0 )); then
        if (( ${#dependencies[@]} )); then
            pacman "${options[@]}" -T -- "${dependencies[@]}" ||
                target_error '已预装的 Snapper 依赖不满足软件包清单要求'
        fi
        printf 'Snapper 软件包版本已与载荷一致。\n'
        return 0
    fi

    # Check the principal installation filesystem even during download-only validation.
    available=$(df -B1 --output=avail -- /usr | awk 'NR == 2 { print $1 }')
    [[ $available =~ ^[0-9]+$ && $available -ge $bytes ]] ||
        target_error '目标系统 /usr 可用空间不足以安装 Arch 软件包'
    if [[ $mode == plan ]]; then
        mkdir "$work/db"
        cp -a -- /var/lib/pacman/local "$work/db/"
        pacman "${options[@]}" --dbpath "$work/db" --logfile "$work/pacman.log" \
            -Uw --needed -- "${packages[@]}"
    else
        pacman "${options[@]}" -U --needed -- "${packages[@]}"
        while IFS=$'\t' read -r name release archive; do
            installed=$(pacman "${options[@]}" -Q "$name")
            [[ $installed == "$name $release" ]] || target_error "安装 $name $release 失败"
        done < "$work/packages"
        if (( ${#dependencies[@]} )); then
            pacman "${options[@]}" -T -- "${dependencies[@]}" ||
                target_error '已安装的 Snapper 依赖不满足软件包清单要求'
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
    [[ ! -e $path || -d $path ]] || die "预期为目录: $path"
}

snap_require_file() {
    local path=$1
    assert_safe_path "${path%/*}"
    [[ ! -L $path && ( ! -e $path || -f $path ) ]] || die "预期为普通文件: $path"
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
    tmp=$(mktemp -- "${target%/*}/.dotm-disk.XXXXXXXX") || die "无法暂存 $target"
    if ! cp -- "$source" "$tmp"; then
        rm -f -- "$tmp"
        die "无法写入 $target 的替换内容"
    fi
    if [[ -e $target ]]; then
        if [[ -n $backup ]]; then
            local backup_path
            backup_path=$(mktemp -- "$backup.XXXXXXXX") || {
                rm -f -- "$tmp"
                die "无法为 $target 创建备份文件"
            }
            if ! cp --preserve=mode,ownership,timestamps -- "$target" "$backup_path"; then
                rm -f -- "$tmp" "$backup_path"
                die "无法备份 $target"
            fi
        fi
        if ! chown --reference="$target" -- "$tmp" || ! chmod --reference="$target" -- "$tmp"; then
            rm -f -- "$tmp"
            die "无法保留 $target 的属主和权限"
        fi
    fi
    if ! mv -fT -- "$tmp" "$target"; then
        rm -f -- "$tmp"
        die "无法替换 $target"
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
        die "无法识别 $1 处的 Btrfs 子卷"
    [[ $result =~ ^[[:xdigit:]]{8}(-[[:xdigit:]]{4}){3}-[[:xdigit:]]{12}$ ]] ||
        die "$1 处缺少 Btrfs 子卷 UUID"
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
        die "$source_path 处缺少源文件系统标识"
    [[ $filesystem =~ ^[[:xdigit:]]{8}(-[[:xdigit:]]{4}){3}-[[:xdigit:]]{12}$ ]] ||
        die "$name 缺少 Btrfs 文件系统 UUID"
    [[ $(findmnt -n -o UUID --mountpoint "$store_path") == "$filesystem" ]] ||
        die "$name 的源与快照存储必须位于同一 Btrfs 文件系统"
    [[ $(stat -c '%u:%g:%a' -- "$store_path") == 0:0:700 ]] ||
        die "快照存储 $store_path 必须归 root 所有且权限为 0700"
    source_uuid=$(snap_subvolume_uuid "$source_path") || die "无法识别 $name 的源子卷"
    store_uuid=$(snap_subvolume_uuid "$store_path") || die "无法识别 $name 的快照存储子卷"
    identity=$(printf '%s\t%s\t%s\t%s\t%s' "$HOST" "$name" "$filesystem" "$source_uuid" "$store_uuid")

    snap_emit_config "$i" > "$work/config.$name" || die "无法暂存 $name 的配置"
    wanted=$(snap_digest "$work/config.$name")
    current=$(snap_hash_or_absent "$old")
    if [[ ${reinstall_state:-} && ( -e $reinstall_state/snapper.$name || -L $reinstall_state/snapper.$name ) ]]; then
        grant=$(reinstall_snapper_grant "$reinstall_state" "$name" "$identity" "$store_path") || exit $?
        old_identity=${grant%%$'\n'*}
        read -r -a parents <<< "${grant#*$'\n'}"
        printf '%s\n' "$identity" "${parents[@]}" > "$work/history.$name" ||
            die "无法暂存 $name 的 Snapper 历史记录"
    fi
    if [[ -f $record ]]; then
        mapfile -t previous < "$record" || die "无法读取 $name 的归属记录"
        if [[ ${previous[0]-} != "$identity" ]]; then
            [[ $old_identity && ${previous[0]-} == "$old_identity" ]] ||
                die "$name 的源或存储标识已变化，请单独迁移"
        fi
        [[ $current == "${previous[1]-}" || $current == "${previous[2]-}" ||
            ( $old_identity && $current == - ) ]] ||
            die "既有 Snapper 配置 $name 已在 dotm 之外被修改"
    else
        backup_files=$(find "$store_path" -mindepth 1 -maxdepth 1 -print -quit) ||
            die "无法检查 $name 的快照存储目录"
        [[ ! $backup_files || $old_identity ]] || die "拒绝接管 $name 的非空快照存储"
        [[ $current == - || $current == "$wanted" ]] ||
            die "Snapper 配置 $name 已存在且内容不一致"
    fi
    printf '%s\n%s\n%s\n' "$identity" "$current" "$wanted" > "$work/pending.$name" ||
        die "无法暂存 $name 的归属记录"
    printf '%s\n%s\n' "$identity" "$wanted" > "$work/owner.$name" ||
        die "无法暂存 $name 的归属记录"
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
                (( seen == 0 )) || die '存在多条 SNAPPER_CONFIGS 赋值'
                seen=1
                if [[ $line =~ $assignment ]]; then
                    tail=${BASH_REMATCH[2]}
                    read -r -a original <<< "${BASH_REMATCH[1]}"
                elif [[ ! $line =~ $empty_assignment ]]; then
                    die '无法安全解析 SNAPPER_CONFIGS'
                fi
            fi
        done < "$source"
    fi
    for name in "${original[@]}" "${S_NAME[@]}"; do
        [[ $name =~ ^[a-z][a-z0-9_-]*$ ]] || die "无效的 Snapper 配置名 $name"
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
            die "原受管 Snapper 配置 $name 已从声明中移除，请单独迁移"
    done
    for name in "${index_names[@]}"; do
        [[ -z ${registered[$name]+exists} ]] || die "Snapper 配置 $name 重复注册"
        registered[$name]=1
        [[ -n ${managed[$name]+exists} || -f $root/etc/snapper/configs/$name ]] ||
            die "已注册的 Snapper 配置 $name 缺失"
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
                masked*) die "安装根中的 snapper-$timer.timer 已被屏蔽（masked）" ;;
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
            die "既有 Snapper 配置 $name 与已声明源冲突，无法安全共存"
        if [[ -n ${registered[$name]+exists} ]]; then
            if (( new_create )) && [[ ${policy[TIMELINE_CREATE]-} != no ]]; then
                die "启用 Snapper 时间线定时器会影响未受管配置 $name"
            fi
            if (( new_cleanup )) && [[ ${policy[TIMELINE_CLEANUP]-} != no ||
                ${policy[NUMBER_CLEANUP]-} != no || ${policy[EMPTY_PRE_POST_CLEANUP]-} != no ]]; then
                die "启用 Snapper 清理定时器会影响未受管配置 $name"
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
        die '无法读取既有 fstab 中的交换区来源'
    while IFS= read -r raw; do
        [[ -n $raw ]] || continue
        identity=$(snap_swap_source_identity "$raw" "$root") ||
            die "无法识别既有交换区来源 $raw；请在合并 fstab 前处理"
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
                if (main in set) fail("挂载选项重复指定: " main)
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
                    if (octal !~ /^[0-7][0-7][0-7]$/) fail("无法识别的 fstab 转义序列: " raw)
                    byte = 64 * substr(octal, 1, 1) + 8 * substr(octal, 2, 1) + substr(octal, 3, 1)
                    if (byte < 32 && byte != 9 || byte == 127 || byte > 255)
                        fail("fstab 字段包含不受支持的控制字符: " raw)
                    ch = sprintf("%c", byte)
                    i += 3
                }
                output = output ch
            }
            return output
        }
        function normalized_path(path, parts, n, i, output) {
            if (path !~ /^\//) {
                if (path != "none") fail("非绝对路径挂载点: " path)
                return path
            }
            n = split(path, parts, "/")
            for (i = 1; i <= n; i++) {
                if (parts[i] == "..") fail("挂载点包含父目录跳转: " path)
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
            if (n != 6) fail("生成的 fstab 条目无效")
            if (field[3] == "swap") declared_swap = 1
            target = key(field)
            if (target in expected) fail("生成的 fstab 存在重复条目: " target)
            expected[target] = spec(field)
            layout[++entries] = target
            wanted_line[target] = $0
            next
        }
        $0 == begin {
            if (open_block || found_block) fail("受管区块重复")
            open_block = found_block = 1
            next
        }
        $0 == end {
            if (!open_block) fail("多余的受管区块结束标记")
            open_block = 0
            next
        }
        /^[[:blank:]]*(#|$)/ {
            if (!open_block) print
            next
        }
        {
            n = fields($0, field)
            if (n < 3 || n > 6) fail("无法解析第 " FNR " 行")
            if (field[3] == "swap" && !declared_swap) {
                if (open_block) fail("受管区块中存在过期的交换区条目")
                print
                next
            }
            target = key(field)
            if (target in expected) {
                if ((n >= 5 && field[5] !~ /^[0-9]+$/) || (n == 6 && field[6] !~ /^[0-9]+$/))
                    fail(target " 的 dump 或 pass 数值无效")
                if (seen[target]++) fail(target " 存在重复条目")
                if (spec(field) != expected[target]) fail(target " 的条目与声明冲突")
                if (!open_block) external[target] = 1
            } else if (open_block) {
                fail("受管区块中存在过期条目: " target)
            }
            if (!open_block) print
        }
        END {
            if (failed) exit 1
            if (open_block) fail("受管区块未闭合")
            for (i = 1; i <= entries; i++) {
                target = layout[i]
                if (!change && !seen[target]) fail("缺少条目 " target "（可使用 --write-fstab 写入）")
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
    emit_fstab > "$work/layout.fstab" || die '无法导出 fstab'
    snap_fstab_block "$source" "$begin" "$end" > "$work/previous.fstab" ||
        die '无法读取受管 fstab 区块'
    current=-
    if [[ -s $work/previous.fstab ]]; then
        current=$(snap_digest "$work/previous.fstab")
    fi
    if [[ -f $record ]]; then
        mapfile -t previous < "$record" || die '无法读取 fstab 的归属记录'
        [[ $current == "${previous[0]-}" || $current == "${previous[1]-}" ]] ||
            die '受管 fstab 区块已被手动修改，请在执行 setup 前先处理'
    elif [[ $current != - ]]; then
        die '目标系统存在缺少归属记录的受管 fstab 区块'
    fi
    snap_merge_fstab "$work/layout.fstab" "$source" "$begin" "$end" "$write" "$root" > "$work/fstab" ||
        die '无法校验或合并目标 fstab'
    if (( write )); then
        snap_fstab_block "$work/fstab" "$begin" "$end" > "$work/next.fstab" ||
            die '无法读取计划写入的 fstab 区块'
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
    [[ $root != *"'"* ]] || die 'setup 安装根目录路径不能包含单引号'
    for item in etc etc/conf.d etc/snapper etc/snapper/configs etc/pacman.d \
        etc/pacman.d/gnupg etc/systemd etc/systemd/system \
        etc/systemd/system/timers.target.wants usr usr/bin usr/lib \
        usr/lib/systemd usr/lib/systemd/system var var/lib var/lib/pacman \
        var/lib/pacman/local var/lib/dotm var/lib/dotm/snapper var/lib/dotm/snapper/backups; do
        snap_require_dir "$root/$item"
    done
    if [[ -d $root/var/lib/dotm ]]; then
        [[ $(stat -c '%u:%g %a' -- "$root/var/lib/dotm") == '0:0 755' ]] ||
            die 'dotm 状态目录必须由 root:root 所有，权限为 0755'
    fi
    if [[ -d $root/var/lib/dotm/snapper ]]; then
        [[ $(stat -c '%u:%g %a' -- "$root/var/lib/dotm/snapper") == '0:0 700' ]] ||
            die 'Snapper 状态目录必须由 root:root 所有，权限为 0700'
    fi
    for item in dev proc sys run tmp; do
        [[ ! -L $root/$item && -d $root/$item ]] || die "缺少安全的 chroot 目录 $root/$item"
    done
    for item in usr/bin/bash usr/bin/pacman usr/lib/os-release var/log/pacman.log; do
        snap_require_file "$root/$item"
    done
    [[ -x $root/usr/bin/bash && -x $root/usr/bin/pacman && -d $root/var/lib/pacman/local ]] ||
        die "请先在 $root 中安装基础 Arch Linux，再运行 setup"
    awk '/^ID="?arch"?$/ { arch=1 } END { exit !arch }' "$root/usr/lib/os-release" ||
        die "$root 不是有效的 Arch Linux 安装系统"
}

snap_validate_live_tools() {
    local tool
    for tool in arch-chroot unshare systemctl tar awk btrfs blkid realpath findmnt flock base64 \
        sha256sum uname stat mktemp find chmod chown rm mv cmp cp mkdir cat diff; do
        command -v "$tool" >/dev/null || die "Snapper 配置在 LiveCD 环境中需要工具 $tool"
    done
    [[ $(uname -m) == x86_64 ]] || die 'Snapper 载荷仅支持 Arch Linux x86_64'
}

setup_snapper() {
    _setup_snapper 0 "$@"
}

setup_installed_snapper() {
    _setup_snapper 1 "$1" 0 0 "$2"
}

_setup_snapper() (
    local packages_ready=$1
    shift
    local root=$1 plan=$2 write=$3 state="$1/var/lib/dotm/snapper" reinstall_state=${4:-}
    local work i name value lock confirmed explicit_root=0
    local needs_timeline=0 new_create=0 new_cleanup=0
    local -a index_names=()
    umask 077
    snap_validate_live_tools
    if [[ $reinstall_state ]]; then reinstall_check_complete "$reinstall_state"; fi
    snap_check_root "$root"
    exec {lock}<"$root" || die "无法打开目标根目录 $root"
    flock -n "$lock" || die "另一 Snapper 配置进程正在占用 $root"
    work=$(mktemp -d) || die '无法创建 Snapper 配置工作目录'
    trap 'rm -rf -- "$work"' EXIT
    if (( ! packages_ready )); then
        mkdir "$work/packages" || die '无法创建软件包暂存目录'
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
                die '无法暂存 Arch 依赖清单'
        fi
    fi

    for value in "${M_PATH[@]}"; do
        if [[ $value == / ]]; then explicit_root=1; fi
    done
    printf '将在已挂载的 Arch 根目录 %s（%s）中为主机 %s 配置 Snapper\n' \
        "$root" "$(findmnt -n -o SOURCE --mountpoint "$root")" "$HOST"
    if (( ! plan && ! explicit_root )); then
        printf '确认在 %s 上为主机 %s 配置 Snapper？[y/N] ' "$root" "$HOST" > /dev/tty ||
            die '确认安装根目录需要交互终端'
        IFS= read -r confirmed < /dev/tty && [[ ${confirmed,,} == y || ${confirmed,,} == yes ]] ||
            die '已取消安装根目录确认'
    fi
    local global="$root/etc/conf.d/snapper"
    snap_require_file "$global"
    for i in "${!S_NAME[@]}"; do
        snap_plan_config "$root" "$work" "$state" "$i"
    done
    snap_read_index "$global" "$work/index"
    snap_check_config_conflicts "$root" "$state"
    if (( ! packages_ready )); then
        snap_plan_fstab "$root" "$work" "$state" "$write"
        snap_package_run "$root" "$work/packages" plan ||
            die '离线软件包预检失败，尚未改动系统。请修正目标基线后重试。'
    fi
    if (( plan )); then
        printf '%s 的 Snapper 配置预览\n' "$root"
        for i in "${!S_NAME[@]}"; do
            printf '  %s 源自 %s；时间线=%s\n' \
                "${S_NAME[i]}" "${M_PATH[S_SOURCE[i]]}" "${S_TIMELINE[i]}"
        done
        if (( needs_timeline )); then
            printf '%s\n' '  启用时间线与清理定时器'
        fi
        if (( write )); then
            local original_fstab="$root/etc/fstab" diff_status=0
            [[ -f $original_fstab ]] || original_fstab=/dev/null
            diff -u -- "$original_fstab" "$work/fstab" || diff_status=$?
            (( diff_status < 2 )) || die '无法显示计划写入的 fstab 差异'
        fi
        return 0
    fi

    if (( ! packages_ready )); then
        snap_package_run "$root" "$work/packages" install ||
            die '离线软件包安装失败。请检查 pacman 输出后重试。'
        printf 'Arch 软件包事务已完成，正在为主机 %s 配置 Snapper。\n' "$HOST" >&2
    fi
    snap_check_root "$root"
    [[ -x $root/usr/bin/snapper && -d $root/etc/conf.d && -d $root/etc/snapper/configs ]] ||
        die '已安装的软件包缺少预期的 Snapper 路径'
    snap_require_file "$global"
    snap_read_index "$global" "$work/index"
    snap_check_config_conflicts "$root" "$state"
    if (( ! packages_ready )); then
        snap_plan_fstab "$root" "$work" "$state" "$write"
    fi
    if [[ ! -d ${state%/*} ]]; then
        mkdir -m 0755 -- "${state%/*}" || die '无法创建 dotm 状态目录'
    fi
    mkdir -p -- "$state" "$state/backups" || die '无法创建私有 Snapper 状态目录'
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
        die 'Snapper 全局验证失败。请检查输出后重试。'
    for name in "${S_NAME[@]}"; do
        snap_chroot "$root" /usr/bin/snapper --no-dbus -c "$name" list ||
            die "Snapper 无法访问配置 $name。请修正原因后重试。"
    done
    if (( needs_timeline )); then
        systemctl --root="$root" enable snapper-timeline.timer snapper-cleanup.timer ||
            die '无法在安装根目录启用 Snapper 定时器'
    fi
    printf '已在 %s 完成 Snapper 配置。\n' "$root"
)
