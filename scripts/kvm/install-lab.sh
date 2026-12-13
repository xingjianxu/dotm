#!/usr/bin/env bash
set -euo pipefail

if ! command -v python3 >/dev/null; then
    echo 'dotm install KVM: install Python 3 on the host' >&2
    exit 1
fi
exec python3 -B "$(dirname -- "$0")/install-lab.py" "$@"
