# shellcheck shell=bash
# State records contain only public metadata, validated as data before recovery.

install_metadata() {
    python3 -I "$INSTALL_DIR/installer.py" "$@"
}

install_hash() {
    local result
    result=$(sha256sum <"$1") || return
    printf '%s\n' "${result%% *}"
}

install_phase_proof() {
    local level=$1 bundle disk='' packages='' result='' bound='' progress=''
    bundle=$(install_hash "$INSTALL_STATE/context.json") || return
    if ((level >= 1)); then
        install_metadata path "$INSTALL_STATE/disk" private || return
        install_metadata control "$INSTALL_STATE/disk/complete" || return
        disk=$(install_hash "$INSTALL_STATE/disk/complete") || return
    fi
    if ((level >= 2)); then
        packages=$(jq -er .resources "$INSTALL_STATE/context.json") || return
        install_metadata control "$INSTALL_STATE/bound.json" || return
        bound=$(install_hash "$INSTALL_STATE/bound.json") || return
    fi
    if ((level >= 3)); then
        install_metadata control "$INSTALL_STATE/configuration.json" || return
        jq -e --arg id "$INSTALL_ID" '.schema == 1 and .install_id == $id and .succeeded == true and
            all(.actions[]; .status == "succeeded" or .status == "already_succeeded" or .status == "skipped_install")' \
            "$INSTALL_STATE/configuration.json" >/dev/null || return
        result=$(install_hash "$INSTALL_STATE/configuration.json") || return
        install_metadata control "$INSTALL_STATE/target-progress.json" || return
        progress=$(install_hash "$INSTALL_STATE/target-progress.json") || return
    fi
    jq -n --argjson level "$level" --arg id "$INSTALL_ID" --arg context "$bundle" --arg disk "$disk" \
        --arg packages "$packages" --arg result "$result" --arg bound "$bound" --arg progress "$progress" \
        '{schema:1,level:$level,install_id:$id,context:$context,disk:$disk,
          resources:$packages,configuration:$result,bound:$bound,target_progress:$progress}'
}

install_checkpoint() {
    local level=$1 proof
    proof=$(install_phase_proof "$level") || return
    install_metadata write "$INSTALL_STATE/checkpoint" <<< "$proof" || return
    INSTALL_LEVEL=$level
}

install_stage() {
    local stage=$1 step='' label=''
    INSTALL_STAGE=$stage
    case $stage in
        disks) step='1/6'; label='Preparing disks' ;;
        mount) step='2/6'; label='Mounting target filesystems' ;;
        packages) step='3/6'; label='Installing packages' ;;
        configure) step='4/6'; label='Configuring target system' ;;
        boot) step='5/6'; label='Installing bootloader' ;;
        verify) step='6/6'; label='Verifying installation' ;;
    esac
    if [[ -n $step ]]; then
        printf '\n%s %s\n' \
            "$(_install_paint 1 '1;36' "==> [$step]")" \
            "$(_install_paint 1 '1' "Install stage: $stage - $label")"
    else
        printf '\n%s\n' "$(_install_paint 1 '1;36' "==> Install stage: $stage")"
    fi
    if (( INSTALL_STATE_ACTIVE )); then install_report running; fi
}

install_report_data() {
    local status=$1 summary='{"actions":[],"services":[]}'
    if [[ -f $INSTALL_STATE/configuration.json ]]; then
        install_metadata control "$INSTALL_STATE/configuration.json" || return
        summary=$(cat -- "$INSTALL_STATE/configuration.json") || return
    fi
    jq -n --arg host "$HOST" --arg id "$INSTALL_ID" --arg mode "$INSTALL_MODE" \
        --arg stage "$INSTALL_STAGE" --arg status "$status" --arg boot "$INSTALL_BOOT_STRATEGY" \
        --arg resources "$INSTALL_RESOURCE_SHA" --arg bundle "$INSTALL_BUNDLE_SHA" \
        --arg login "$INSTALL_LOGIN_ACCOUNT" --argjson dotm "$INSTALL_RELEASE" \
        --argjson decisions "$INSTALL_DECISIONS" --argjson configuration "$summary" \
        --argjson network "$INSTALL_NO_AUTOCONNECT" \
        '{schema:1,host:$host,install_id:$id,mode:$mode,stage:$stage,status:$status,
          boot_strategy:$boot,resource_manifest_sha256:$resources,bundle_sha256:$bundle,
          login_account:$login,dotm:$dotm,disks:$decisions,network_autoconnect_disabled:$network,
          actions:$configuration.actions,services:$configuration.services}'
}

install_report() {
    local report
    report=$(install_report_data "$1") || return
    install_metadata write "$INSTALL_STATE/report.json" <<< "$report"
}

install_read_state() {
    local file proof
    install_metadata path "$INSTALL_STATE" private || return
    exec {INSTALL_STATE_LOCK}<"$INSTALL_STATE" || return
    flock -nx "$INSTALL_STATE_LOCK" ||
        { install_error 'installation state is already in use'; return 1; }
    for file in context.json checkpoint boot.json preflight.json homes.json; do
        install_metadata control "$INSTALL_STATE/$file" || return
    done
    INSTALL_RESUME_CONTEXT=$INSTALL_STATE/context.json
    INSTALL_LEVEL=$(jq -er .level "$INSTALL_STATE/checkpoint") || return
    [[ $INSTALL_LEVEL =~ ^[0-5]$ ]] || { install_error 'invalid installation checkpoint'; return 1; }
    (( INSTALL_LEVEL < 5 )) || { install_error 'this installation already completed'; return 1; }
    jq -e --arg host "$HOST" --arg script "$INSTALL_SCRIPT_SHA" --arg bundle "$INSTALL_BUNDLE_SHA" \
        --arg layout "$INSTALL_LAYOUT_SHA" --arg work "$INSTALL_WORK_BASE" '
        .schema == 1 and .host == $host and .script == $script and .bundle == $bundle and
        .layout == $layout and .work_base == $work and (.install_id | test("^[0-9a-f]{32}$")) and
        (.resources | test("^[0-9a-f]{64}$")) and (.mode == "online" or .mode == "offline")' \
        "$INSTALL_RESUME_CONTEXT" >/dev/null ||
        { install_error 'installation state does not match the script, host, bundle, layout or work directory'; return 1; }
    INSTALL_ID=$(jq -er '.install_id' "$INSTALL_RESUME_CONTEXT") || return
    [[ $(install_hash "$INSTALL_STATE/homes.json") == "$(jq -er .homes "$INSTALL_RESUME_CONTEXT")" ]] ||
        { install_error 'recorded HOME inventory differs'; return 1; }
    proof=$(install_phase_proof "$INSTALL_LEVEL") ||
        { install_error 'installation phase proof cannot be established'; return 1; }
    jq -e --argjson proof "$proof" '. == $proof' "$INSTALL_STATE/checkpoint" >/dev/null ||
        { install_error 'installation phase checkpoint does not match its proof'; return 1; }
}

install_record_state() {
    local before homes
    mkdir -m 0700 -- "$INSTALL_STATE" || return
    INSTALL_STATE_CREATED=1
    exec {INSTALL_STATE_LOCK}<"$INSTALL_STATE" || return
    flock -nx "$INSTALL_STATE_LOCK" || return
    for before in boot.json preflight.json; do
        install_metadata write "$INSTALL_STATE/$before" <"$INSTALL_BOOT_PLAN/$before" || return
    done
    before=$(install_hash "$INSTALL_STATE/preflight.json") || return
    install_metadata write "$INSTALL_STATE/homes.json" <"$INSTALL_DIR/homes.json" || return
    homes=$(install_hash "$INSTALL_STATE/homes.json") || return
    jq -n --arg host "$HOST" --arg id "$INSTALL_ID" --arg script "$INSTALL_SCRIPT_SHA" \
        --arg bundle "$INSTALL_BUNDLE_SHA" --arg layout "$INSTALL_LAYOUT_SHA" \
        --arg resources "$INSTALL_RESOURCE_SHA" --arg mode "$INSTALL_MODE" \
        --arg archive "$INSTALL_RESOURCES_ARCHIVE" --arg online "$INSTALL_ONLINE_CACHE" \
        --arg work "$INSTALL_WORK_BASE" --arg boot "$before" --arg homes "$homes" \
        --arg login "$INSTALL_LOGIN_ACCOUNT" --arg login_mode "$INSTALL_LOGIN_MODE" \
        '{schema:1,host:$host,install_id:$id,script:$script,bundle:$bundle,layout:$layout,
          resources:$resources,mode:$mode,archive:$archive,online:$online,work_base:$work,
          boot_preflight:$boot,homes:$homes,login:$login,login_mode:$login_mode}' |
        install_metadata write "$INSTALL_STATE/context.json" || return
    install_checkpoint 0 || return
    INSTALL_BOOT_PLAN=$INSTALL_STATE
}

install_recover_boot() {
    cmp -s -- "$INSTALL_BOOT_PLAN/boot.json" "$INSTALL_STATE/boot.json" ||
        { install_error 'firmware or boot plan differs from the recorded installation'; return 1; }
    [[ $(install_hash "$INSTALL_STATE/preflight.json") == "$(jq -er .boot_preflight "$INSTALL_RESUME_CONTEXT")" ]] ||
        { install_error 'recorded boot preflight differs'; return 1; }
    if [[ -e $INSTALL_STATE/bound.json || -L $INSTALL_STATE/bound.json ]]; then
        install_metadata control "$INSTALL_STATE/bound.json" || return
    fi
    INSTALL_BOOT_PLAN=$INSTALL_STATE
}

install_recover_resources() {
    local mode=$1 archive=$2 prior path
    prior=$(jq -er .mode "$INSTALL_RESUME_CONTEXT") || return
    if [[ $mode == auto ]]; then mode=$prior; fi
    [[ $mode == "$prior" ]] ||
        { install_error 'installation mode differs from the recorded installation'; return 1; }
    if [[ $mode == offline ]]; then
        if [[ -z $archive ]]; then archive=$(jq -er .archive "$INSTALL_RESUME_CONTEXT") || return; fi
        install_select_resources offline "$archive" || return
        [[ $INSTALL_RESOURCES_ARCHIVE == "$(jq -er .archive "$INSTALL_RESUME_CONTEXT")" ]] ||
            { install_error 'offline archive path differs from the recorded installation'; return 1; }
    else
        install_select_resources online "$archive" || return
        path=$(jq -er .online "$INSTALL_RESUME_CONTEXT") || return
        [[ $path == "$INSTALL_WORK_BASE"/dotm-stage.*/resources &&
           ${path#"$INSTALL_WORK_BASE"/} != */*/* ]] ||
            { install_error 'invalid recorded online resource path'; return 1; }
        install_metadata path "${path%/*}" private || return
        install_metadata path "$path" private || return
        INSTALL_ONLINE_CACHE=$path
    fi
}
