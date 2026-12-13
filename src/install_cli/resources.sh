#!/usr/bin/env bash
# Source this module to use the same resource entry points in an installer.

_dotm_resources() (
    local module_dir
    module_dir=$(dirname -- "${BASH_SOURCE[0]}") || return
    python3 -I "$module_dir/resources.py" "$@"
)

resources_check() { _dotm_resources check "$@"; }
resources_pack() { _dotm_resources pack "$@"; }
resources_unpack() { _dotm_resources unpack "$@"; }
resources_preflight() { _dotm_resources preflight "$@"; }
resources_install() { _dotm_resources install "$@"; }
