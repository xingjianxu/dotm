#!/usr/bin/bash
# The caller provides a fresh, private mount namespace inside the install chroot.
profile=$1
config=$2

real_directory() {
    [[ -d $1 && $(/usr/bin/realpath -e -- "$1") == "$1" ]]
}

real_directory /var/lib/caddy
/usr/bin/mount -n -o rbind,ro=recursive / /

# Match the paths available to the online validator. Re-enable writes only on
# the named directories and keep any other mounts under the target read-only.
writable=(/var/lib/caddy)
if [[ $profile != cloudflare ]]; then
    for path in /run/caddy /var/log/caddy; do
        if [[ -e $path || -L $path ]]; then
            writable+=("$path")
        fi
    done
fi
for path in "${writable[@]}"; do
    real_directory "$path"
    /usr/bin/mount -n --bind "$path" "$path"
    /usr/bin/mount -n -o remount,bind,rw "$path"
done

for path in /home /root /run/user; do
    if [[ -e $path || -L $path ]]; then
        real_directory "$path"
        /usr/bin/mount -n -t tmpfs -o ro,mode=000,nosuid,nodev,noexec tmpfs "$path"
    fi
done
for path in /tmp /var/tmp; do
    real_directory "$path"
    /usr/bin/mount -n -t tmpfs -o mode=1777,nosuid,nodev tmpfs "$path"
done

environment=()
envfile=/var/lib/caddy/envfile
if [[ $profile != official && ( -e $envfile || -L $envfile ) ]]; then
    [[ -f $envfile && ! -L $envfile && $(/usr/bin/stat -c '%u:%g:%a' -- "$envfile") == 0:0:600 ]]
    copy=$(/usr/bin/mktemp /tmp/dotm-caddy.XXXXXXXX)
    /usr/bin/dd if="$envfile" of="$copy" iflag=nofollow,nonblock,fullblock bs=65536 count=1 status=none
    [[ $(/usr/bin/stat -c %s -- "$copy") -lt 65536 ]]
    # Caddy and systemd read these literal assignments identically. Fail closed
    # on other syntax since the two parsers do not agree on all env files.
    status=0
    /usr/bin/grep -aqvE '^([[:blank:]]*(#.*)?|CF_(API|ZONE)_TOKEN=[A-Za-z0-9_-]*[[:blank:]]*)$' "$copy" || status=$?
    [[ $status == 1 ]]
    /usr/bin/chown caddy:caddy "$copy"
    /usr/bin/chmod 0400 "$copy"
    environment=(--envfile "$copy")
fi

exec /usr/bin/setpriv --reuid caddy --regid caddy --init-groups --no-new-privs --reset-env -- \
    /usr/bin/env XDG_CONFIG_HOME=/etc XDG_DATA_HOME=/var/lib \
    /usr/bin/caddy validate --adapter caddyfile --config "$config" "${environment[@]}"
