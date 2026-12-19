# Managed by dotm (builtin/network/fail2ban)
set -eu
export LC_ALL=C
umask 077

config=/etc/fail2ban
jail=jail.d/50-dotm-sshd.local
ports=/run/fail2ban/dotm-sshd-ports.local
client=/usr/bin/fail2ban-client

fail() {
    printf '%s\n' "$1" >&2
    exit 1
}

detect_ports() {
    /usr/bin/sshd -G > "$scratch/sshd-config" 2>/dev/null ||
        fail 'Cannot read effective sshd configuration. Check sshd -G or set sshd.ports explicitly.'
    # ListenAddress accounts for explicit per-address ports and for sshd's resolved defaults.
    /usr/bin/awk '
        tolower($1) == "listenaddress" {
            port = $2
            sub(/^.*:/, "", port)
            if (port !~ /^[0-9]+$/ || port < 1 || port > 65535) exit 1
            print port + 0
            found = 1
        }
        END { if (!found) exit 1 }
    ' "$scratch/sshd-config" > "$scratch/ports" ||
        fail 'No valid SSH listening ports in sshd -G output. Set sshd.ports explicitly.'
    /usr/bin/sort -nu -o "$scratch/ports" "$scratch/ports"
    printf '[sshd]\ndotm_sshd_ports = %s\n' "$(/usr/bin/paste -sd , "$scratch/ports")" > "$scratch/detected.local"
}

cleanup() {
    if [ "$restore_ports" = true ]; then
        if [ -f "$scratch/previous.local" ]; then
            /usr/bin/mv -fT -- "$scratch/previous.local" "$ports"
        else
            /usr/bin/rm -f -- "$ports"
        fi
    fi
    /usr/bin/rm -rf -- "$scratch"
}

check_config() {
    "$client" -c "$1" -t >/dev/null 2>&1 ||
        fail 'Fail2Ban rejected the effective configuration. Check existing jail, filter and action files.'
}

prepare() {
    candidate=$1
    scratch=$(/usr/bin/mktemp -d "$2/.dotm-fail2ban.XXXXXXXX")
    trap cleanup EXIT
    trap 'exit 1' HUP INT TERM
    tree=$scratch/config
    /usr/bin/mkdir "$tree"
    # Follow config symlinks while copying so every replacement stays in the private tree.
    /usr/bin/cp -RL -- "$config/." "$tree/"
    if [ -f "$candidate" ]; then
        if /usr/bin/grep -Fxq 'enabled = true' "$candidate" && [ ! -x /usr/bin/nft ]; then
            fail 'The Fail2Ban sshd jail requires /usr/bin/nft.'
        fi
        /usr/bin/install -m 0600 -- "$candidate" "$tree/$jail"
        if /usr/bin/grep -Fxq "before = $ports" "$candidate"; then
            detect_ports
            /usr/bin/sed -i "s|^before = $ports\$|before = $scratch/detected.local|" "$tree/$jail"
        fi
    fi
    check_config "$tree"
}

wait_for_server() {
    # Type=simple may report started before the Fail2Ban command socket is ready.
    remaining=30
    until /usr/bin/timeout 1 "$client" ping >/dev/null 2>&1; do
        remaining=$((remaining - 1))
        [ "$remaining" -gt 0 ] || fail 'Fail2Ban did not become ready for reload.'
        /usr/bin/sleep 1
    done
}

reload_sshd() {
    # Reloading without restarting the jail keeps existing nftables port rules.
    "$client" reload --restart --if-exists sshd
}

mode=$1
restore_ports=false
if [ "$mode" = validate ]; then
    prepare "$2" /tmp
    exit 0
fi

# The packaged service creates RuntimeDirectory=fail2ban before ExecStartPre.
exec 9>/run/fail2ban/dotm-sshd.lock
/usr/bin/flock -x 9

if [ "$mode" = apply-native ]; then
    check_config "$config"
    wait_for_server
    reload_sshd >/dev/null 2>&1 || fail 'Fail2Ban could not reload the validated configuration.'
    /usr/bin/rm -f -- "$ports"
    exit 0
fi

prepare "$config/$jail" /run/fail2ban

if [ "$mode" != start ]; then
    wait_for_server
fi

ports_changed=false
automatic=false
if [ -f "$scratch/detected.local" ]; then
    automatic=true
    if ! /usr/bin/cmp -s "$scratch/detected.local" "$ports"; then
        if [ -f "$ports" ]; then
            /usr/bin/cp -- "$ports" "$scratch/previous.local"
        fi
        restore_ports=true
        /usr/bin/mv -fT -- "$scratch/detected.local" "$ports"
        ports_changed=true
    fi
fi
if [ "$mode" = start ]; then
    restore_ports=false
    exit 0
fi

reload() {
    if [ "$mode" = apply ] || [ "$ports_changed" = true ]; then
        reload_sshd || return 1
    fi
    if [ "$mode" = reload ]; then
        "$client" reload || return 1
    fi
}

reload >/dev/null 2>&1 || fail 'Fail2Ban could not reload the validated configuration.'
restore_ports=false

if [ "$automatic" = false ]; then
    /usr/bin/rm -f -- "$ports"
fi
