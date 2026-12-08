#!/usr/bin/env bash
set -euo pipefail

if ! command -v python3 >/dev/null; then
    echo 'dotm KVM: install Python 3 on the host' >&2
    exit 1
fi
exec python3 "$(dirname -- "$0")/lab.py" "$@"
