#!/usr/bin/env bash
set -euo pipefail

if (( $# != 2 )); then
    printf '%s\n' 'Usage: prepare-arch.sh REQUIREMENTS_DIR OUTPUT_DIR' >&2
    exit 2
fi

module=$(realpath -- "$(dirname -- "${BASH_SOURCE[0]}")/resources.py")
if (( EUID == 0 )); then
    exec /usr/bin/python3 -I "$module" prepare "$@"
fi

# Python checks the platform before asking for sudo.
exec python3 -I "$module" prepare "$@"
