check_dns_settings() {
    if ! config=$(/usr/bin/NetworkManager --print-config "$@" 2>/dev/null); then
        printf '%s\n' 'NetworkManager could not parse its configuration' >&2
        return 1
    fi
    if ! printf '%s\n' "$config" | /usr/bin/awk '
        /^\[/ { main = ($0 == "[main]") }
        main && $0 == "dns=none" { dns = 1 }
        main && $0 == "systemd-resolved=false" { resolved = 1 }
        END { exit !(dns && resolved) }
    '; then
        printf '%s\n' 'NetworkManager requires dns=none and systemd-resolved=false for static nameservers' >&2
        return 1
    fi
}

case "$1" in
    validate)
        check_dns_settings --config "$2" --config-dir=/dev/null --system-config-dir=/dev/null --intern-config=/dev/null
        ;;
    reload)
        check_dns_settings
        if ! /usr/bin/nmcli --wait 30 general reload conf >/dev/null 2>&1; then
            printf '%s\n' 'NetworkManager could not reload its DNS settings' >&2
            exit 1
        fi
        mode=$(/usr/bin/busctl --system get-property org.freedesktop.NetworkManager \
            /org/freedesktop/NetworkManager/DnsManager org.freedesktop.NetworkManager.DnsManager Mode 2>/dev/null) || mode=
        if [ "$mode" != 's "none"' ]; then
            printf '%s\n' 'NetworkManager did not relinquish DNS ownership after reload' >&2
            exit 1
        fi
        # A daemon can have written the old DNS settings during the first takeover.
        if [ -L /etc/resolv.conf ] || ! printf '%s' "$2" | /usr/bin/cmp -s - /etc/resolv.conf; then
            printf '%s\n' '/etc/resolv.conf changed during DNS takeover. Check other DNS writers and rerun dotm plan before applying.' >&2
            exit 1
        fi
        ;;
    *) exit 2 ;;
esac
