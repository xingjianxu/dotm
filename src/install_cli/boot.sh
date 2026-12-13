#!/usr/bin/env bash
# Source this module alongside boot.py. Public functions leave shell state intact.

_boot_call() {
    python3 -I "$(dirname -- "${BASH_SOURCE[0]}")/boot.py" "$@"
}

boot_packages()            { _boot_call packages "$@"; }
boot_paths()               { _boot_call paths "$@"; }
boot_plan() {
    if (($# != 2)); then
        printf 'usage: boot_plan LAYOUT INSTALL\n' >&2
        return 2
    fi
    _boot_call plan "$@"
}

boot_plan_with_hardware() {
    if (($# != 4)); then
        printf 'usage: boot_plan_with_hardware LAYOUT INSTALL FIRMWARE CPU\n' >&2
        return 2
    fi
    _boot_call plan "$@"
}
boot_preflight()           { _boot_call preflight "$@"; }
boot_bind()                { _boot_call bind "$@"; }
boot_prepare()             { _boot_call prepare "$@"; }
boot_install()             { _boot_call install "$@"; }
boot_verify()              { _boot_call verify "$@"; }
