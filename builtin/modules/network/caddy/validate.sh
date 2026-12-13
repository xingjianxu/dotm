# Use the packaged service's identity, storage and filesystem restrictions.
profile=$1
operation=$2
config=${3-}
if [[ ${DOTM_INSTALL_MODE-} == 1 ]]; then
    [[ -n $config ]] || exit 1
    if /usr/bin/unshare --mount --propagation private -- /usr/bin/bash -es -- "$profile" "$config" \
        >/dev/null 2>&1 <<'DOTM_CADDY_OFFLINE'
<%= offline %>
DOTM_CADDY_OFFLINE
    then
        exit 0
    fi
    printf '%s\n' 'Caddy could not validate the staged Caddyfile offline. Check the site syntax, installed plugins, filesystem access and service credentials.' >&2
    exit 1
fi
if [[ -z $config ]]; then
    state=$(/usr/bin/systemctl show --property=ActiveState --value caddy.service)
    [[ $state == inactive ]] && exit 0
fi
args=(--expand-environment=no --wait --quiet --collect --pipe -p Type=exec -p User=caddy -p Group=caddy
      -p RuntimeMaxSec=25s -p ProtectHome=true -p ProtectSystem=strict -p PrivateTmp=true
      -p ReadWritePaths=/var/lib/caddy -E XDG_CONFIG_HOME=/etc -E XDG_DATA_HOME=/var/lib)
if [[ $profile != cloudflare ]]; then
    args+=(-p 'ReadWritePaths=-/run/caddy -/var/log/caddy')
fi
if [[ $profile != official ]]; then
    args+=(-p EnvironmentFile=-/var/lib/caddy/envfile)
fi

credential_fingerprint=skip
if [[ $profile != official && $operation == reload ]]; then
    pid=$(/usr/bin/systemctl show --property=MainPID --value caddy.service)
    if [[ $pid =~ ^[1-9][0-9]*$ ]]; then
        # A reload provisions the config inside the already-running process.
        # Compare its credentials with what ExecReload and this validator will read.
        if ! mapfile -d '' -t process_environment < "/proc/$pid/environ" 2>/dev/null; then
            printf '%s\n' 'Could not verify the running Caddy credentials. Retry or set on_change: :restart.' >&2
            exit 1
        fi
        api_token=
        zone_token=
        for entry in "${process_environment[@]}"; do
            case $entry in
                CF_API_TOKEN=*) api_token=${entry#*=} ;;
                CF_ZONE_TOKEN=*) zone_token=${entry#*=} ;;
            esac
        done
        credential_fingerprint=$(printf '%s\0%s\0' "$api_token" "$zone_token" | /usr/bin/sha256sum)
    fi
fi

if [[ -z $config && $credential_fingerprint == skip ]]; then
    exec /usr/bin/systemctl "$operation" caddy.service
fi

status=0
printf '%s\n' "$credential_fingerprint" |
    /usr/bin/systemd-run "${args[@]}" /usr/bin/bash -ec '
        IFS= read -r expected
        if [[ $expected != skip ]]; then
            actual=$(printf "%s\0%s\0" "${CF_API_TOKEN-}" "${CF_ZONE_TOKEN-}" | /usr/bin/sha256sum)
            [[ $actual == "$expected" ]] || exit 78
        fi
        if [[ -n $1 ]]; then
            exec /usr/bin/caddy validate --adapter caddyfile --config "$1"
        fi
    ' dotm-caddy "$config" >/dev/null 2>&1 || status=$?

case $status in
    0)
        if [[ -z $config ]]; then
            exec /usr/bin/systemctl "$operation" caddy.service
        fi
        exit 0
        ;;
    78)
        printf '%s\n' 'Caddy credentials have changed since the service started. Set on_change: :restart.' >&2
        ;;
    *)
        printf '%s\n' 'Caddy could not validate the staged Caddyfile. Check the site syntax, installed plugins and service credentials.' >&2
        ;;
esac
exit 1
