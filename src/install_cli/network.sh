# shellcheck shell=bash

live_network_connect() {
    if [[ $# -ne 2 ]]; then
        printf '%s\n' '用法: live_network_connect DIR WORK' >&2
        return 1
    fi
    python3 -I "$(dirname -- "${BASH_SOURCE[0]}")/network.py" connect "$1" "$2"
}

live_network_cleanup() {
    if [[ $# -ne 1 ]]; then
        printf '%s\n' '用法: live_network_cleanup WORK' >&2
        return 1
    fi
    python3 -I "$(dirname -- "${BASH_SOURCE[0]}")/network.py" cleanup "$1"
}
