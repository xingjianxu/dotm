#!/bin/sh
# Managed by dotm (builtin/network/pppoe)
[ "$6" = dotm_pppoe ] || exit 0
/usr/bin/rm -f -- /run/dotm-pppoe-dns.conf
