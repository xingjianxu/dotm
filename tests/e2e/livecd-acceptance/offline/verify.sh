# shellcheck shell=bash
source "$here/checks.sh"

verify() (
    local command root_snapshot home_snapshot bundle hash size result unit fs subvolume
    check_isolation
    [[ ! -e /run/archiso && $(< /proc/sys/kernel/hostname) == t2offline ]]
    [[ -z $(lsblk -dn -o TYPE | awk '$1 == "rom" {print}') ]]
    read -r fs subvolume < <(findmnt -rn -M / -o FSTYPE,FSROOT)
    [[ $fs == btrfs && $subvolume == /@root ]]
    [[ $(findmnt -n -M /boot -o FSTYPE) == vfat ]]
    [[ $(findmnt -n -M /home -o FSROOT) == /@home ]]
    [[ $(findmnt -n -M /.snapshots -o FSROOT) == /@root_snapshots ]]
    [[ $(findmnt -n -M /home/.snapshots -o FSROOT) == /@home_snapshots ]]
    check_root_subvolumes /
    grep -Eq '(^| )rootflags=[^ ]*subvol=@root( |,|$)' /proc/cmdline
    grep -Fx linux "/usr/lib/modules/$(uname -r)/pkgbase"
    uname -r
    bootctl status --no-pager
    check_version / "$here"
    check_repository /etc/dotm HEAD
    (cd / && dotm config | grep -F /etc/dotm | grep -F '系统工作区')
    pacman -Q jq ruby ruby-erb
    [[ ! -e /root/hosts ]]
    [[ ! -e /var/lib/dotm/install-resources && ! -e "$here/fixture-pass" ]]
    [[ -z $(find /etc/systemd/system /usr/lib/systemd/system -iname '*dotm*install*' -print -quit) ]]
    [[ $(stat -c '%u:%g:%a' /etc/dotm/.current/age.txt) == 0:0:600 ]]
    for unit in serial-getty@ttyS0.service dotm-t2-offline.service nftables.service; do
        systemctl is-enabled "$unit"
    done
    systemctl is-active dotm-t2-offline.service
    systemctl is-active nftables.service
    nft -s list ruleset | tee /run/t2-offline-nft.txt
    grep -F 'hook input' /run/t2-offline-nft.txt
    [[ -e /run/dotm-t2-offline-active && ! -e /var/tmp/dotm-t2-skipped ]]
    [[ $(< /var/tmp/dotm-t2-initialize) == initialize && $(< /var/tmp/dotm-t2-retry) == retry ]]
    [[ $(id -u t2rust) == 12345 && $(id -g t2rust) == 982 ]]
    [[ $(stat -c '%u:%g' /home/t2rust) == 12345:982 ]]
    [[ $(stat -c '%u:%g:%a' /home/t2rust/t2-note) == 12345:982:640 ]]
    root_snapshot=$(< "$here/root-snapshot")
    home_snapshot=$(< "$here/home-snapshot")
    snapper --no-dbus list-configs | tee /run/t2-offline-snapper.txt
    grep -Eq '^root[[:space:]|]+/[[:space:]]*$' /run/t2-offline-snapper.txt
    grep -Eq '^home[[:space:]|]+/home[[:space:]]*$' /run/t2-offline-snapper.txt
    grep -Fx 'root before reinstall' "/.snapshots/$root_snapshot/snapshot/root/dotm-t2-old-root"
    grep -Fx 'home before reinstall' "/home/.snapshots/$home_snapshot/snapshot/t2rust/t2-note"
    btrfs property get -ts "/.snapshots/$root_snapshot/snapshot" ro | grep -Fx 'ro=true'
    btrfs property get -ts "/home/.snapshots/$home_snapshot/snapshot" ro | grep -Fx 'ro=true'
    pacman -Qm hello
    /usr/bin/hello
    cd /
    runuser -u t2rust -- rustc +1.100.1 --version | grep -E '^rustc 1[.]100[.]1 '
    runuser -u t2rust -- rustup run 1.100.1 rustfmt --version
    runuser -u t2rust -- rustup target list --toolchain 1.100.1 --installed | grep -Fx wasm32-unknown-unknown
    runuser -u t2rust -- bash -ec '
        work=$(mktemp -d)
        trap '\''rm -rf -- "$work"'\'' EXIT
        printf "pub fn probe() {}\n" | rustc +1.100.1 --target wasm32-unknown-unknown \
            --crate-type lib -o "$work/wasm-probe.rlib" -
        test -s "$work/wasm-probe.rlib"
    '
    assert_data_marker

    bundle=$here/ordinary-bundle.tar.zst
    hash=$(sha256sum < "$bundle" | cut -d ' ' -f1)
    size=$(stat -c %s -- "$bundle")
    for command in plan apply; do
        result=/run/t2-offline-$command.json
        { printf '{"frame_version":1,"expect_sha256":"%s","bundle_size":%s,"delete_decisions":[]}\n' "$hash" "$size"
          cat -- "$bundle"; } | dotm __target --mode "$command" --json > "$result"
        jq -e --arg command "$command" '.command == $command and (.hosts | length == 1) and
            (.hosts[0] | .host == "t2offline" and .exit_code == 0 and (.will_bind | not) and
            (.actions | length == 0) and (.changes | all(.change == "unchanged")))' "$result"
        jq -c '.command as $command | .hosts[0] |
            {command:$command,host,exit_code,will_bind,actions:(.actions|length),
            changes:([.changes[] | select(.change != "unchanged")]|length)}' "$result"
    done
    printf 'T2-VERIFY-OK offline\n'
)
