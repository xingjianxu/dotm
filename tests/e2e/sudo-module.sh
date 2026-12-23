#!/usr/bin/env bash
set -euo pipefail
umask 077

[[ $# == 1 && -f $1/current/ssh_config ]] || {
    echo 'Usage: sudo-module.sh /data/dotm/runs/<fresh-dual-run>' >&2
    exit 2
}
run=$1
config=$run/current/ssh_config
out=$(mktemp -d "$run/sudo-module.XXXXXXXX")
printf 'Evidence directory %s\n' "$out"

remote() { timeout 3m ssh -T -o BatchMode=yes -o ConnectTimeout=10 -F "$config" "$@"; }
root_guest() {
    local guest=$1
    shift
    remote "admin-$guest" "sudo -n $*"
}
record() {
    local expected=$1 label=$2 actual=0
    shift 2
    "$@" > "$out/$label.stdout" 2> "$out/$label.stderr" || actual=$?
    printf '%s\t%s\t%s\n' "$label" "$expected" "$actual" | tee -a "$out/status"
    if [[ $actual != "$expected" ]]; then
        cat "$out/$label.stdout" "$out/$label.stderr" >&2
        return 1
    fi
}

workspace=$(remote a 'mktemp -d /var/tmp/dotm-sudo.XXXXXXXX')
on_a() { remote a "cd '$workspace' && $1"; }
probe=dotm-sudo-probe
active=()
declare -A paths=([a]=/etc/sudoers.d/50-dotm [b]=/etc/sudoers.d/50-admin)
cleanup() {
    local guest
    for guest in "${active[@]}"; do
        root_guest "$guest" "bash -c 'rm -f -- ${paths[$guest]}; if id $probe >/dev/null 2>&1; then userdel $probe; fi'" || true
    done
    remote a "rm -rf -- '$workspace'" || true
}
trap cleanup EXIT

target_only='! command -v ruby && ! command -v git && ! findmnt -rn -t 9p,virtiofs'
record 0 a-version remote a 'sha256sum /usr/bin/dotm && pacman -Q dotm sudo && ruby --disable-gems -rerb -e "puts RUBY_VERSION"'
record 0 b-version remote b "$target_only && sha256sum /usr/bin/dotm && pacman -Q dotm sudo"
diff <(head -n 1 "$out/a-version.stdout") <(head -n 1 "$out/b-version.stdout")

on_a 'mkdir hosts'
write_host() {
    local guest=$1 wide=$2 extra=${3-'["# custom sudo extra", "Defaults lecture=never"]'}
    local dropin=
    [[ $guest != b ]] || dropin='dropin: "admin",'
    on_a 'cat > hosts/lab.rb' <<RUBY
use_module "system/sudo", $dropin extra_config: $extra, rules: {
  wide: $wide,
  restricted: {group: "wheel", run_as: "root", nopasswd: true, priority: 60,
               commands: [{path: "/usr/bin/echo", args: ["dotm-restricted"]}]}
}
RUBY
}

build_frame() {
    local label=$1 archive
    record 0 "$label-build" on_a 'dotm build --json --host lab'
    archive=$(python3 -c 'import json, sys; print(json.load(sys.stdin)["hosts"][0]["path"])' < "$out/$label-build.stdout")
    on_a "cat -- $(printf '%q' "$archive")" > "$out/$label.bundle"
    python3 - "$out/$label-build.stdout" "$out/$label.bundle" > "$out/$label.frame" <<'PYTHON'
import hashlib
import json
import sys
from pathlib import Path

build = json.loads(Path(sys.argv[1]).read_text())["hosts"][0]
payload = Path(sys.argv[2]).read_bytes()
assert hashlib.sha256(payload).hexdigest() == build["sha256"], build
header = dict(frame_version=1, expect_sha256=build["sha256"], bundle_size=len(payload), delete_decisions=[])
sys.stdout.buffer.write(json.dumps(header).encode() + b"\n" + payload)
PYTHON
}

for guest in a b; do
    path=${paths[$guest]}
    record 0 "$guest-clean-baseline" root_guest "$guest" "bash -s -- '$path' '$probe'" <<'GUEST'
set -euo pipefail
[[ ! -e $1 && ! -L $1 ]]
if id "$2" >/dev/null 2>&1; then
    echo "Probe account $2 already exists" >&2
    exit 1
fi
visudo -c
GUEST
    active+=("$guest")
    record 0 "$guest-probe-user" root_guest "$guest" "useradd -M -G wheel -s /bin/bash '$probe'"
    record 0 "$guest-preset" root_guest "$guest" '/usr/bin/dotm config set host lab'
    probe_sudo="/usr/bin/runuser -u '$probe' -- /usr/bin/sudo -k -n"
    record 1 "$guest-no-baseline-access" root_guest "$guest" "$probe_sudo /usr/bin/true"

    write_host "$guest" '{group: "wheel", nopasswd: true, commands: :all}'
    build_frame "$guest-initial"
    record 0 "$guest-apply" root_guest "$guest" '/usr/bin/dotm __target --mode apply --json' < "$out/$guest-initial.frame"
    record 0 "$guest-permissions-and-syntax" root_guest "$guest" "bash -s -- '$path'" <<'GUEST'
set -euo pipefail
stat -c '%a %U:%G' /etc/sudoers.d | grep -Fx '750 root:root'
stat -c '%a %U:%G' "$1" | grep -Fx '440 root:root'
grep -Fx '%wheel ALL=(ALL:ALL) NOPASSWD: ALL' "$1"
grep -Fx '%wheel ALL=(root) NOPASSWD: /usr/bin/echo dotm-restricted' "$1"
tail -n 2 "$1" | diff - <(printf '%s\n' '# custom sudo extra' 'Defaults lecture=never')
visudo -c
GUEST
    record 0 "$guest-wheel-true" root_guest "$guest" "$probe_sudo /usr/bin/true"
    record 0 "$guest-wheel-list" root_guest "$guest" "$probe_sudo -l"
    grep -F 'NOPASSWD: ALL' "$out/$guest-wheel-list.stdout"

    record 0 "$guest-drift" root_guest "$guest" "chmod 0644 '$path'"
    record 0 "$guest-drift-plan" root_guest "$guest" '/usr/bin/dotm __target --mode plan --json' < "$out/$guest-initial.frame"
    python3 - "$path" "$out/$guest-drift-plan.stdout" <<'PYTHON'
import json
import sys
from pathlib import Path

host, = json.loads(Path(sys.argv[2]).read_text())["hosts"]
change = next(entry for entry in host["changes"] if entry["path"] == sys.argv[1])
assert change["diff"] == [{"attribute": "mode", "before": 0o644, "after": 0o440}], change
PYTHON
    record 0 "$guest-drift-repair" root_guest "$guest" '/usr/bin/dotm __target --mode apply --json' < "$out/$guest-initial.frame"
    record 0 "$guest-repaired-mode" root_guest "$guest" "stat -c '%a %U:%G' '$path'"
    grep -Fx '440 root:root' "$out/$guest-repaired-mode.stdout"

    record 0 "$guest-before-revoke-inode" root_guest "$guest" "stat -c '%i' '$path'"
    write_host "$guest" nil
    build_frame "$guest-revoked"
    record 0 "$guest-revoke-apply" root_guest "$guest" '/usr/bin/dotm __target --mode apply --json' < "$out/$guest-revoked.frame"
    record 0 "$guest-after-revoke-inode" root_guest "$guest" "stat -c '%i' '$path'"
    if cmp -s "$out/$guest-before-revoke-inode.stdout" "$out/$guest-after-revoke-inode.stdout"; then
        echo "$guest did not replace $path after revocation" >&2
        exit 1
    fi
    record 1 "$guest-wheel-revoked" root_guest "$guest" "$probe_sudo /usr/bin/true"
    record 0 "$guest-restricted-allowed" root_guest "$guest" "$probe_sudo /usr/bin/echo dotm-restricted"
    grep -Fx 'dotm-restricted' "$out/$guest-restricted-allowed.stdout"
    record 1 "$guest-restricted-args-denied" root_guest "$guest" "$probe_sudo /usr/bin/echo wrong-argument"

    record 0 "$guest-before-invalid" root_guest "$guest" "bash -c 'stat -c \"%i %a %U:%G\" \"$path\"; sha256sum \"$path\"'"
    write_host "$guest" nil '"%wheel ALL=("'
    build_frame "$guest-invalid"
    record 1 "$guest-invalid-apply" root_guest "$guest" '/usr/bin/dotm __target --mode apply --json' < "$out/$guest-invalid.frame"
    python3 - "$out/$guest-invalid-apply.stdout" <<'PYTHON'
import json
import sys
from pathlib import Path

host, = json.loads(Path(sys.argv[1]).read_text())["hosts"]
assert any(
    "file validation failed" in err["message"] and "syntax error" in err["message"]
    for err in host["errors"]
), host
PYTHON
    record 0 "$guest-after-invalid" root_guest "$guest" "bash -c 'stat -c \"%i %a %U:%G\" \"$path\"; sha256sum \"$path\"'"
    cmp "$out/$guest-before-invalid.stdout" "$out/$guest-after-invalid.stdout"
    record 0 "$guest-clean-and-valid" root_guest "$guest" "bash -s -- '$path'" <<'GUEST'
set -euo pipefail
[[ -z $(find /etc/sudoers.d -maxdepth 1 \( -name '.dotm-*' -o -name "${1##*/}.bak*" \) -print) ]]
visudo -c
GUEST
done

record 0 b-target-only remote b "$target_only"
