#!/usr/bin/env bash
set +x
set -euo pipefail
umask 077

repo=$(cd -- "$(dirname -- "$0")/../.." && pwd -P)
tools=$repo/tests/e2e/livecd-acceptance
lab=$repo/scripts/kvm/install-lab.sh
channel=$repo/scripts/release/channel.sh
root=${DOTM_LAB_ROOT:-/data/dotm}
export DOTM_LAB_ROOT=$root

die() {
    printf 'dotm LiveCD acceptance: %s\n' "$*" >&2
    exit 1
}

sha256() {
    local digest
    digest=$(sha256sum < "$1")
    printf '%s\n' "${digest%% *}"
}

usage() {
    die 'usage: bash tests/e2e/livecd-acceptance.sh <run-id> (1 to 24 lowercase letters, digits or hyphens)'
}

prepare_environment() {
    local name tool
    for name in INSTALL_ISO INSTALL_SHA256 DOTM_LIVECD_SSH_CONFIG DOTM_LIVECD_RELEASE_DIR \
                DOTM_LIVECD_PRODUCT_SHA DOTM_ARCH_SNAPSHOT; do
        [[ -n ${!name:-} ]] || die "$name must be set"
    done
    [[ $INSTALL_SHA256 =~ ^[a-fA-F0-9]{64}$ ]] || die 'INSTALL_SHA256 must be a SHA-256 digest'
    [[ $DOTM_LIVECD_PRODUCT_SHA =~ ^[a-f0-9]{40}$ ]] || die 'DOTM_LIVECD_PRODUCT_SHA must be a full Git SHA'
    [[ $DOTM_ARCH_SNAPSHOT =~ ^[0-9]{4}-[0-9]{2}-[0-9]{2}$ ]] || die 'DOTM_ARCH_SNAPSHOT must be YYYY-MM-DD'
    [[ $INSTALL_ISO == /* && -f $INSTALL_ISO ]] || die 'INSTALL_ISO must be an absolute path to a local image'
    [[ $DOTM_LIVECD_SSH_CONFIG == /* && -r $DOTM_LIVECD_SSH_CONFIG ]] ||
        die 'DOTM_LIVECD_SSH_CONFIG must be a readable absolute path'
    [[ $DOTM_LIVECD_RELEASE_DIR == /* && -d $DOTM_LIVECD_RELEASE_DIR ]] ||
        die 'DOTM_LIVECD_RELEASE_DIR must be an absolute path to verified release files'
    if [[ " ${cases[*]} " == *' offline '* ]]; then
        [[ ${DOTM_ARCH_AUR_CACHE:-} == /* ]] || die 'DOTM_ARCH_AUR_CACHE must name VM-A’s absolute cache path'
    fi
    if [[ " ${cases[*]} " == *' online '* ]]; then
        [[ ${DOTM_LIVECD_KERNEL:-} == /* && -f $DOTM_LIVECD_KERNEL && -f $DOTM_LIVECD_KERNEL.sig &&
           ${DOTM_LIVECD_KERNEL##*/} =~ ^linux-[0-9][a-zA-Z0-9._+-]*-x86_64\.pkg\.tar\.zst$ ]] ||
            die 'DOTM_LIVECD_KERNEL must name an absolute Arch x86_64 linux package with a local .sig'
    fi

    for tool in git gh jq python3 sha256sum realpath ssh tar zstd xorriso timeout; do
        command -v "$tool" >/dev/null || die "missing host tool $tool"
    done

    # Every selected scenario uses a real ISO and an existing local template.
    local firmware
    for firmware in uefi bios; do
        if [[ $firmware == uefi && " ${cases[*]} " == ' bios ' ||
              $firmware == bios && " ${cases[*]} " != *' bios '* ]]; then
            continue
        fi
        timeout 300 "$lab" check --firmware "$firmware" \
            --iso "$INSTALL_ISO" --iso-sha256 "$INSTALL_SHA256" > "$report/check-$firmware.json"
    done
}

prepare_release() {
    local supplied=$DOTM_LIVECD_RELEASE_DIR file commit manifest_name
    local packages
    git -C "$repo" merge-base --is-ancestor "$DOTM_LIVECD_PRODUCT_SHA" refs/remotes/origin/master ||
        die 'the selected signed product SHA is outside the known origin/master history'
    local product_paths=(. ':(exclude)tests/**' ':(exclude)docs/**')
    git -C "$repo" diff --quiet "$DOTM_LIVECD_PRODUCT_SHA" -- "${product_paths[@]}" &&
        [[ -z $(git -C "$repo" ls-files --others --exclude-standard -- "${product_paths[@]}") ]] ||
        die 'the working tree product files differ from the selected signed product SHA'

    for file in verified.json verified-index.json trusted-root.jsonl; do
        [[ -s $supplied/$file ]] || die "verified release file is missing: $file"
        cp -- "$supplied/$file" "$release_dir/$file"
    done
    mapfile -t packages < <(find "$supplied" -maxdepth 1 -type f -name 'dotm-*.pkg.tar.zst' -print)
    [[ ${#packages[@]} == 1 ]] || die 'expected exactly one dotm package in the verified release directory'
    package=$release_dir/${packages[0]##*/}
    cp -- "${packages[0]}" "$package"
    timeout 180 bash "$channel" verify latest "$release_dir/verified-index.json" \
        --trusted-root "$release_dir/trusted-root.jsonl" --require install-apply-v1 \
        --package "$package" > "$report/release.json"
    cmp -s <(jq -S . "$release_dir/verified.json") <(jq -S . "$report/release.json") ||
        die 'verified.json differs from the verified attestation'
    commit=$(jq -er .git_sha "$report/release.json")
    [[ $commit == "$DOTM_LIVECD_PRODUCT_SHA" ]] || die 'attested package Git SHA differs from the selected product SHA'
    expected_version=$(jq -er '"\(.version)-\(.pkgrel)"' "$report/release.json")
    package_sha=$(jq -er .sha256 "$report/release.json")
    manifest_name="dotm-$expected_version-x86_64.pkg.tar.zst"
    [[ ${package##*/} == "$manifest_name" ]] || die 'dotm package basename differs from the verified release'
    binary_sha=$(tar -xOf "$package" usr/bin/dotm | sha256sum)
    binary_sha=${binary_sha%% *}
    expected_cli=$(sed -nE '/^\[package\]/,/^\[/s/^version = "([^"]+)"$/\1/p' "$repo/Cargo.toml")
    [[ $expected_cli =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] || die 'cannot read the product CLI version'
    expected_cli+=" ($commit)"
    {
        printf 'test_checkout=%s\n' "$(git -C "$repo" rev-parse HEAD)"
        printf 'product_sha=%s\npackage_version=%s\nbinary_sha256=%s\ncli_version=%s\n' \
            "$commit" "$expected_version" "$binary_sha" "$expected_cli"
        printf 'arch_snapshot=%s\ninstaller_iso_sha256=%s\n' "$DOTM_ARCH_SNAPSHOT" "${INSTALL_SHA256,,}"
        uname -srmo
        python3 --version
        qemu-system-x86_64 --version | sed -n '1p'
        gh version | sed -n '1p'
    } >> "$report/environment.txt"

    ssh_a=(ssh -F "$DOTM_LIVECD_SSH_CONFIG" -T -o BatchMode=yes -o StrictHostKeyChecking=yes
        -o ClearAllForwardings=yes -o ConnectTimeout=10 -o ServerAliveInterval=15
        -o ServerAliveCountMax=3 -o LogLevel=ERROR admin-a)
    timeout 30 "${ssh_a[@]}" \
        'test "$(id -u)" -ne 0 && test -f /etc/arch-release && sudo -n true' ||
        die 'VM-A admin-a must resolve to an unprivileged Arch account with noninteractive sudo'
}

prepare_medium() {
    local reserved
    remote="/var/tmp/dotm-livecd-$guest_id"
    timeout 30 "${ssh_a[@]}" "mkdir -m 700 -- '$remote'" >> "$private/prepare.log" 2>&1
    remote_owned=yes
    tar -C "$tools" -cf - "$component.sh" "$component" |
        timeout 90 "${ssh_a[@]}" "umask 077 && tar -xf - -C '$remote'" >> "$private/prepare.log" 2>&1
    timeout 120 "${ssh_a[@]}" "umask 077 && cat > '$remote/dotm.pkg.tar.zst'" \
        < "$package" >> "$private/prepare.log" 2>&1

    # Quote path arguments once for the remote shell. The password travels on stdin.
    # OpenSSH sends a shell command line, including any shell quoting verbatim.
    local remote_args
    printf -v remote_args '%q ' "$remote" "$case" "$component" "$expected_version" \
        "$binary_sha" "$expected_cli" "$DOTM_LIVECD_PRODUCT_SHA" "$DOTM_ARCH_SNAPSHOT" "${DOTM_ARCH_AUR_CACHE:-}" \
        "$package_sha"
    timeout 30 "${ssh_a[@]}" "umask 077 && cat > '$remote/prepare.sh'" \
        < "$tools/prepare.sh" >> "$private/prepare.log" 2>&1
    timeout --kill-after=10 2700 "${ssh_a[@]}" "bash '$remote/prepare.sh' $remote_args" \
        < "$password_file" >> "$private/prepare.log" 2>&1
    timeout --kill-after=10 900 "${ssh_a[@]}" "tar -C '$remote/output' -cf - ." \
        2>> "$private/prepare.log" | python3 -B "$tools/inputs.py" extract "$private/medium"
    scrub_prepare
    cleanup_remote || die 'cannot remove VM-A preparation files'

    local medium=$private/medium
    [[ -s $medium/install-t2$case.sh ]] || die "VM-A did not generate install-t2$case.sh"
    if [[ $case == offline ]]; then
        [[ -s $medium/install-t2$case.tar.zst ]] || die 'VM-A did not generate the offline resources archive'
    fi
    for reserved in fixture-pass fixtures.sha256 expected-sha expected-version firmware.sh \
                    offline.sh firmware offline kernel; do
        [[ ! -e $medium/$reserved ]] || die "VM-A output reused a reserved medium path: $reserved"
    done
    # Include both scenarios when running the full matrix. A debug run can use
    # a worktree with only the selected component present.
    local name
    for name in firmware offline; do
        if [[ -f $tools/$name.sh && -d $tools/$name ]]; then
            cp -R -- "$tools/$name.sh" "$tools/$name" "$medium/"
        fi
    done
    printf '%s\n' "$DOTM_LIVECD_PRODUCT_SHA" > "$medium/expected-sha"
    printf '%s\n' "$expected_version" > "$medium/expected-version"
    install -m 0600 -- "$password_file" "$medium/fixture-pass"
    if [[ $case == online ]]; then
        mkdir -- "$medium/kernel"
        cp -- "$DOTM_LIVECD_KERNEL" "$DOTM_LIVECD_KERNEL.sig" "$medium/kernel/"
    fi
    python3 -B "$tools/inputs.py" manifest "$medium" > "$case_path/fixtures.sha256"
    cp -- "$case_path/fixtures.sha256" "$medium/fixtures.sha256"
    resources=$private/resources.iso
    timeout 900 xorriso -as mkisofs -quiet -R -J -V DOTMINPUT -o "$resources" "$medium" \
        > "$case_path/xorriso.log" 2>&1
    chmod 0600 "$resources"
    resources_sha=$(sha256 "$resources")
    printf '%s  resources.iso\n' "$resources_sha" > "$case_path/resources.iso.sha256"
    rm -rf -- "$medium"
}

cleanup_remote() {
    if [[ ${remote_owned:-} == yes ]]; then
        timeout 45 "${ssh_a[@]}" "sudo -n rm -rf -- '$remote'" >> "$case_path/cleanup.log" 2>&1 ||
            return 1
        remote_owned=no
    fi
}

scrub_prepare() {
    if [[ -f $private/prepare.log ]]; then
        local code=0
        python3 -B "$tools/console.py" "$password_file" redact "$private/prepare.log" || code=$?
        if (( code != 0 && code != 3 )); then
            die 'unable to redact VM-A preparation output'
        fi
        mv -- "$private/prepare.log" "$case_path/prepare.log"
        (( code == 0 )) || die 'VM-A preparation output exposed the fixture password'
    fi
}

evidence() {
    local name=$1 stage=$2 active=$3
    timeout 600 "$lab" collect "$guest_id" >> "$case_path/lab.log" 2>&1
    cp -- "$machine/report.json" "$case_path/$name.json"
    if ! jq -e --arg id "$guest_id" --arg firmware "$firmware" --arg stage "$stage" \
        --arg iso "${INSTALL_SHA256,,}" --arg resources "$resources_sha" \
        --argjson offline "$offline" --argjson active "$active" '
        .run == $id and .role == "b" and .memory_mib == 32768 and
        .firmware == $firmware and .offline == $offline and .stage == $stage and
        .real_iso.sha256 == $iso and .resources_iso.sha256 == $resources and
        .simulation == null and .templates_unchanged and .errors == {} and
        .guest.running == $active and
        (if $active then
             .guest.kvm.enabled and (.guest.network_devices | type == "array") and
             (.guest.network_devices | length == (if $offline then 0 else 1 end)) and
             ([.guest.block[] | select(.device == "system" or .device == "data") |
                select(.inserted.ro == false)] | length == 2) and
             ([.guest.block[] | select(.device == "installer" or .device == "resources")] |
                if $stage == "installer" then length == 2 and all(.[]; .inserted.ro == true)
                else length == 0 end)
         else
             .data_marker.preserved == true
         end)
    ' "$case_path/$name.json" >/dev/null; then
        die "$case $name did not match the expected real media, network, disks, or preserved data marker"
    fi
}

guest_script() {
    local stage=$1
    if [[ $stage == exercise ]]; then
        cat <<'GUEST'
[[ $EUID == 0 && $(< /proc/sys/kernel/hostname) == archiso && $(tty <&2) == /dev/ttyS0 ]]
[[ $(cat /sys/class/block/vda/serial) == DOTM-SYSTEM ]]
[[ $(cat /sys/class/block/vdb/serial) == DOTM-DATA ]]
source=$(readlink -e /dev/disk/by-label/DOTMINPUT)
[[ $(lsblk -dnro TYPE "$source") == rom ]]
mkdir -p /run/medium
mount -o ro,nodev,nosuid,noexec "$source" /run/medium
findmnt -nro OPTIONS --mountpoint /run/medium | grep -Eq '(^|,)ro(,|$)'
cd /run/medium
sha256sum --strict -c fixtures.sha256
GUEST
        printf '[[ $(cat expected-sha) == %q && $(cat expected-version) == %q ]]\n' \
            "$DOTM_LIVECD_PRODUCT_SHA" "$expected_version"
        printf 'DOTM_ARCH_SNAPSHOT=%q bash /run/medium/%s.sh exercise %s /run/medium\n' \
            "$DOTM_ARCH_SNAPSHOT" "$component" "$case"
    else
        printf '[[ $EUID == 0 && $(< /proc/sys/kernel/hostname) == t2%s && $(tty <&2) == /dev/ttyS0 ]]\n' "$case"
        printf '[[ $(pacman -Q dotm) == %q ]]\n' "dotm $expected_version"
        printf 'printf "%%s  /usr/bin/dotm\\n" %q | sha256sum -c -\n' "$binary_sha"
        printf 'printf "product_sha=%%s\\npackage=%%s\\n" %q %q\n' \
            "$DOTM_LIVECD_PRODUCT_SHA" "dotm $expected_version"
        printf 'DOTM_ARCH_SNAPSHOT=%q bash /root/t2/%s.sh %s %s\n' \
            "$DOTM_ARCH_SNAPSHOT" "$component" "$stage" "$case"
    fi
}

guest_phase() {
    local stage=$1 seconds=$2 result=0 guest_exit marker
    shift 2
    marker="T2-${stage^^}-OK $case"
    guest_script "$stage" > "$private/serial-command"
    python3 -B "$tools/console.py" "$password_file" run "$stage" "$case" \
        "$machine/serial.sock" "$machine/serial.log" "$seconds" "$@" \
        < "$private/serial-command" > "$case_path/$stage.log" 2>&1 || result=$?
    guest_exit=$(sed -n 's/^guest_exit=\([0-9]\+\)$/\1/p' "$case_path/$stage.log" | tail -n 1)
    if ! tr -d '\r' < "$case_path/$stage.log" | grep -Fx -- "$marker" >/dev/null; then
        marker=-
    fi
    printf '%s\t%s\t%s\t%s\t%s\n' "$case" "$stage" "$result" "${guest_exit:--}" "$marker" >> "$report/results.tsv"
    if (( result != 0 )); then
        printf '%s %s failed (controller %d, guest %s). Evidence in %s\n' \
            "$case" "$stage" "$result" "${guest_exit:-unavailable}" "$case_path/$stage.log" >&2
    fi
    return "$result"
}

finish_case() {
    local code=$1 status=0
    trap - EXIT
    set +e
    cleanup_remote || status=1
    if [[ -f $private/prepare.log ]]; then
        (scrub_prepare) || status=1
    fi
    # A failed up can leave an allocated run. Its state must name our unique
    # resource ISO before we collect or stop it.
    if [[ -f $machine/state.json ]] &&
        jq -e --arg id "$guest_id" --arg medium "${resources:-}" \
            '.id == $id and .resources_iso.path == $medium' "$machine/state.json" >/dev/null; then
        timeout 600 "$lab" down "$guest_id" >> "$case_path/cleanup.log" 2>&1 || status=1
        local disk
        for disk in system.qcow2 data.qcow2 live.qcow2 ovmf-vars.fd qemu.pid serial.sock; do
            if [[ -e $machine/$disk ]]; then
                printf '%s remains in %s\n' "$disk" "$machine" >> "$case_path/cleanup.log"
                status=1
            fi
        done
        if [[ -f $machine/serial.log ]]; then
            local scrub=0
            python3 -B "$tools/console.py" "$password_file" redact "$machine/serial.log" || scrub=$?
            if (( scrub )); then
                printf 'Serial credential check returned %d\n' "$scrub" >> "$case_path/cleanup.log"
                status=1
                if (( scrub != 3 )); then
                    rm -f -- "$machine/serial.log"
                fi
            fi
        fi
        local log
        for log in serial.log report.json qemu.log blank-system-map.json; do
            if [[ -f $machine/$log ]]; then
                cp -- "$machine/$log" "$case_path/$log" || status=1
            fi
        done
    fi
    rm -rf -- "$private" || status=1
    printf '%s\tcleanup\t%d\t-\t-\n' "$case" "$status" >> "$report/results.tsv"
    if (( status )); then
        printf '%s cleanup or evidence collection failed. See %s\n' "$case" "$case_path/cleanup.log" >&2
        code=1
    fi
    if (( code )); then
        printf '%s\tfailed.%s\t%d\t-\t-\n' "$case" "$case_stage" "$code" >> "$report/results.tsv"
    else
        printf '%s\tcomplete\t0\t-\t-\n' "$case" >> "$report/results.tsv"
    fi
    exit "$code"
}

run_case() {
    case=$1
    case_stage=prepare
    case_path=$report/$case
    mkdir -- "$case_path"
    private=$(mktemp -d "$case_path/.private.XXXXXXXXXX")
    guest_id="t2-$case-${private##*.}"
    guest_id=${guest_id,,}
    machine=$root/runs/$guest_id/install
    password_file=$private/password
    trap 'finish_case "$?"' EXIT
    trap 'exit 130' INT
    trap 'exit 143' TERM
    mkdir -- "$private/medium"
    python3 -c 'import secrets; print(secrets.token_hex(24) + "-aA9")' > "$password_file"
    local component=firmware firmware=uefi offline=true
    local network=(--offline)
    if [[ $case == offline ]]; then
        component=offline
    elif [[ $case == bios ]]; then
        firmware=bios
    else
        offline=false
        network=()
    fi
    [[ -f $tools/$component.sh && -d $tools/$component ]] || die "missing $component test component"
    printf 'guest_id=%s\nfirmware=%s\noffline=%s\n' "$guest_id" "$firmware" "$offline" > "$case_path/guest.txt"
    printf 'LiveCD case %s, isolated guest %s\n' "$case" "$guest_id"
    prepare_medium
    printf '%s\tprepare\t0\t-\t-\n' "$case" >> "$report/results.tsv"

    if [[ $case == online ]]; then
        case_stage=channel
        # The installed system is compared against the pinned package too,
        # so a subsequent channel advance cannot pass this run.
        timeout 180 bash "$channel" resolve latest --trusted-root "$release_dir/trusted-root.jsonl" \
            --require install-apply-v1 > "$case_path/current-latest.json"
        cmp -s <(jq -S . "$report/release.json") <(jq -S . "$case_path/current-latest.json") ||
            die 'online channel advanced away from the pinned build'
    fi

    case_stage=installer
    [[ ! -e $root/runs/$guest_id && ! -L $root/runs/$guest_id ]] || die "guest run ID already exists: $guest_id"
    timeout 600 "$lab" up "$guest_id" --role b --memory-mib 32768 --firmware "$firmware" "${network[@]}" \
        --iso "$INSTALL_ISO" --iso-sha256 "$INSTALL_SHA256" \
        --resources-iso "$resources" --resources-iso-sha256 "$resources_sha" \
        >> "$case_path/lab.log" 2>&1
    cp -- "$machine/blank-system-map.json" "$case_path/blank-system-map.json"
    evidence installer-running installer true

    case_stage=exercise
    guest_phase exercise 2400 --poweroff
    case_stage=exercise-poweroff
    evidence exercise-stopped installer false

    case_stage=first-boot
    if [[ $offline == false ]]; then
        network=(--online)
    fi
    timeout 600 "$lab" boot "$guest_id" "${network[@]}" >> "$case_path/lab.log" 2>&1
    evidence first-boot-running system true
    case_stage=verify
    guest_phase verify 1200 --poweroff
    case_stage=verify-poweroff
    evidence verify-stopped system false

    if [[ $case == online ]]; then
        case_stage=updated-boot
        timeout 600 "$lab" boot "$guest_id" --online >> "$case_path/lab.log" 2>&1
        evidence updated-boot-running system true
        case_stage=updated
        guest_phase updated 300 --poweroff
        case_stage=updated-poweroff
        evidence updated-stopped system false
    fi
    case_stage=complete
}

cleanup_run() {
    local status=$?
    if [[ -n ${case_pid:-} ]]; then
        kill -TERM "$case_pid" 2>/dev/null || :
        wait "$case_pid" || :
    fi
    rm -rf -- "$release_dir" || status=1
    if (( ! preflight_passed )); then
        printf 'suite\tpreflight\t%d\t-\t-\n' "$status" >> "$report/results.tsv"
        tail -n 15 -- "$report/preflight.log" >&3
        printf 'Preflight failed. Evidence in %s\n' "$report" >&3
    fi
    exit "$status"
}

main() {
    [[ $# == 1 && $1 =~ ^[a-z0-9][a-z0-9-]{0,23}$ ]] || usage
    local run_id=$1 requested
    cases=(online offline bios)
    if [[ -v DOTM_LIVECD_CASES ]]; then
        [[ $DOTM_LIVECD_CASES != *$'\n'* ]] || die 'DOTM_LIVECD_CASES must use a single space-separated line'
        read -ra cases <<< "$DOTM_LIVECD_CASES"
    fi
    (( ${#cases[@]} )) || die 'select at least one of online, offline, and bios'
    local -A seen=()
    for requested in "${cases[@]}"; do
        case "$requested" in
            online|offline|bios) ;;
            *) die "unknown case: $requested" ;;
        esac
        [[ -z ${seen[$requested]:-} ]] || die "case selected more than once: $requested"
        seen[$requested]=yes
    done
    [[ $root == /* && $root == "$(realpath -e -- "$root")" && -d $root/runs &&
       ! -L $root/runs && -O $root && -O $root/runs ]] || die 'DOTM_LAB_ROOT/runs must be an existing local lab directory owned by this user'
    report=$root/runs/$run_id
    mkdir -- "$report" || die "run ID already exists or cannot be created: $run_id"
    release_dir=$report/.private-release
    mkdir -- "$release_dir"
    : > "$report/preflight.log"
    preflight_passed=0
    exec 3>&2
    trap cleanup_run EXIT
    trap 'exit 130' INT
    trap 'exit 143' TERM

    local scope=partial result=0
    if (( ${#cases[@]} == 3 )); then
        scope=full
    fi
    printf 'run=%s\nscope=%s\ncases=%s\n' "$run_id" "$scope" "${cases[*]}" > "$report/environment.txt"
    printf 'case\tphase\tcontroller_exit\tguest_exit\tmarker\n' > "$report/results.tsv"
    printf 'LiveCD acceptance %s (%s), evidence in %s\n' "$run_id" "$scope" "$report"
    prepare_environment >> "$report/preflight.log" 2>&1
    prepare_release >> "$report/preflight.log" 2>&1
    preflight_passed=1
    printf 'suite\tpreflight\t0\t-\t-\n' >> "$report/results.tsv"

    for requested in "${cases[@]}"; do
        # Wait separately from the case so one failed guest can be cleaned up
        # while the remaining independent cases still run.
        (run_case "$requested") &
        case_pid=$!
        if ! wait "$case_pid"; then
            result=1
        fi
        case_pid=
    done
    printf 'suite\t%s\t%d\t-\t-\n' "$scope" "$result" >> "$report/results.tsv"
    printf 'LiveCD acceptance %s (%s) exited %d. Results in %s/results.tsv\n' \
        "$run_id" "$scope" "$result" "$report"
    return "$result"
}

main "$@"
