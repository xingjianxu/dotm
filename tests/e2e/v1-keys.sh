#!/usr/bin/env bash
set -euo pipefail
umask 077

if [[ $# != 1 || ! -f $1/current/ssh_config ]]; then
    echo 'Usage: v1-keys.sh /data/dotm/runs/<dual-run>' >&2
    exit 2
fi
exec python3 "$(dirname "$0")/v1-keys.py" lab "$1"
