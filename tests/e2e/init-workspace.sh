#!/usr/bin/env bash
set -euo pipefail

# Use the real local plan entry against isolated machine configuration and state.
dotm_exe=$(realpath -e -- "$(command -v dotm)")
scratch=$(mktemp -d)
trap 'rm -rf -- "$scratch"' EXIT
umask 022
export HOME=$scratch/home XDG_CONFIG_HOME=$scratch/config XDG_CACHE_HOME=$scratch/cache
unset DOTM_WORKSPACE
mkdir -p "$HOME" "$XDG_CACHE_HOME" "$scratch/"{etc,var/lib/dotm,run/dotm,workspace,tmp}
printf 'root:x:0:0:root:%s:/bin/sh\n' "$HOME" >"$scratch/etc/passwd"
printf 'root:x:0:\ndotm:x:0:\n' >"$scratch/etc/group"
if [[ -L /run/current-system ]]; then
    ln -s "$(readlink -f /run/current-system)" "$scratch/run/current-system"
fi
nix_profiles=()
if [[ -d /etc/profiles ]]; then
    mkdir "$scratch/etc/profiles"
    nix_profiles+=(--ro-bind /etc/profiles /etc/profiles)
fi
cd "$scratch/workspace"

dotm() {
    bwrap --unshare-user --uid 0 --gid 0 --unshare-net \
        --ro-bind / / --proc /proc --dev /dev \
        --bind "$scratch/workspace" "$scratch/workspace" \
        --bind "$XDG_CACHE_HOME" "$XDG_CACHE_HOME" \
        --bind "$scratch/tmp" "$scratch/tmp" --setenv TMPDIR "$scratch/tmp" \
        --ro-bind "$scratch/var" /var --ro-bind "$scratch/run" /run \
        --ro-bind "$scratch/etc" /etc "${nix_profiles[@]}" \
        -- "$dotm_exe" "$@"
}

dotm init --json >"$scratch/init.json"
host=$(jq -er '.host' "$scratch/init.json")
[[ $host == "$(cat /proc/sys/kernel/hostname)" ]]
jq -e --arg host "$host" --arg workspace "$PWD" '
    .schema_version == 1 and .command == "init" and .exit_code == 0
    and .mode == "new" and .workspace == $workspace and (.repo_updated | not)
    and .written_files == ["hosts/\($host).rb", ".gitignore"]
' "$scratch/init.json" >/dev/null
test -f "hosts/$host.rb"
grep -Fxq '/.current/' .gitignore
test ! -e .current && test ! -e "$XDG_CONFIG_HOME"

dotm check --json >"$scratch/check.json" || { cat "$scratch/check.json" >&2; exit 1; }
jq -e --arg host "$host" '.command == "check" and .exit_code == 0 and [.hosts[].host] == [$host]' \
    "$scratch/check.json" >/dev/null
dotm plan --json >"$scratch/plan.json" || { cat "$scratch/plan.json" >&2; exit 1; }
jq -e --arg host "$host" '
    .command == "plan" and .exit_code == 0 and [.hosts[].host] == [$host]
    and (.hosts[0].changes | length == 0)
' "$scratch/plan.json" >/dev/null
test ! -e "$scratch/var/lib/dotm/state/state.db" && test ! -e "$scratch/run/dotm/apply.lock"
printf '%s\n' 'Initialized an empty workspace, checked it, and previewed the local host.'
