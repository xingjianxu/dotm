#!/usr/bin/sh
# Managed by dotm (builtin/network/imnulogin)

if [ "$#" -ne 0 ]; then
    printf '%s\n' 'Usage: imnulogin' >&2
    exit 2
fi

if [ "$(/usr/bin/id -u)" != 0 ]; then
    exec /usr/bin/pkexec --disable-internal-agent /usr/local/bin/imnulogin
fi

cd / || exit 1
exec /usr/bin/env -i /usr/bin/systemctl --system --no-ask-password --job-mode=fail start imnulogin.service
