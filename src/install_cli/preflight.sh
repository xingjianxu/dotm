# shellcheck shell=bash

_install_paint() {
    local fd=$1 code=$2 text=$3
    if [[ -t $fd && -z ${NO_COLOR:-} && ${TERM:-} != dumb ]]; then
        printf '\033[%sm%s\033[0m' "$code" "$text"
    else
        printf '%s' "$text"
    fi
}

install_info() {
    printf '  %s %s\n' "$(_install_paint 1 '36' '*')" "$*"
}

install_warn() {
    printf '  %s %s\n' "$(_install_paint 1 '33' '[!]')" "$*"
}

install_error() {
    printf '%s\n' "$(_install_paint 2 '1;31' "dotm install: $*")" >&2
    return 1
}

install_cleanup() {
    local status=$?
    trap - EXIT
    trap '' HUP INT TERM
    if declare -F install_on_exit >/dev/null; then
        install_on_exit "$status" || { ((status != 0)) || status=1; }
    fi
    if [[ -n ${INSTALL_DIR:-} ]]; then
        if [[ ${INSTALL_PAYLOAD_MOUNTED:-} == 1 ]]; then
            umount -- "$INSTALL_DIR" || { ((status != 0)) || status=1; }
        fi
        rm -rf -- "$INSTALL_DIR" || { ((status != 0)) || status=1; }
    fi
    if [[ ${INSTALL_FINALIZE:-} == 1 ]]; then
        install_finalize "$status" || { ((status != 0)) || status=1; }
    fi
    exit "$status"
}

install_payload_file() {
    local name=$1 expected=$2 found
    base64 --decode >"$INSTALL_DIR/$name" || return
    found=$(sha256sum <"$INSTALL_DIR/$name") || return
    [[ ${found%% *} == "$expected" ]] || install_error "embedded $name SHA-256 differs"
}

install_entry() {
    set +x
    local candidate base=''
    for candidate in /run /dev/shm; do
        if [[ -d $candidate && -w $candidate && $(stat -f -c %T -- "$candidate") == tmpfs ]]; then
            base=$candidate
            break
        fi
    done
    [[ -n $base ]] || { install_error 'a writable tmpfs at /run or /dev/shm is required'; return 1; }
    INSTALL_SCRIPT=$(realpath -e -- "${BASH_SOURCE[0]}") || return
    INSTALL_DIR=$(mktemp -d -- "$base/dotm-install.XXXXXXXX") || return
    readonly INSTALL_SCRIPT INSTALL_DIR
    INSTALL_MODE=''
    INSTALL_RESOURCES_ARCHIVE=''
    INSTALL_IDENTITY=''
    INSTALL_SECRETS="$INSTALL_DIR/secrets"
    readonly INSTALL_SECRETS
    trap install_cleanup EXIT
    trap 'exit 129' HUP
    trap 'exit 130' INT
    trap 'exit 143' TERM
    INSTALL_PAYLOAD_MOUNTED=0
    INSTALL_FINALIZE=0
    if [[ -n ${DOTM_INSTALL_PRIVATE_MOUNT_NS:-} &&
          ${DOTM_INSTALL_PRIVATE_MOUNT_NS} == "$(readlink /proc/$PPID/ns/mnt)" &&
          ${DOTM_INSTALL_PRIVATE_MOUNT_NS} != "$(readlink /proc/self/ns/mnt)" ]]; then
        mount -t tmpfs -o mode=0700,nosuid,nodev tmpfs "$INSTALL_DIR" || return
        INSTALL_PAYLOAD_MOUNTED=1
    fi
    install_payload || return
    python3 -I "$INSTALL_DIR/preflight.py" validate "$INSTALL_DIR" || return
    python3 -I "$INSTALL_DIR/mounts.py" layout "$INSTALL_DIR/layout.json" || return
    source "$INSTALL_DIR/resources.sh" || return
    source "$INSTALL_DIR/boot.sh" || return
    source "$INSTALL_DIR/runtime.sh" || return
    install_main "$@"
}

install_field() {
    jq -er "$1" "$INSTALL_DIR/install.json"
}

# MODE is auto, online or offline; the optional second argument names an
# alternate copy. A failed pairing never changes mode to online.
install_select_resources() {
    local requested=$1 explicit=$2 expected digest
    local sibling="${INSTALL_SCRIPT%.sh}.tar.zst"
    INSTALL_MODE=''
    INSTALL_RESOURCES_ARCHIVE=''
    case $requested in
        auto)
            if [[ -n $explicit || -e $sibling || -L $sibling ]]; then
                INSTALL_MODE=offline
            else
                INSTALL_MODE=online
            fi
            ;;
        online)
            [[ -z $explicit ]] || { install_error '--resources and --online are mutually exclusive'; return 1; }
            INSTALL_MODE=online
            ;;
        offline) INSTALL_MODE=offline ;;
        *) install_error 'invalid installation mode'; return 1 ;;
    esac
    [[ $INSTALL_MODE == offline ]] || return 0
    INSTALL_RESOURCES_ARCHIVE=${explicit:-$sibling}
    [[ -f $INSTALL_RESOURCES_ARCHIVE && ! -L $INSTALL_RESOURCES_ARCHIVE && -r $INSTALL_RESOURCES_ARCHIVE ]] ||
        { install_error "missing or unreadable offline resources: $INSTALL_RESOURCES_ARCHIVE"; return 1; }
    INSTALL_RESOURCES_ARCHIVE=$(realpath -e -- "$INSTALL_RESOURCES_ARCHIVE") || return
    expected=$(install_field '.resource_archive_sha256') ||
        { install_error 'this script has no paired offline resources'; return 1; }
    digest=$(sha256sum <"$INSTALL_RESOURCES_ARCHIVE") || return
    [[ ${digest%% *} == "$expected" ]] ||
        install_error "offline resource archive SHA-256 differs: $INSTALL_RESOURCES_ARCHIVE"
}

# OUTPUT_DIR is an unused directory in the caller's preflight staging area.
install_check_resources() {
    [[ $INSTALL_MODE == offline ]] || return 0
    local expected
    expected=$(install_field '.resource_manifest_sha256') || return
    resources_unpack "$INSTALL_RESOURCES_ARCHIVE" "$expected" "$INSTALL_DIR" "$1" >/dev/null
}

# An explicit key overrides the embedded copy and may itself be a
# passphrase-protected age export.
install_unlock() {
    local explicit=$1 recipient provided format
    recipient=$(install_field '.age_recipient // ""') || return
    if [[ -z $recipient ]]; then
        [[ -z $explicit ]] || { install_error 'this workspace has no age public key'; return 1; }
        return 0
    fi
    [[ -z $INSTALL_IDENTITY ]] && [[ ! -e $INSTALL_DIR/identity.txt ]] ||
        { install_error 'workspace identity already processed'; return 1; }

    chmod 0700 -- "$INSTALL_DIR/age" "$INSTALL_DIR/age-keygen" || return
    if [[ -n $explicit ]]; then
        format=$(python3 -I "$INSTALL_DIR/preflight.py" identity "$explicit" "$INSTALL_DIR/identity-input") ||
            return
        provided="$INSTALL_DIR/identity-input"
    elif [[ -f $INSTALL_DIR/identity.age ]]; then
        format=sealed
        provided="$INSTALL_DIR/identity.age"
    else
        install_error 'provide the workspace private key using --identity'
        return 1
    fi

    if [[ $format == sealed ]]; then
        "$INSTALL_DIR/age" --decrypt --output "$INSTALL_DIR/identity.txt" -- "$provided" ||
            { install_error 'cannot unlock the workspace identity'; return 1; }
    else
        mv -- "$provided" "$INSTALL_DIR/identity.txt" || return
    fi
    chmod 0600 -- "$INSTALL_DIR/identity.txt" || return
    python3 -I "$INSTALL_DIR/preflight.py" single-key "$INSTALL_DIR/identity.txt" || return
    local derived
    derived=$("$INSTALL_DIR/age-keygen" -y "$INSTALL_DIR/identity.txt" 2>/dev/null) ||
        { install_error 'expected exactly one native age private key'; return 1; }
    [[ $derived == "$recipient" ]] ||
        { install_error 'private key does not match the workspace public key'; return 1; }

    python3 -I "$INSTALL_DIR/preflight.py" secrets "$INSTALL_DIR" || return
    INSTALL_IDENTITY="$INSTALL_DIR/identity.txt"
}

install_plan() {
    (
        source "$INSTALL_DIR/disk-data.sh"
        source "$INSTALL_DIR/disk-runtime.sh"
        source "$INSTALL_DIR/reinstall.sh"
        reinstall_preview_choices "$INSTALL_DIR" "$@"
    ) || return
    python3 -I "$INSTALL_DIR/preflight.py" plan "$INSTALL_DIR" "$INSTALL_MODE" "$INSTALL_RESOURCES_ARCHIVE" "$@" || return
    if boot_plan "$INSTALL_DIR" "$INSTALL_DIR" >"$INSTALL_DIR/boot-preview.json" 2>"$INSTALL_DIR/boot-preview.err"; then
        local boot_line
        boot_line=$(jq -r '"Live firmware: \(.firmware); boot strategy: \(.strategy)"' "$INSTALL_DIR/boot-preview.json") || return
        printf '  %s\n' "$(_install_paint 1 '32' "$boot_line")"
    else
        printf '  %s\n' "$(_install_paint 1 '33' 'Live boot compatibility needs confirmation:')"
        cat -- "$INSTALL_DIR/boot-preview.err"
    fi
}
