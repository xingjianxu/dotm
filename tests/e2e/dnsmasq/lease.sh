#!/bin/sh
# Observe only the returned lease. Leave the guest's resolver and routes alone.
case "$1" in
    bound|renew|informed)
        printf 'ip=%s\nipv6=%s\ndns=%s\n' "${ip:-}" "${ipv6:-}" "${dns:-}"
        ;;
esac
