#!/bin/sh
case "$1" in
    bound|renew)
        printf 'address=%s\nrouter=%s\ndns=%s\nlease=%s\ndomain=%s\nsearch=%s\n' \
            "${ip:-}" "${router:-}" "${dns:-}" "${lease:-}" "${domain:-}" "${search:-}"
        ;;
esac
