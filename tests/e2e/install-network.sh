#!/usr/bin/env bash
set -euo pipefail
umask 077

here=$(cd -- "$(dirname -- "$0")" && pwd)
module=$here/../../src/install_cli/network.sh
if [[ $# == 0 ]]; then
    [[ -f $module ]] || { printf 'Missing network module: %s\n' "$module" >&2; exit 1; }
    test_script=$here/install-network/cases.py
    test_args=("$module")
elif [[ $# == 2 && $1 == --online-probes && -x $2 ]]; then
    test_script=$here/install-network/online_probes.py
    test_args=("$(realpath -e -- "$2")")
else
    printf '%s\n' 'Usage: install-network.sh [--online-probes PATH_TO_DOTM]' >&2
    exit 2
fi

# Hide all services and run files from the parent mount namespace, including those
# that share the kernel with the test. On NixOS /run can also contain PATH symlinks.
resolved=()
IFS=: read -ra entries <<< "$PATH"
for entry in "${entries[@]}"; do
    if [[ -d $entry ]]; then
        resolved+=("$(realpath -- "$entry")")
    fi
done
PATH=$(IFS=:; printf '%s' "${resolved[*]}")
export PATH
namespace=(--mount --net --propagation private)
if (( EUID != 0 )); then
    namespace+=(--user --map-root-user)
fi
exec unshare "${namespace[@]}" bash -eu -c '
    mount -t tmpfs -o mode=0755,nosuid,nodev tmpfs /run
    mkdir -p /run/systemd/network
    script=$1
    shift
    exec python3 -B "$script" "$@"
' network-test "$test_script" "${test_args[@]}"
