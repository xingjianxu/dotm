#!/usr/bin/env bash
set -Eeuo pipefail
umask 077
export LC_ALL=C

here=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
fixture=$here/offline
source "$here/repository.sh"

prepare() (
    set +x
    local dotm output password workspace
    [[ $EUID != 0 && -e /etc/arch-release && $(uname -m) == x86_64 ]]
    [[ $(systemd-detect-virt --vm) == kvm ]]
    sudo -n true
    ruby --disable-gems -rerb -e 'abort "Ruby 3.4.x required" unless RUBY_VERSION.start_with?("3.4."); puts RUBY_VERSION'
    dotm=$(realpath -e -- "$1")
    output=$(realpath -m -- "$2")
    read -r password
    [[ $password =~ ^[a-f0-9]{16,}-aA9$ ]]
    mkdir -- "$output"
    workspace=$(mktemp -d -- "$(dirname -- "$output")/.dotm-t2-offline.XXXXXXXX")
    trap 'rm -rf -- "$workspace"' EXIT
    export XDG_CONFIG_HOME=$workspace/config XDG_CACHE_HOME=$workspace/cache
    export XDG_DATA_HOME=$workspace/data XDG_STATE_HOME=$workspace/state TMPDIR=$workspace/tmp
    mkdir -p -- "$TMPDIR" "$workspace/project/hosts"
    mkdir -- "$workspace/project/modules"
    cp -- "$fixture/module.rb" "$workspace/project/modules/offline.rb"
    cp -- "$fixture/host.rb" "$workspace/project/hosts/t2offline.rb"
    cd -- "$workspace/project"
    "$dotm" --version
    sha256sum < "$dotm" | cut -d ' ' -f1 > "$output/generator.sha256"
    root_hash=$(printf '%s\n' "$password" | openssl passwd -6 -stdin)
    python3 - "$workspace/project/hosts/t2offline.rb" "$root_hash" <<'PYTHON'
import sys
from pathlib import Path
path = Path(sys.argv[1])
path.write_text(path.read_text().replace("__T2_ROOT_PASSWORD_HASH__", sys.argv[2], 1))
PYTHON
    unset root_hash
    "$dotm" secret key init --identity "$workspace/keys.txt" > "$workspace/key-init.log"
    prepare_repository "$PWD"
    git worktree add --quiet --detach "$workspace/linked" main
    cd -- "$workspace/linked"
    dirty_repository "$PWD"
    python3 "$fixture/terminal.py" "$workspace/generate.log" generate \
        "$dotm" installer script --host t2offline --offline --identity "$workspace/keys.txt" \
        --output "$output/install-t2offline.sh" <<< "$password"
    unset password
    bash -n "$output/install-t2offline.sh"
    python3 "$fixture/payload.py" extract "$output/install-t2offline.sh" bundle.tar.zst "$output/ordinary-bundle.tar.zst"
    (cd -- "$output" && sha256sum install-t2offline.{sh,tar.zst} ordinary-bundle.tar.zst)
)

case ${1:-} in
    prepare) [[ $# == 4 && $2 == offline ]]; prepare "$3" "$4" ;;
    exercise) [[ $# == 3 && $2 == offline ]]; source "$fixture/exercise.sh"; exercise "$3" ;;
    verify) [[ $# == 2 && $2 == offline ]]; source "$here/verify.sh"; verify ;;
    *) printf 'usage: %s prepare offline DOTM OUTPUT | exercise offline INPUT | verify offline\n' "$0" >&2; exit 2 ;;
esac
