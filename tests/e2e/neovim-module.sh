#!/usr/bin/env bash
set -euo pipefail
source "$(dirname "$0")/original-fixture.sh"
umask 077

[[ $# == 1 && -f $1/current/ssh_config ]] || {
    echo 'Usage: neovim-module.sh /data/dotm/runs/<fresh-dual-run>' >&2
    exit 2
}
config=$1/current/ssh_config
out=$(mktemp -d "$1/neovim-module.XXXXXXXX")
printf 'Evidence directory %s\n' "$out"

remote() { timeout 5m ssh -T -o BatchMode=yes -o ConnectTimeout=5 -F "$config" "$@"; }
root_guest() { remote "admin-$1" "sudo -n $2"; }
record() {
    local expected=$1 label=$2 actual=0
    shift 2
    "$@" > "$out/$label.stdout" 2> "$out/$label.stderr" || actual=$?
    printf '%s\t%s\t%s\n' "$label" "$expected" "$actual" | tee -a "$out/status"
    if (( actual != expected )); then
        cat "$out/$label.stdout" "$out/$label.stderr" >&2
        return 1
    fi
}

workspace=$(remote a 'mktemp -d /var/tmp/dotm-neovim.XXXXXXXX')
on_a() { remote a "cd '$workspace' && $1"; }
write_host() { printf '%s\n' "$1" | on_a 'cat > hosts/lab.rb'; }
target_only() {
    remote b "! command -v git && test ! -e '$workspace' && ! findmnt -rn -t 9p,virtiofs"
}
packaged_editors() {
    remote "$1" 'bash -s' <<'GUEST'
set -euo pipefail
for path in /usr/bin/vi /usr/bin/vim; do
    if [[ -e $path || -L $path ]]; then
        stat -c '%i %a %U:%G %N' "$path"
        if [[ -f $path ]]; then sha256sum "$path"; fi
    else
        printf 'absent %s\n' "$path"
    fi
done
GUEST
}
check_aliases() {
    remote "$1" 'env -i PATH=/usr/local/sbin:/usr/local/bin:/usr/bin /usr/bin/sh -s' <<'GUEST'
set -eu
test "$(id -un)" = runner
expected=$(nvim --version)
for name in vi vim; do
    path=/usr/local/bin/$name
    test "$(command -v "$name")" = "$path"
    test "$(readlink "$path")" = /usr/bin/nvim
    test "$(stat -c '%U:%G' "$path")" = root:root
    test "$("$name" --version)" = "$expected"
    printf '%s -> %s\n' "$path" "$(readlink "$path")"
done
printf '%s\n' "$expected"
pacman -Q neovim
test "$(pacman -Qqo /usr/bin/nvim)" = neovim
GUEST
}

# Only the two isolated roles may be modified by this script.
record 0 a-version remote a 'sha256sum /usr/bin/dotm && pacman -Q dotm && uname -r && ruby --disable-gems -rerb -e "puts RUBY_VERSION; abort unless RUBY_VERSION.start_with?(%q{3.4.})"'
record 0 b-version remote b 'sha256sum /usr/bin/dotm && pacman -Q dotm && uname -r'
diff <(head -n 1 "$out/a-version.stdout") <(head -n 1 "$out/b-version.stdout")
record 0 b-target-before target_only
for role in a b; do
    record 0 "$role-fresh" remote "$role" 'bash -s' <<'GUEST'
set -euo pipefail
shopt -s nullglob
backups=(/usr/local/bin/{vi,vim}.bak*)
[[ ${#backups[@]} == 0 ]]
for path in /usr/bin/nvim /usr/local/bin/vi /usr/local/bin/vim; do
    [[ ! -e $path && ! -L $path ]]
done
! pacman -Qq neovim
GUEST
    record 0 "$role-packaged-editors-before" packaged_editors "$role"
    record 0 "$role-host" root_guest "$role" 'dotm config set host lab'
done
on_a 'mkdir hosts'

record 0 b-original-entry root_guest b 'bash -s' <<'GUEST'
set -euo pipefail
install -d -m 0755 /usr/local/bin
printf '#!/usr/bin/sh\nprintf "Previous vi\\n"\n' > /usr/local/bin/vi
chmod 0755 /usr/local/bin/vi
sha256sum /usr/local/bin/vi
GUEST
write_host 'use_module "editor/neovim", package: nil, vim_alias: false'
record 0 b-missing-plan on_a 'dotm plan --host lab --json'
jq -e '.hosts[0] | ((.packages.official // []) | length == 0) and
    (.changes | map(.path) == ["/usr/local/bin/vi"])' "$out/b-missing-plan.stdout" >/dev/null
record 1 b-missing-apply on_a 'dotm apply --host lab --json'
grep -Fq 'symlink validation failed' "$out/b-missing-apply.stdout"
record 0 b-entry-preserved remote b 'test ! -L /usr/local/bin/vi && test ! -e /usr/local/bin/vi.bak && sha256sum /usr/local/bin/vi'
cmp "$out/b-original-entry.stdout" "$out/b-entry-preserved.stdout"

write_host 'use_module "editor/neovim"'
for role in a b; do
    target=()
    if [[ $role == b ]]; then target=(--host lab); fi
    record 0 "$role-first-plan" on_a "dotm plan ${target[*]} --json"
    jq -e '.hosts[0] | .packages.official == ["neovim"] and
        (.changes | map(.path) | sort == ["/usr/local/bin/vi", "/usr/local/bin/vim"])' \
        "$out/$role-first-plan.stdout" >/dev/null
    record 0 "$role-first-apply" on_a "dotm apply ${target[*]} --json"
    record 0 "$role-effective" check_aliases "$role"
    record 0 "$role-first-links" remote "$role" 'stat -c "%i %N" /usr/local/bin/vi /usr/local/bin/vim'
    record 0 "$role-repeat-apply" on_a "dotm apply ${target[*]} --json"
    record 0 "$role-repeat-plan" on_a "dotm plan ${target[*]} --json"
    record 0 "$role-repeat-links" remote "$role" 'stat -c "%i %N" /usr/local/bin/vi /usr/local/bin/vim'
    cmp "$out/$role-first-links.stdout" "$out/$role-repeat-links.stdout"
    jq -e '.hosts[0] | ((.packages.official // []) | length == 0) and
        (.changes | length == 2 and all(.kind == "symlink" and .change == "unchanged"))' \
        "$out/$role-repeat-plan.stdout" >/dev/null
done
digest=$(jq -er '.hosts[0].bundle_sha256' "$out/a-first-apply.stdout")
jq -e --arg digest "$digest" '.hosts[0].bundle_sha256 == $digest' "$out/b-first-apply.stdout" >/dev/null

payload=$(fixture_original_payload "$out/b-first-apply.stdout" /usr/local/bin/vi)
record 0 b-backup root_guest b "sha256sum '$payload'"
cmp <(cut -d' ' -f1 "$out/b-original-entry.stdout") <(cut -d' ' -f1 "$out/b-backup.stdout")

withdraw() {
    local role=$1 label=$2 path=$3 archive target=()
    if [[ $role == b ]]; then target=(--host lab); fi
    record 0 "$role-$label-plan" on_a "dotm plan ${target[*]} --json"
    record 0 "$role-$label-build" on_a 'dotm build --host lab --json'
    archive=$(jq -er '.hosts[0].path' "$out/$role-$label-build.stdout")
    on_a "cat -- $(printf '%q' "$archive")" > "$out/$role-$label.bundle"
    # Feed the exact planned bundle and fingerprint through the target protocol.
    python3 - "$out/$role-$label-plan.stdout" "$out/$role-$label.bundle" "$path" \
        > "$out/$role-$label.frame" <<'PY'
import hashlib
import json
import sys
from pathlib import Path

host, = json.loads(Path(sys.argv[1]).read_text())["hosts"]
bundle = Path(sys.argv[2]).read_bytes()
digest = hashlib.sha256(bundle).hexdigest()
assert host["bundle_sha256"] == digest, host
candidate, = host["delete_candidates"]
assert candidate["path"] == sys.argv[3], candidate
header = dict(
    frame_version=1, expect_sha256=digest, bundle_size=len(bundle),
    delete_decisions=[dict(path=candidate["path"], fingerprint=candidate["fingerprint"], action="delete")],
)
sys.stdout.buffer.write(json.dumps(header).encode() + b"\n" + bundle)
PY
    record 0 "$role-$label-apply" root_guest "$role" 'dotm __target --mode apply --json' < "$out/$role-$label.frame"
}

write_host 'use_module "editor/neovim", vi_alias: false'
for role in a b; do
    withdraw "$role" vi-withdrawal /usr/local/bin/vi
    record 0 "$role-vim-remains" remote "$role" 'test ! -e /usr/local/bin/vi && test ! -L /usr/local/bin/vi && test "$(readlink /usr/local/bin/vim)" = /usr/bin/nvim'
done
record 0 b-restore-original root_guest b "install -o root -g root -m 0755 '$payload' /usr/local/bin/vi"
record 0 b-restored-hash remote b 'sha256sum /usr/local/bin/vi'
cmp "$out/b-original-entry.stdout" "$out/b-restored-hash.stdout"
record 0 b-restored-vi remote b 'test "$(env -i PATH=/usr/local/bin:/usr/bin vi)" = "Previous vi"'

write_host '# Withdraw the Neovim module'
for role in a b; do
    withdraw "$role" module-withdrawal /usr/local/bin/vim
    record 0 "$role-neovim-remains" remote "$role" 'test ! -e /usr/local/bin/vim && test ! -L /usr/local/bin/vim && pacman -Q neovim'
    record 0 "$role-packaged-editors-after" packaged_editors "$role"
    cmp "$out/$role-packaged-editors-before.stdout" "$out/$role-packaged-editors-after.stdout"
done
record 0 b-restored-vi-final remote b 'test "$(env -i PATH=/usr/local/bin:/usr/bin vi)" = "Previous vi"'
record 0 b-target-after target_only

printf 'Neovim module acceptance passed on both Arch guests.\n'
