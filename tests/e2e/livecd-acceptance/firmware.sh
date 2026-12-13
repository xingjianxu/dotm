#!/usr/bin/env bash
set -Eeuo pipefail
umask 077
export LC_ALL=C

phase=${1:-}
scenario=${2:-}
host=t2$scenario
fixture=/root/t2
boot_config=/etc/dotm-install/boot.json
trap 'printf "%s %s failed at %s:%s (exit %s)\n" "$phase" "$scenario" "${BASH_SOURCE[0]##*/}" "$LINENO" "$?" >&2' ERR

case $scenario in
    online) strategy=systemd-boot-bls; layout=gpt; root_device=/dev/vda2 ;;
    bios) strategy=grub-bios; layout=dos; root_device=/dev/vda1 ;;
    *) printf 'Expected online or bios, got %s\n' "$scenario" >&2; exit 2 ;;
esac

prepare() (
    local dotm output workspace bundle
    [[ $EUID != 0 && -f /etc/arch-release && $(uname -m) == x86_64 ]]
    ruby --disable-gems -rerb -e 'abort "Ruby 3.4.x required" unless RUBY_VERSION.start_with?("3.4."); puts RUBY_VERSION'
    dotm=$(realpath -e -- "$1")
    output=$(realpath -m -- "$2")
    workspace=$(mktemp -d /var/tmp/dotm-t2-firmware.XXXXXXXX)
    trap 'rm -rf -- "$workspace"' EXIT
    # No encrypted identity is needed. The installer obtains root authorization
    # and the initial password directly from its controlling terminal.
    local unused_password
    IFS= read -r unused_password
    [[ $unused_password =~ ^[A-Za-z0-9._-]{16,128}$ ]]
    unset unused_password
    export HOME="$workspace/home" TMPDIR="$workspace/tmp"
    export XDG_CONFIG_HOME="$workspace/config" XDG_CACHE_HOME="$workspace/cache"
    export XDG_DATA_HOME="$workspace/data" XDG_STATE_HOME="$workspace/state"
    mkdir -m 0700 -- "$HOME" "$TMPDIR" "$workspace/hosts"
    cd -- "$workspace"
    cat > "hosts/$host.rb" <<RUBY
install do
  bootloader :auto
  kernel :linux
  dotm_channel :latest
end
use_module "system/base", hostname: "$host", kernel_modules: ["bridge"]
packages "jq"
systemd.enable "serial-getty@ttyS0.service", scope: :system
for_system do
  file "/etc/dotm-t2-firmware", content: "$host system\n", mode: 0o644
  systemd.service "dotm-t2-firmware.service", enabled: true do
    type "oneshot"
    exec_start ["/usr/bin/touch", "/run/dotm-t2-firmware-service"]
    service "RemainAfterExit" => true
    wanted_by "multi-user.target"
  end
  action "dotm-t2-firmware-skipped", watch: "/etc/dotm-t2-firmware", on_install: :skip,
    command: ["/usr/bin/touch", "/var/tmp/dotm-t2-firmware-skipped"]
end
RUBY
    local -a flags=(--no-identities)
    if [[ $scenario == online ]]; then
        cat >> "hosts/$host.rb" <<'RUBY'
disks do
  disk :system, device: :runtime, preset: :gpt_xfs, home: true, home_size: "6GiB"
end
use_module "network/networkmanager", connections: {
  uplink: { type: :ethernet, interface: "enp0s2" },
  manual: { type: :ethernet, interface: "enp0s9", autoconnect: false }
}
use_module "network/nftables", role: :host
RUBY
    else
        cat >> "hosts/$host.rb" <<'RUBY'
disks do
  disk :system, device: :runtime, preset: :mbr_xfs
end
RUBY
        flags+=(--offline)
    fi
    mkdir -- "$output"
    "$dotm" install generate --host "$host" --output "$output/install-$host.sh" "${flags[@]}"
    "$dotm" build --host "$host" > "$workspace/build.json"
    bundle=$(jq -er .path "$workspace/build.json")
    install -m 0600 -- "$bundle" "$output/ordinary-bundle.tar.zst"
    local -a artifacts=("install-$host.sh" ordinary-bundle.tar.zst)
    if [[ $scenario == bios ]]; then artifacts+=("install-$host.tar.zst"); fi
    (cd -- "$output" && sha256sum -- "${artifacts[@]}")
)

check_disks() {
    [[ $(lsblk -dn -o SERIAL /dev/vda) == DOTM-SYSTEM &&
       $(lsblk -dn -o SERIAL /dev/vdb) == DOTM-DATA &&
       $(lsblk -nr -o TYPE /dev/vdb) == disk ]]
    data_marker | cmp -s - <(python3 -c 'import sys; sys.stdout.buffer.write(b"\x5a" * 4096)')
}

data_marker() {
    dd if=/dev/vdb bs=4096 skip=256 count=1 status=none
}

check_network_devices() {
    local -a links=()
    mapfile -t links < <(ls /sys/class/net)
    if [[ $scenario == online ]]; then
        [[ ${links[*]} == 'enp0s2 lo' ]]
    else
        [[ ${links[*]} == lo ]]
    fi
}

disk_evidence() {
    local disk sectors
    for disk in "$@"; do
        # Write, discard and flush counters supplement both disk edge digests.
        awk -v disk="$disk" '{print disk, $5-$16, $7, $12, $14}' "/sys/block/$disk/stat"
        sectors=$(blockdev --getsz "/dev/$disk")
        {
            dd if="/dev/$disk" bs=512 count=8192 status=none
            dd if="/dev/$disk" bs=512 skip="$((sectors - 8192))" count=8192 status=none
        } | sha256sum
    done
}

check_mount() {
    [[ $(findmnt -rn -M "$1" -o SOURCE,FSTYPE) == "$2 $3" ]]
}

check_report() {
    local input=$1 report=$2 release=$3 commit=$4
    local mode=offline disabled='[]'
    if [[ $scenario == online ]]; then mode=online; disabled='["manual"]'; fi
    jq -e --arg host "$host" --arg mode "$mode" --arg strategy "$strategy" \
        --arg version "$release" --arg commit "$commit" --argjson disabled "$disabled" '
        .schema == 1 and .host == $host and .mode == $mode and .stage == "complete" and
        .status == "succeeded" and .boot_strategy == $strategy and .login_account == "root" and
        (.install_id | test("^[0-9a-f]{32}$")) and
        (.resource_manifest_sha256 | test("^[0-9a-f]{64}$")) and
        (.dotm | .git_sha == $commit and (.version + "-" + (.pkgrel | tostring)) == $version) and
        (.disks | length == 1 and .[0].name == "system" and .[0].device == "/dev/vda" and
            .[0].decision == "rebuild") and
        .network_autoconnect_disabled == $disabled and
        (.actions | any(.name == "dotm-t2-firmware-skipped" and .status == "skipped_install")) and
        (.services | any(.name == "dotm-t2-firmware.service" and .enabled == true and
            .enablement_status == "on_boot" and .running_status == "skipped_install"))
    ' "$report" >/dev/null
    if [[ $scenario == online ]]; then
        jq -e '
            (.actions | any(.name == "networkmanager-00-reload" and .status == "skipped_install")) and
            (.actions | any(.name == "reload-dotm-nftables" and .status == "skipped_install"))
        ' "$report" >/dev/null
    fi
    if grep -Fq -f "$input/fixture-pass" "$report" ||
        grep -Eq 'AGE-SECRET-KEY-|\$6\$[A-Za-z0-9./]+\$' "$report"; then
        printf 'Credential material appeared in the installer report\n' >&2
        return 1
    fi
    jq -c '{host,install_id,stage,status,mode,boot_strategy,resource_manifest_sha256,dotm,
        disks,network_autoconnect_disabled,actions,services}' "$report"
}

stage_target_checks() (
    local input=$1 work=$2 target
    target=$work/target
    mkdir -m 0700 -- "$target"
    mount -t xfs -- "$root_device" "$target"
    trap 'umount -- "$target"' EXIT
    [[ $(< "$target/etc/dotm-t2-firmware") == "$host system" ]]
    [[ $(stat -c '%a %u:%g' "$target/etc/dotm-t2-firmware") == '644 0:0' ]]
    [[ ! -e $target/run/dotm-t2-firmware-service && ! -e $target/var/tmp/dotm-t2-firmware-skipped ]]
    [[ $(arch-chroot "$target" pacman -Q dotm) == "dotm $(< "$input/expected-version")" ]]
    arch-chroot "$target" dotm --version
    install -d -m 0700 -- "$target$fixture"
    install -m 0600 -- "$input/firmware.sh" "$input/ordinary-bundle.tar.zst" \
        "$input/expected-sha" "$input/expected-version" "$target$fixture/"
    if [[ $scenario == online ]]; then
        local -a packages=("$input"/kernel/linux-*.pkg.tar.zst)
        local kernel=${packages[0]}
        [[ ${#packages[@]} == 1 && -f $kernel && -f $kernel.sig ]]
        install -d -m 0700 -- "$target$fixture/kernel"
        install -m 0600 -- "$kernel" "$kernel.sig" "$target$fixture/kernel/"
    fi
)

exercise() (
    local input script release commit work report
    input=$(realpath -e -- "$1")
    [[ $EUID == 0 && -f /etc/arch-release && -d /run/archiso ]]
    local medium
    medium=$(realpath -e /dev/disk/by-label/DOTMINPUT)
    [[ $(findmnt -rn -M "$input" -o SOURCE) == "$medium" ]]
    findmnt -rn -M "$input" -o OPTIONS | grep -qw ro
    check_disks
    check_network_devices
    [[ $(lsblk -nr -o TYPE /dev/vda) == disk && -z $(wipefs -n /dev/vda) ]]
    [[ -z $(command -v dotm || :) && -z $(ls -A /var/cache/pacman/pkg) ]]
    local mode=offline
    if [[ $scenario == online ]]; then
        [[ -d /sys/firmware/efi && ${DOTM_ARCH_SNAPSHOT:-} =~ ^[0-9]{4}-[0-9]{2}-[0-9]{2}$ ]]
        printf 'Arch snapshot %s\n' "$DOTM_ARCH_SNAPSHOT"
        mode=online
    else
        [[ ! -d /sys/firmware/efi && -f $input/install-$host.tar.zst ]]
    fi
    release=$(< "$input/expected-version")
    commit=$(< "$input/expected-sha")
    [[ $release =~ ^[A-Za-z0-9_.+]+-[0-9]+$ && $commit =~ ^[a-f0-9]{40}$ ]]
    script="$input/install-$host.sh"
    work=$(mktemp -d /tmp/dotm-t2-firmware.XXXXXXXX)
    report="$work/state/report.json"
    printf 'Firmware scenario evidence directory %s\n' "$work"
    lsblk -o NAME,SIZE,TYPE,SERIAL

    disk_evidence vda vdb > "$work/plan.before"
    bash "$script" plan "--$mode" --device system=/dev/vda
    disk_evidence vda vdb > "$work/plan.after"
    diff -u "$work/plan.before" "$work/plan.after"
    printf 'Plan exited zero with unchanged system and data disks\n'
    cat -- "$work/plan.after"
    disk_evidence vdb > "$work/data.before"

    python3 -B "$input/firmware/installer-pty.py" "$input/fixture-pass" "$host" \
        bash "$script" "--$mode" --device system=/dev/vda --work-dir "$work" --state "$work/state" |
        tee "$work/installer.log"
    check_report "$input" "$report" "$release" "$commit"
    [[ $(blkid -p -s PTTYPE -o value /dev/vda) == "$layout" ]]
    [[ $(lsblk -nro MOUNTPOINT /dev/vda) =~ ^[[:space:]]*$ ]]
    [[ $(blkid -p -s TYPE -o value "$root_device") == xfs ]]
    if [[ $scenario == online ]]; then
        [[ $(blkid -p -s TYPE -o value /dev/vda1) == vfat ]]
        [[ $(blkid -p -s LABEL -o value /dev/vda3) == HOME ]]
        [[ $(blkid -p -s TYPE -o value /dev/vda3) == xfs ]]
    else
        [[ ! -e /dev/vda2 ]]
    fi
    stage_target_checks "$input" "$work"
    disk_evidence vdb > "$work/data.after"
    diff -u "$work/data.before" "$work/data.after"
    check_disks
    printf 'Data disk unchanged and 4096-byte marker intact\n'
    cat -- "$work/data.after"
    lsblk -o NAME,TYPE,PTTYPE,FSTYPE,LABEL,UUID /dev/vda
    printf 'T2-EXERCISE-OK %s\n' "$scenario"
)

check_system() {
    [[ $EUID == 0 && -f /etc/arch-release && ! -e /run/archiso &&
       ! -e /dev/sr0 && ! -e /dev/sr1 && $(uname -n) == "$host" ]]
    [[ -z $(command -v ruby || :) && -z $(command -v gh || :) && ! -e /etc/dotm/hosts ]]
    [[ $(blkid -p -s PTTYPE -o value /dev/vda) == "$layout" ]]
    check_disks
    check_network_devices
    check_mount / "$root_device" xfs
    [[ $(< /etc/dotm-t2-firmware) == "$host system" ]]
    [[ $(stat -c '%a %u:%g' /etc/dotm-t2-firmware) == '644 0:0' ]]
    [[ -f /run/dotm-t2-firmware-service && ! -e /var/tmp/dotm-t2-firmware-skipped ]]
    systemctl is-active --quiet dotm-t2-firmware.service
    systemctl is-enabled --quiet dotm-t2-firmware.service
    [[ $(pacman -Q dotm) == "dotm $(< "$fixture/expected-version")" ]]
    [[ $(jq -er .boot.strategy "$boot_config") == "$strategy" ]]
    [[ $(< "/usr/lib/modules/$(uname -r)/pkgbase") == linux ]]
    [[ -d /sys/module/bridge ]]
    printf 'Independent boot of %s, kernel %s, signed product commit %s\n' \
        "$host" "$(uname -r)" "$(< "$fixture/expected-sha")"
    pacman -Q dotm linux
    dotm --version
}

check_online() {
    [[ -d /sys/firmware/efi ]]
    check_mount /boot /dev/vda1 vfat
    check_mount /home /dev/vda3 xfs
    local i profile up=no
    for i in {1..30}; do
        if [[ $(nmcli -g GENERAL.CONNECTION device show enp0s2) == uplink &&
              -n $(ip -o -4 addr show dev enp0s2 scope global) ]]; then
            up=yes
            break
        fi
        sleep 1
    done
    [[ $up == yes ]]
    ip -4 route show default dev enp0s2 | grep '^default '
    systemctl is-active --quiet NetworkManager.service
    systemctl is-active --quiet dotm-nftables.service
    for profile in uplink manual; do
        [[ $(stat -c '%a %u:%g' "/etc/NetworkManager/system-connections/50-dotm-$profile.nmconnection") == '600 0:0' ]]
    done
    [[ $(nmcli -g connection.autoconnect connection show manual) == no ]]
    nft list table inet dotm_filter
    bootctl status --no-pager
    findmnt -o SOURCE,FSTYPE,TARGET -M /
    findmnt -o SOURCE,FSTYPE,TARGET -M /boot
    findmnt -o SOURCE,FSTYPE,TARGET -M /home
}

check_bios() {
    [[ ! -d /sys/firmware/efi && ! -e /dev/vda2 ]]
    [[ $(findmnt -rn -T /boot -o SOURCE,FSTYPE,TARGET) == '/dev/vda1 xfs /' ]]
    [[ $(findmnt -rn -T /home -o SOURCE,FSTYPE,TARGET) == '/dev/vda1 xfs /' ]]
    pacman -Q grub
    local -a configs=(/boot/dotm-*/grub/grub.cfg)
    [[ ${#configs[@]} == 1 && -s ${configs[0]} ]]
    grub-script-check "${configs[0]}"
    grep -F 'insmod part_msdos' "${configs[0]}"
    findmnt -o SOURCE,FSTYPE,TARGET -M /
}

verify_ordinary() (
    local bundle=$fixture/ordinary-bundle.tar.zst operation hash size work
    work=$(mktemp -d /run/dotm-t2-ordinary.XXXXXXXX)
    trap 'rm -rf -- "$work"' EXIT
    hash=$(sha256sum < "$bundle")
    size=$(stat -c '%s' -- "$bundle")
    cd /
    for operation in plan apply; do
        {
            printf '{"frame_version":1,"expect_sha256":"%s","bundle_size":%s,"delete_decisions":[]}\n' \
                "${hash%% *}" "$size"
            cat -- "$bundle"
        } | dotm "$operation" --bundle - --json > "$work/$operation.json"
        jq -ce --arg op "$operation" --arg host "$host" '
            select(.command == $op and (.hosts | length == 1)) | .hosts[0] |
            select(.host == $host and .exit_code == 0 and (.will_bind | not) and
                (.actions | length == 0) and (.changes | length > 0 and all(.change == "unchanged"))) |
            {host,status,exit_code,will_bind,unchanged:(.changes | length),actions}
        ' "$work/$operation.json"
        [[ ! -e /var/tmp/dotm-t2-firmware-skipped ]]
    done
)

upgrade_kernel() {
    local -a packages=("$fixture"/kernel/linux-*.pkg.tar.zst)
    local kernel=${packages[0]} old new version path previous_image image
    [[ ${#packages[@]} == 1 && -f $kernel && -f $kernel.sig ]]
    old=$(pacman -Q linux)
    new=$(pacman -Qp -- "$kernel")
    version=${new#linux }
    [[ $new == 'linux '* && $(vercmp "$version" "${old#linux }") == 1 ]]
    previous_image=$(jq -er '.images.linux[0]' "$boot_config")
    path=$(pacman -Qlpq -- "$kernel" | sed -n 's@^/usr/lib/modules/\([^/]*\)/vmlinuz$@\1@p')
    [[ $path =~ ^[A-Za-z0-9_.+-]+$ && $path != "$(uname -r)" ]]
    pacman-key --verify "$kernel.sig"
    printf '[options]\nSigLevel = Required TrustedOnly\nLocalFileSigLevel = Required TrustedOnly\n' > "$fixture/pacman.conf"
    pacman -U --noconfirm --config "$fixture/pacman.conf" -- "$kernel"
    [[ $(pacman -Q linux) == "$new" ]]
    image=$(jq -er '.images.linux[0]' "$boot_config")
    [[ $image != "$previous_image" && $image == /boot/* ]]
    cmp -- "$image" "/usr/lib/modules/$path/vmlinuz"
    printf '%s\n' "$path" > "$fixture/updated-release"
    cat /proc/sys/kernel/random/boot_id > "$fixture/previous-boot-id"
    printf 'Signed kernel upgrade from %s to %s, next boot expects %s\n' "$old" "$new" "$path"
}

verify() {
    check_system
    if [[ $scenario == online ]]; then check_online; else check_bios; fi
    verify_ordinary
    if [[ $scenario == online ]]; then upgrade_kernel; fi
    printf 'T2-VERIFY-OK %s\n' "$scenario"
}

updated() {
    [[ $scenario == online ]]
    check_system
    check_online
    [[ $(uname -r) == "$(< "$fixture/updated-release")" &&
       $(< /proc/sys/kernel/random/boot_id) != "$(< "$fixture/previous-boot-id")" ]]
    printf 'T2-UPDATED-OK %s\n' "$scenario"
    uname -r
}

case $phase in
    prepare) [[ $# == 4 && $3 == /* && $4 == /* ]]; prepare "$3" "$4" ;;
    exercise) [[ $# == 3 && $3 == /* ]]; exercise "$3" ;;
    verify) [[ $# == 2 ]]; verify ;;
    updated) [[ $# == 2 ]]; updated ;;
    *) printf 'Expected prepare, exercise, verify or updated\n' >&2; exit 2 ;;
esac
