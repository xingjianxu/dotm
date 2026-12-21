#!/bin/sh
# Managed by dotm (builtin/network/pppoe)
[ "$6" = dotm_pppoe ] || exit 0
tmp=$(/usr/bin/mktemp /run/.dotm-pppoe-dns.XXXXXX) || exit 0
[ -n "${DNS1:-}" ] && printf 'nameserver %s\n' "$DNS1" > "$tmp"
[ -n "${DNS2:-}" ] && [ "${DNS2:-}" != "${DNS1:-}" ] && printf 'nameserver %s\n' "$DNS2" >> "$tmp"
if [ -s "$tmp" ]; then
    /usr/bin/chmod 0644 -- "$tmp"
    /usr/bin/mv -f -- "$tmp" /run/dotm-pppoe-dns.conf
else
    /usr/bin/rm -f -- "$tmp" /run/dotm-pppoe-dns.conf
fi
