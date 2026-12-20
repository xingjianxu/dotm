set -eu
export LC_ALL=C
umask 077

config=/etc/fail2ban
jail=jail.d/50-dotm-sshd.local
client=/usr/bin/fail2ban-client

fail() {
    printf '%s\n' "$1" >&2
    exit 1
}

cleanup() {
    if [ -n "${scratch-}" ]; then
        /usr/bin/rm -rf -- "$scratch"
    fi
}

check_config() {
    "$client" -c "$1" -t >/dev/null 2>&1 ||
        fail 'Fail2Ban rejected the effective configuration. Check existing jail, filter and action files.'
}

case "$1" in
validate)
    candidate=$2
    scratch=$(/usr/bin/mktemp -d /tmp/.dotm-fail2ban.XXXXXXXX)
    trap cleanup EXIT
    trap 'exit 1' HUP INT TERM
    tree=$scratch/config
    /usr/bin/mkdir "$tree"
    # Follow config symlinks while copying so the replacement stays in the private tree.
    /usr/bin/cp -RL -- "$config/." "$tree/"
    if [ -f "$candidate" ]; then
        if /usr/bin/grep -Fxq 'enabled = true' "$candidate" && [ ! -x /usr/bin/nft ]; then
            fail 'The Fail2Ban sshd jail requires /usr/bin/nft.'
        fi
        /usr/bin/install -m 0600 -- "$candidate" "$tree/$jail"
    fi
    check_config "$tree"
    ;;
reload)
    check_config "$config"
    # Type=simple may report started before the Fail2Ban command socket is ready.
    remaining=30
    until /usr/bin/timeout 1 "$client" ping >/dev/null 2>&1; do
        remaining=$((remaining - 1))
        [ "$remaining" -gt 0 ] || fail 'Fail2Ban did not become ready for reload.'
        /usr/bin/sleep 1
    done
    # Reloading without restarting the jail keeps existing nftables port rules.
    "$client" reload --restart --if-exists sshd >/dev/null 2>&1 ||
        fail 'Fail2Ban could not reload the validated configuration.'
    ;;
*)
    fail "Unknown Fail2Ban helper mode: $1"
    ;;
esac
