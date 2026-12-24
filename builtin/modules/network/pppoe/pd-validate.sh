# Managed by dotm (builtin/network/pppoe)
# --variables parses the file without bringing up a client. Parser diagnostics
# can be printed even when dhcpcd returns zero.
config=$1
shift
for interface do
    if errors=$(/usr/bin/dhcpcd -6 --variables -f "$config" -- "$interface" 2>&1 >/dev/null) &&
        [ -z "$errors" ]; then
        continue
    fi
    printf 'Cannot parse DHCPv6-PD configuration for %s\n' "$interface" >&2
    if [ -n "$errors" ]; then
        printf '%s\n' "$errors" >&2
    fi
    exit 1
done
