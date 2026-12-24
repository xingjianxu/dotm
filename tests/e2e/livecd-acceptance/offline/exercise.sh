# shellcheck shell=bash
source "$fixture/checks.sh"

disk_evidence() {
    local disk last
    for disk in "$@"; do
        # Whole-device writes, written sectors, discards, discarded sectors and flushes.
        awk -v disk="$disk" '{print disk, $5, $7, $12, $14, $16}' "/sys/block/$disk/stat"
        last=$(blockdev --getsz "/dev/$disk")
        { dd if="/dev/$disk" bs=512 count=8192 status=none
          dd if="/dev/$disk" bs=512 skip="$((last - 8192))" count=8192 status=none; } |
          sha256sum
    done
}

assert_disk_unchanged() {
    # Some virtio versions count a zero-sector flush as a completed write.
    diff -u <(awk 'NF == 6 {print $1,$3,$4,$5; next} {print}' "$1") \
            <(awk 'NF == 6 {print $1,$3,$4,$5; next} {print}' "$2")
    awk 'FNR == NR && NF == 6 {writes[$1]=$2; flushes[$1]=$6; next}
         NF == 6 && $2 != writes[$1] && $2 - writes[$1] != $6 - flushes[$1] {exit 1}' "$1" "$2"
}

launch() {
    local name=$1 mode=$2
    shift 2
    python3 "$fixture/terminal.py" "$work/$name.log" "$mode" "$@" < "$input/fixture-pass"
}

reject_unchanged() {
    local name=$1 mode=$2 diagnostic=$3 status=0
    shift 3
    disk_evidence vda vdb > "$work/$name.before"
    launch "$name" "$mode" "$@" || status=$?
    [[ $status -gt 0 && $status -lt 124 ]]
    grep -Ei -- "$diagnostic" "$work/$name.log"
    disk_evidence vda vdb > "$work/$name.after"
    assert_disk_unchanged "$work/$name.before" "$work/$name.after"
    printf 'T2 offline %s rejected (%s), disk write/discard counters and edge digests verified\n' "$name" "$status"
    cat -- "$work/$name.after"
}

subvolume_uuid() {
    btrfs subvolume show -- "$1" | awk '$1 == "UUID:" && NF == 2 {print $2}'
}

volume_identity() {
    local top=$1
    blkid -s UUID -o export /dev/vda1 /dev/vda2
    subvolume_identities "$top"
}

subvolume_identities() {
    local top=$1 sub
    for sub in @root @home @log @cache @root_snapshots @home_snapshots; do
        printf '%s ' "$sub"
        subvolume_uuid "$top/$sub"
    done
}

assert_unmounted() {
    local device
    for device in /dev/vda /dev/vda1 /dev/vda2 /dev/vdb; do
        if findmnt -rn -S "$device"; then
            printf 'Unexpected target mount for %s\n' "$device" >&2
            return 1
        fi
    done
    ! mountpoint -q /mnt
}

cleanup_exercise() {
    local status=$? path failed=0
    for path in "$work/top" "$work/target"; do
        if mountpoint -q -- "$path"; then
            umount -R -- "$path" || failed=1
        fi
    done
    if (( failed )); then
        printf 'T2 offline could not clean up guest mounts below %s\n' "$work" >&2
        exit 1
    fi
    rm -rf --one-file-system -- "$work"
    exit "$status"
}

check_report() {
    local report=$1
    python3 "$fixture/terminal.py" check-report "$report" < "$input/fixture-pass" || return
    jq -e --arg sha "$(< "$input/expected-sha")" --arg version "$(< "$input/expected-version")" \
        --arg bundle "$(sha256sum < "$input/ordinary-bundle.tar.zst" | cut -d ' ' -f1)" \
        '.schema == 1 and .host == "t2offline" and .mode == "offline" and
        .login_account == "root" and .boot_strategy == "systemd-boot-native" and
        .bundle_sha256 == $bundle and (.resource_manifest_sha256 | test("^[0-9a-f]{64}$")) and
        .dotm.git_sha == $sha and (.dotm.version + "-" + (.dotm.pkgrel | tostring)) == $version and
        (.install_id | test("^[0-9a-f]{32}$"))' "$report" >/dev/null
}

seed_snapshots() {
    local root=$1
    mount -t btrfs -o subvol=@root /dev/vda2 "$root"
    mount -t btrfs -o subvol=@home /dev/vda2 "$root/home"
    mount -t btrfs -o subvol=@root_snapshots /dev/vda2 "$root/.snapshots"
    mount -t btrfs -o subvol=@home_snapshots /dev/vda2 "$root/home/.snapshots"
    printf 'root before reinstall\n' > "$root/root/dotm-t2-old-root"
    printf 'home before reinstall\n' > "$work/home-marker"
    install -o 12345 -g 982 -m 0640 -- "$work/home-marker" "$root/home/t2rust/t2-note"
    arch-chroot "$root" /usr/bin/snapper --no-dbus -c root create --read-only --print-number \
        --description 'T2 root before reinstall' > "$work/root-snapshot"
    arch-chroot "$root" /usr/bin/snapper --no-dbus -c home create --read-only --print-number \
        --description 'T2 home before reinstall' > "$work/home-snapshot"
    umount -R -- "$root"
}

preserved_identity() {
    local top=$1 root_snapshot=$2 home_snapshot=$3
    sfdisk --dump /dev/vda
    blkid -s UUID -o export /dev/vda2
    subvolume_identities "$top" | awk '$1 != "@root"'
    local snapshot path
    for snapshot in "$top/@root_snapshots/$root_snapshot/snapshot" "$top/@home_snapshots/$home_snapshot/snapshot"; do
        subvolume_uuid "$snapshot"
        btrfs property get -ts "$snapshot" ro
        sha256sum < "${snapshot%/snapshot}/info.xml"
    done
    for path in "$top/@home/t2rust/t2-note" \
        "$top/@root_snapshots/$root_snapshot/snapshot/root/dotm-t2-old-root" \
        "$top/@home_snapshots/$home_snapshot/snapshot/t2rust/t2-note"; do
        stat -c '%i %u:%g %a' "$path"
        sha256sum < "$path"
    done
}

exercise() (
    local input work media id rc name diagnostic old_root new_root root_snapshot home_snapshot
    input=$(realpath -e -- "$1")
    check_isolation
    [[ -d /run/archiso && $(lsblk -nr -o TYPE /dev/vda) == disk && $(lsblk -nr -o TYPE /dev/vdb) == disk ]]
    [[ -z $(command -v dotm) && -z $(command -v age) && -z $(command -v hello) ]]
    [[ -z $(find /var/cache/pacman/pkg -maxdepth 1 -type f -name '*.pkg.tar.*' -print -quit) ]]
    [[ ! -e /etc/dotm && ! -e /var/lib/dotm/install-resources && ! -e /root/hosts ]]
    [[ $(findmnt -n -M /run -o FSTYPE) == tmpfs ]]
    media=$(findmnt -rn -M "$input" -o SOURCE)
    [[ $media == /dev/sr[0-9]* && -b $media && $(lsblk -dn -o TYPE "$media") == rom ]]
    [[ $(blkid -s LABEL -o value "$media") == DOTMINPUT ]]
    findmnt -rn -M "$input" -o OPTIONS | grep -qw ro
    (cd -- "$input" && sha256sum --strict -c fixtures.sha256)
    assert_unmounted
    assert_data_marker

    work=$(mktemp -d /run/dotm-t2-offline.XXXXXXXX)
    mkdir -- "$work/top" "$work/target"
    trap cleanup_exercise EXIT
    trap 'printf "T2 offline exercise error at line %s\n" "$LINENO" >&2' ERR
    local -a installer=(bash "$input/install-t2offline.sh")
    local -a bind=(--offline --device system=/dev/vda)
    local -a options=("${bind[@]}" --work-dir "$work")
    local -a selection=(--rebuild system/root/@root --rebuild system/esp --keep system/root/@home
                         --keep system/root/@root_snapshots --keep system/root/@home_snapshots)
    local state=$work/first reinstall=$work/reinstall

    disk_evidence vdb > "$work/data.before"
    disk_evidence vda vdb > "$work/blank"
    launch blank-plan unlock "${installer[@]}" plan --unlock "${bind[@]}"
    grep -F -- "dotm Git 提交: $(< "$input/expected-sha")" "$work/blank-plan.log"
    grep -F -- "dotm 渠道: latest，版本: $(< "$input/expected-version")" "$work/blank-plan.log"
    grep -F 'AUR 来源: hello ' "$work/blank-plan.log"
    grep -F 'Rust 来源: 1.100.1 ' "$work/blank-plan.log"
    grep -F '引导策略: systemd-boot-native' "$work/blank-plan.log"
    grep -F '工作区私钥与引用密文: 已验证' "$work/blank-plan.log"
    disk_evidence vda vdb > "$work/after-plan"
    assert_disk_unchanged "$work/blank" "$work/after-plan"

    printf 'deliberately damaged resource\n' > "$work/damaged.tar.zst"
    reject_unchanged damaged-resource none '离线资源归档 SHA-256 校验失败' \
        "${installer[@]}" "${options[@]}" --resources "$work/damaged.tar.zst" --state "$work/damaged-state"
    reject_unchanged wrong-passphrase wrong '无法解锁工作区私钥' \
        "${installer[@]}" "${options[@]}" --state "$work/wrong-passphrase-state"
    reject_unchanged medium-selected unlock "$media 不是可用于 system 的整盘块设备" \
        "${installer[@]}" --offline --device "system=$media" --work-dir "$work" --state "$work/medium-state"

    for name in missing-dependency missing-libc wrong-version missing-capability; do
        case $name in
            missing-dependency) diagnostic='could not satisfy dependencies|unable to satisfy dependency.*boost-libs' ;;
            missing-libc) diagnostic='基础软件包事务不完整（缺少: glibc）' ;;
            wrong-version) diagnostic='资源清单与 ALPM 元数据不符: dotm' ;;
            missing-capability) diagnostic='dotm 发布包缺少所需能力' ;;
        esac
        python3 "$fixture/payload.py" "$name" "$input/install-t2offline.sh" \
            "$input/install-t2offline.tar.zst" "$work/$name.sh"
        reject_unchanged "$name" unlock "$diagnostic" \
            bash "$work/$name.sh" "${options[@]}" --state "$work/$name-state"
        case $name in
            missing-dependency)
                grep -Ei 'dependency.*boost-libs.*snapper|boost-libs.*dependency.*snapper' "$work/$name.log" ;;
            missing-libc)
                if grep -Ei 'resolving dependencies|warning: cannot resolve' "$work/$name.log"; then
                    printf 'The missing libc transaction reached ALPM dependency resolution\n' >&2
                    return 1
                fi ;;
        esac
        [[ ! -e $work/$name-state ]]
        rm -- "$work/$name.sh" "$work/$name.tar.zst"
    done
    [[ ! -e $work/damaged-state && ! -e $work/wrong-passphrase-state && ! -e $work/medium-state ]]
    reject_unchanged erase-cancelled cancel-erase 'dotm 磁盘: 已取消重装' \
        "${installer[@]}" "${options[@]}" --state "$work/cancel-state"
    [[ ! -e $work/cancel-state ]]
    assert_unmounted

    rc=0
    launch first-install install "${installer[@]}" "${options[@]}" --state "$state" || rc=$?
    [[ $rc -gt 0 && $rc -lt 124 ]]
    check_report "$state/report.json"
    jq -e '.stage == "configure" and .status == "failed" and
        any(.actions[]; .name == "a-t2-initialize" and .status == "succeeded") and
        any(.actions[]; .name == "z-t2-retry" and .status == "failed")' "$state/report.json"
    id=$(jq -er .install_id "$state/report.json")
    printf 'T2 offline induced action failure (%s), installation ID %s\n' "$rc" "$id"
    jq -c '{stage,status,install_id,actions}' "$state/report.json"

    assert_unmounted
    sfdisk --dump /dev/vda > "$work/first-gpt"
    mount -t btrfs -o ro,rescue=nologreplay,subvolid=5 /dev/vda2 "$work/top"
    volume_identity "$work/top" > "$work/after-failure.volumes"
    [[ $(< "$work/top/@home/dotm-t2-retry") == 'first attempt' ]]
    [[ $(< "$work/top/@root/var/tmp/dotm-t2-initialize") == initialize ]]
    stat -c '%u:%g:%i' "$work/top/@home/t2rust" > "$work/after-failure.home"
    local etc=$work/top/@root/etc
    local repository=$etc/dotm
    stat -c '%i' "$repository" > "$work/after-failure.repo"
    stat -c '%i:%u:%g:%a' "$repository/.current" > "$work/after-failure.current"
    sha256sum < "$repository/.current/age.txt" > "$work/after-failure.age"
    umount -- "$work/top"

    cp -- "$state/report.json" "$work/failed-report.json"
    reject_unchanged wrong-resume-device unlock '重装状态属于其他布局、设备绑定或受保护介质' \
        "${installer[@]}" --offline --device system=/dev/vdb --work-dir "$work" --state "$state" --resume
    cmp -- "$state/report.json" "$work/failed-report.json"

    mount -t btrfs -o subvolid=5 /dev/vda2 "$work/top"
    printf '%s\n' 'runtime state kept during resume' > "$repository/.current/resume-marker"
    umount -- "$work/top"
    for name in directory symlink; do
        mount -t btrfs -o subvolid=5 /dev/vda2 "$work/top"
        if [[ $name == directory ]]; then
            printf '%s\n' 'administrator data' > "$repository/marker"
        else
            mv -- "$repository" "$etc/acceptance-repo-original"
            ln -s acceptance-repo-original "$repository"
        fi
        stat -c '%i:%F' -- "$repository" > "$work/repo-conflict.before"
        umount -- "$work/top"
        reject_unchanged "resume-repo-$name" resume '/etc/dotm' \
            "${installer[@]}" "${options[@]}" --state "$state" --resume
        grep -F '冲突' "$work/resume-repo-$name.log"
        cmp -- "$state/report.json" "$work/failed-report.json"
        mount -t btrfs -o subvolid=5 /dev/vda2 "$work/top"
        cmp -- "$work/repo-conflict.before" <(stat -c '%i:%F' -- "$repository")
        if [[ $name == directory ]]; then
            [[ $(< "$repository/marker") == 'administrator data' ]]
            rm -- "$repository/marker"
        else
            [[ $(readlink -- "$repository") == acceptance-repo-original ]]
            rm -- "$repository"
            mv -- "$etc/acceptance-repo-original" "$repository"
        fi
        [[ $(< "$repository/.current/resume-marker") == 'runtime state kept during resume' ]]
        cmp -- "$work/after-failure.age" <(sha256sum < "$repository/.current/age.txt")
        umount -- "$work/top"
    done

    local key="$repository/.current/age.txt" failure
    for failure in mode hardlink symlink content; do
        mount -t btrfs -o subvolid=5 /dev/vda2 "$work/top"
        case $failure in
            mode) chmod 0640 "$key" ;;
            hardlink) ln -- "$key" "$key.extra" ;;
            symlink)
                mv -- "$key" "$key.original"
                ln -s -- age.txt.original "$key"
                ;;
            content)
                mv -- "$key" "$key.original"
                install -o root -g root -m 0600 /dev/null "$key"
                ;;
        esac
        stat -c '%i:%a:%h:%F' -- "$key" > "$work/key-conflict.before"
        umount -- "$work/top"
        reject_unchanged "resume-key-$failure" resume '目标系统工作区私钥不一致或权限不安全' \
            "${installer[@]}" "${options[@]}" --state "$state" --resume
        mount -t btrfs -o subvolid=5 /dev/vda2 "$work/top"
        cmp -- "$work/key-conflict.before" <(stat -c '%i:%a:%h:%F' -- "$key")
        case $failure in
            mode) chmod 0600 "$key" ;;
            hardlink) rm -- "$key.extra" ;;
            symlink|content) mv -T -- "$key.original" "$key" ;;
        esac
        cmp -- "$work/after-failure.age" <(sha256sum < "$key")
        umount -- "$work/top"
    done

    launch resume resume "${installer[@]}" "${options[@]}" --state "$state" --resume
    check_report "$state/report.json"
    jq -e --arg id "$id" '.install_id == $id and .stage == "complete" and .status == "succeeded" and
        any(.actions[]; .name == "a-t2-initialize" and .status == "already_succeeded") and
        any(.actions[]; .name == "z-t2-retry" and .status == "succeeded") and
        any(.actions[]; .name == "t2-skip" and .status == "skipped_install") and
        any(.services[]; .name == "dotm-t2-offline.service" and .enabled and .enablement_status == "on_boot")' "$state/report.json"
    assert_unmounted
    cmp -- "$work/first-gpt" <(sfdisk --dump /dev/vda)
    mount -t btrfs -o ro,rescue=nologreplay,subvolid=5 /dev/vda2 "$work/top"
    cmp -- "$work/after-failure.volumes" <(volume_identity "$work/top")
    cmp -- "$work/after-failure.home" <(stat -c '%u:%g:%i' "$work/top/@home/t2rust")
    cmp -- "$work/after-failure.repo" <(stat -c '%i' "$repository")
    cmp -- "$work/after-failure.current" <(stat -c '%i:%u:%g:%a' "$repository/.current")
    cmp -- "$work/after-failure.age" <(sha256sum < "$repository/.current/age.txt")
    [[ $(< "$repository/.current/resume-marker") == 'runtime state kept during resume' ]]
    [[ ! -e $repository/.current/builder-marker ]]
    [[ $(< "$work/top/@root/var/tmp/dotm-t2-retry") == retry ]]
    [[ $(< "$work/top/@root/var/tmp/dotm-t2-initialize") == initialize ]]
    [[ ! -e "$work/top/@root/var/tmp/dotm-t2-skipped" ]]
    check_version "$work/top/@root" "$input"
    printf 'T2 offline checks after resume and before taking snapshots\n'
    check_root_subvolumes "$work/top/@root"
    umount -- "$work/top"
    printf 'T2 offline resume kept installation ID and GPT, subvolume and HOME identities\n'
    cat -- "$work/after-failure.volumes"

    seed_snapshots "$work/target"
    root_snapshot=$(< "$work/root-snapshot")
    home_snapshot=$(< "$work/home-snapshot")
    [[ $root_snapshot =~ ^[1-9][0-9]*$ && $home_snapshot =~ ^[1-9][0-9]*$ ]]
    mount -t btrfs -o ro,rescue=nologreplay,subvolid=5 /dev/vda2 "$work/top"
    old_root=$(subvolume_uuid "$work/top/@root")
    printf 'T2 offline checks after taking snapshots\n'
    check_root_subvolumes "$work/top/@root"
    preserved_identity "$work/top" "$root_snapshot" "$home_snapshot" > "$work/preserved.before"
    umount -- "$work/top"

    reject_unchanged retain-esp unlock 'ESP' \
        "${installer[@]}" "${options[@]}" --rebuild system/root/@root --keep system/esp \
        --keep system/root/@home --keep system/root/@root_snapshots --keep system/root/@home_snapshots \
        --state "$work/keep-esp-state"
    [[ ! -e $work/keep-esp-state ]]
    local old_esp_uuid
    old_esp_uuid=$(blkid -s UUID -o value /dev/vda1)

    disk_evidence vda vdb > "$work/reinstall-plan.before"
    launch reinstall-plan unlock "${installer[@]}" plan --unlock "${bind[@]}" "${selection[@]}"
    grep -F "'/' '@root'（重建）" "$work/reinstall-plan.log"
    grep -F "'/home' '@home'（保留）" "$work/reinstall-plan.log"
    grep -F "'/.snapshots' '@root_snapshots'（保留）" "$work/reinstall-plan.log"
    grep -F "'/home/.snapshots' '@home_snapshots'（保留）" "$work/reinstall-plan.log"
    disk_evidence vda vdb > "$work/reinstall-plan.after"
    assert_disk_unchanged "$work/reinstall-plan.before" "$work/reinstall-plan.after"

    launch reinstall install "${installer[@]}" "${options[@]}" "${selection[@]}" --state "$reinstall"
    check_report "$reinstall/report.json"
    jq -e --arg id "$id" '.install_id != $id and .stage == "complete" and .status == "succeeded" and
        (.disks[0] | .decision == "keep" and
        ([.partitions[].decision] == ["rebuild", "keep"]) and
        ([.partitions[].mounts[] | select(.decision == "rebuild" and .subvolume == "@root")] | length == 1))' "$reinstall/report.json"
    assert_unmounted
    [[ $(blkid -s UUID -o value /dev/vda1) != "$old_esp_uuid" ]]
    mount -t btrfs -o ro,rescue=nologreplay,subvolid=5 /dev/vda2 "$work/top"
    new_root=$(subvolume_uuid "$work/top/@root")
    [[ $new_root && $old_root && $new_root != "$old_root" ]]
    [[ ! -e $work/top/@root/root/dotm-t2-old-root ]]
    grep -Fxq 'home before reinstall' "$work/top/@home/t2rust/t2-note"
    grep -Fxq 'root before reinstall' "$work/top/@root_snapshots/$root_snapshot/snapshot/root/dotm-t2-old-root"
    grep -Fxq 'home before reinstall' "$work/top/@home_snapshots/$home_snapshot/snapshot/t2rust/t2-note"
    preserved_identity "$work/top" "$root_snapshot" "$home_snapshot" > "$work/preserved.after"
    cmp -- "$work/preserved.before" "$work/preserved.after"
    umount -- "$work/top"
    printf 'T2 offline reinstall replaced @root %s with %s, reformatting ESP and preserving GPT, HOME and Snapper snapshots\n' "$old_root" "$new_root"
    cat -- "$work/preserved.after"
    jq -c '{stage,status,install_id,resource_manifest_sha256,dotm,disks,actions}' "$reinstall/report.json"

    mount -t btrfs -o subvol=@root /dev/vda2 "$work/target"
    local handoff=$work/target/root/t2
    install -d -m 0700 -- "$handoff"
    install -m 0600 -- "$input/offline.sh" "$input/ordinary-bundle.tar.zst" \
        "$input/expected-sha" "$input/expected-version" "$input/generator.sha256" \
        "$input/repository.sh" "$fixture/checks.sh" "$fixture/verify.sh" "$handoff/"
    printf '%s\n' "$root_snapshot" > "$handoff/root-snapshot"
    printf '%s\n' "$home_snapshot" > "$handoff/home-snapshot"
    grep -Fx '0:0:600' <(stat -c '%u:%g:%a' "$work/target/etc/dotm/.current/age.txt")
    [[ ! -e $work/target/var/lib/dotm/install-resources ]]
    umount -- "$work/target"
    assert_unmounted
    disk_evidence vdb > "$work/data.after"
    assert_disk_unchanged "$work/data.before" "$work/data.after"
    assert_data_marker
    printf 'T2-EXERCISE-OK offline\n'
)
