#!/usr/bin/sh
# Managed by dotm (builtin/network/pppoe)
set -eu
original_umask=$(umask)
umask 077

state=/var/lib/dotm-pppoe-dns
private=/run/dotm-pppoe-dns-private
script=/etc/ppp/dotm-dns.sh
config=/etc/dotm-pppoe-dns.conf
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
    old_path= old_id= new_id=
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

run_hook() {
    hook=$PPP_SCRIPT_INSTANCE
    if [ "${DOTM_PPPOE_DNS_PRIVATE:-}" = 1 ]; then
        case $hook in
            net-pre-up)
                # pppd writes its file only when IPCP supplies DNS. The input
                # starts absent even across persistent retries in one pppd.
                /usr/bin/rm -f -- "$raw" "$snapshot"
                ;;
            ip-pre-up)
                staging=$(/usr/bin/mktemp "$private/resolv.XXXXXXXX")
                if [ -f "$raw" ]; then
                    /usr/bin/grep -Ex 'nameserver ([0-9]{1,3}\.){3}[0-9]{1,3}' -- "$raw" > "$staging" || [ "$?" -eq 1 ]
                    /usr/bin/rm -- "$raw"
                fi
                /usr/bin/mv -fT -- "$staging" "$snapshot"
                ;;
            ip-up) /usr/bin/env -u PPP_SCRIPT_INSTANCE /usr/bin/sh "$script" publish || : ;;
            ip-down) /usr/bin/env -u PPP_SCRIPT_INSTANCE /usr/bin/sh "$script" clear || : ;;
        esac
    fi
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

if [ "$1" = start ]; then
    /usr/bin/sh "$script" clear
    # Keep the package's PPP configuration and hooks available as the lower
    # layer, and isolate this daemon's generated resolver file.
    /usr/bin/mount -t tmpfs -o mode=0700,nosuid,nodev,noexec tmpfs "$private"
    /usr/bin/mkdir -m 0755 -- "$private/upper"
    /usr/bin/mkdir -- "$private/work" "$private/host"
    /usr/bin/mount --bind /etc/ppp "$private/host"
    # Prevent the following overlay mount from propagating to this bind mount.
    /usr/bin/mount --make-private "$private/host"
    # Keep the peer file and IPv6 hooks live across dotm's atomic writes.
    # The IPv6 up hook checks the current peer file even in an older pppd.
    for entry in peers ipv6-up.d ipv6-down.d; do
        /usr/bin/ln -s -- "$private/host/$entry" "$private/upper/$entry"
    done
    : > "$private/upper/resolv.conf"
    if [ "$2" = file ]; then
        /usr/bin/mkdir -m 0755 -- "$private/upper/ip-up.d" "$private/upper/ip-down.d"
        : > "$private/upper/ip-up.d/00-dns.sh"
        : > "$private/upper/ip-down.d/00-dns.sh"
    fi
    /usr/bin/mount -t overlay overlay \
        -o "lowerdir=/etc/ppp,upperdir=$private/upper,workdir=$private/work" /etc/ppp
    umask "$original_umask"
    exec /usr/bin/pppd call dotm_pppoe nodetach nolog up_sdnotify set DOTM_PPPOE_DNS_PRIVATE=1
fi

[ -d "$state" ] || exit 0
safe_dir "$state"
exec 9>> "$state/lock"
/usr/bin/flock -x 9
read_record
case $1 in
    clear) clear_result ;;
    reconcile|publish)
        desired=$(/usr/bin/sed -n '2p' -- "$config")
        if [ "$1" = publish ]; then
            publish
        elif [ "$old_path" != "$desired" ]; then
            clear_result
        fi
        ;;
    *) exit 1 ;;
esac
