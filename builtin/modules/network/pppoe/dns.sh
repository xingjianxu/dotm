#!/usr/bin/sh
# Managed by dotm (builtin/network/pppoe)
set -eu
original_umask=$(umask)
umask 077

state=/var/lib/dotm-pppoe-dns
private=/run/dotm-pppoe-dns-private
script=/etc/ppp/dotm-dns.sh
peer=/etc/ppp/peers/dotm_pppoe
raw=/etc/ppp/resolv.conf
snapshot=$private/resolv.conf
record=$state/result

# Walk from the root so that an unprivileged user cannot replace a component
# between the check and file operations. Symlinks are never followed here.
safe_dir() (
    remaining=${1#/}
    current=/
    while :; do
        [ ! -L "$current" ] && [ -d "$current" ] || exit 1
        permissions=$(/usr/bin/stat -c '%u:%a' -- "$current") || exit 1
        case $permissions in
            *[2367]?|*[2367]) exit 1 ;;
            0:*) ;;
            *) exit 1 ;;
        esac
        [ -n "$remaining" ] || break
        current=${current%/}/${remaining%%/*}
        case $remaining in
            */*) remaining=${remaining#*/} ;;
            *) remaining= ;;
        esac
    done
)

identity() {
    # Device, inode and nanosecond mtime identify the published file across a
    # rename and protect later edits or replacements by another owner.
    LC_ALL=C TZ=UTC0 /usr/bin/stat -c '%d:%i:%y' -- "$1"
}

read_record() {
    old_path='' old_id='' new_id=''
    if [ -f "$record" ]; then
        { IFS= read -r old_path && IFS= read -r old_id && IFS= read -r new_id; } < "$record"
    fi
}

owns() {
    [ "$1" = "$old_path" ] && [ ! -L "$1" ] && [ -f "$1" ] || return 1
    found_id=$(identity "$1") || return 1
    [ "$found_id" = "$old_id" ] || [ "$found_id" = "$new_id" ]
}

clear_result() {
    if [ -n "$old_path" ] && safe_dir "${old_path%/*}" && owns "$old_path"; then
        /usr/bin/rm -- "$old_path"
    fi
    /usr/bin/rm -f -- "$record"
}

publish() {
    path=$DOTM_PPPOE_DNS_PATH
    if [ "$path" != "$desired" ] || [ ! -s "$snapshot" ]; then
        clear_result
        return
    fi
    if [ -n "$old_path" ] && [ "$old_path" != "$path" ]; then
        clear_result
    fi

    parent=${path%/*}
    safe_dir "$parent"
    previous=
    if [ -e "$path" ] || [ -L "$path" ]; then
        owns "$path" || return 1
        previous=$found_id
    fi

    temporary=$(/usr/bin/mktemp "${parent}/.dotm-pppoe-dns.XXXXXXXX")
    pending=
    trap '/usr/bin/rm -f -- "$temporary"; if [ -n "$pending" ]; then /usr/bin/rm -f -- "$pending"; fi' EXIT
    pending=$(/usr/bin/mktemp "$state/result.XXXXXXXX")
    /usr/bin/cat -- "$snapshot" > "$temporary"
    /usr/bin/chown root:root -- "$temporary"
    /usr/bin/chmod 0644 -- "$temporary"

    # Record both possible identities before changing the file. A failed
    # replacement leaves the old identity usable for cleanup or a retry.
    printf '%s\n%s\n%s\n' "$path" "$previous" "$(identity "$temporary")" > "$pending"
    /usr/bin/mv -fT -- "$pending" "$record"
    if [ -n "$previous" ]; then
        /usr/bin/mv -fT -- "$temporary" "$path"
    else
        # A rename notifies resolver file watchers and refuses a new occupant.
        /usr/bin/mv --no-copy --update=none-fail -T -- "$temporary" "$path"
    fi
}

run_arch_dns_with_movable_input() (
    # Without resolvconf the packaged hook moves the input file. Give only
    # that hook a disposable copy, since a bind mount cannot be renamed.
    scratch=$(/usr/bin/mktemp -d "$private/arch-dns.XXXXXXXX") || return
    trap '/usr/bin/rm -rf -- "$scratch"' EXIT
    /usr/bin/cp -- "$raw" "$scratch/resolv.conf" || return
    # shellcheck disable=SC2016
    /usr/bin/unshare --mount --propagation private -- /usr/bin/sh -ec '
        /usr/bin/mount --bind "$1" /etc/ppp
        shift
        umask "$1"
        shift
        /usr/bin/sh /proc/self/fd/3 "$@" || :
        /usr/bin/umount /etc/ppp
        # Continue with the other supplied hooks in their ordinary view.
        /usr/bin/mount --bind /dev/null /etc/ppp/ip-up.d/00-dns.sh
        if [ -x /etc/ppp/ip-up ]; then
            exec /etc/ppp/ip-up "$@"
        fi
    ' sh "$scratch" "$original_umask" "$@" 3</etc/ppp/ip-up.d/00-dns.sh
)

run_hook() {
    hook=$PPP_SCRIPT_INSTANCE
    case $hook in
        net-pre-up)
            # pppd only writes when IPCP supplies DNS. Reset the bind-mounted
            # input before each negotiation, including in a persistent daemon.
            : > "$raw"
            /usr/bin/rm -f -- "$snapshot"
            ;;
        ip-pre-up)
            staging=$(/usr/bin/mktemp "$private/resolv.XXXXXXXX")
            /usr/bin/grep -Ex 'nameserver ([0-9]{1,3}\.){3}[0-9]{1,3}' -- "$raw" > "$staging" || [ "$?" -eq 1 ]
            /usr/bin/mv -fT -- "$staging" "$snapshot"
            ;;
        ip-up)
            if [ -n "${DOTM_PPPOE_DNS_PATH:-}" ]; then
                /usr/bin/env -u PPP_SCRIPT_INSTANCE /usr/bin/sh "$script" publish || :
            elif [ ! -s "$raw" ]; then
                unset USEPEERDNS
            elif [ ! -x /usr/bin/resolvconf ] && [ -x /etc/ppp/ip-up.d/00-dns.sh ]; then
                if run_arch_dns_with_movable_input "$@"; then
                    return
                fi
                unset USEPEERDNS
            fi
            ;;
        ip-down) /usr/bin/env -u PPP_SCRIPT_INSTANCE /usr/bin/sh "$script" clear || : ;;
    esac
    if [ -x "/etc/ppp/$hook" ]; then
        umask "$original_umask"
        exec "/etc/ppp/$hook" "$@"
    fi
}

case ${PPP_SCRIPT_INSTANCE:-} in
    net-pre-up|ip-pre-up|ip-up|ip-down)
        run_hook "$@"
        exit 0
        ;;
esac

if [ "$1" = prepare ]; then
    safe_dir /etc/ppp
    if [ -L "$raw" ] || { [ -e "$raw" ] && [ ! -f "$raw" ]; }; then
        exit 1
    fi
    if [ ! -e "$raw" ]; then
        (set -C; : > "$raw")
    fi
    safe_dir "$private"
    /usr/bin/install -m 0600 -- /dev/null "$private/input"
    if [ "${2:-}" = file ]; then
        /usr/bin/sh "$script" clear
    fi
    exit 0
fi
if [ "$1" = check-input ]; then
    [ "$raw" -ef "$private/input" ]
    exit
fi

[ -d "$state" ] || exit 0
safe_dir "$state"
exec 9>> "$state/lock"
/usr/bin/flock -x 9
read_record
case $1 in
    clear) clear_result ;;
    reconcile|publish)
        desired=$(/usr/bin/sed -n 's/^set DOTM_PPPOE_DNS_PATH=//p' -- "$peer")
        if [ "$1" = publish ]; then
            publish
        elif [ "$old_path" != "$desired" ]; then
            clear_result
        fi
        ;;
    *) exit 1 ;;
esac
