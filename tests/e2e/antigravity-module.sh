#!/usr/bin/env bash
set -euo pipefail
umask 077

[[ $# == 1 && -f $1/current/ssh_config ]] || {
    printf '%s\n' 'Usage: antigravity-module.sh /data/dotm/runs/<dual-run>' >&2
    exit 2
}
config=$1/current/ssh_config
out=$(mktemp -d "$1/antigravity-module.XXXXXXXX")
printf 'Evidence directory %s\n' "$out"

remote() { timeout 15m ssh -T -F "$config" "$@"; }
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

workspace=$(remote a 'mktemp -d /var/tmp/dotm-antigravity.XXXXXXXX')
on_a() { remote a "cd '$workspace' && $1"; }
snapshot() {
    remote "admin-$1" 'sudo -n bash -s' <<'GUEST'
set -euo pipefail
cd /home
find agyfixture agyempty -printf '%y %m %u %g %p %l\n' | LC_ALL=C sort
find agyfixture agyempty -type f -print0 | LC_ALL=C sort -z | xargs -0r sha256sum
GUEST
}
packages() {
    python3 - "$out/$1.stdout" "$2" "$3" "${4:-}" <<'PY'
import json
import sys

path, status, expected, digest = sys.argv[1:]
with open(path) as stream:
    host, = json.load(stream)["hosts"]
assert host["status"] == status, host["status"]
packages = host.get("packages", {})
assert (packages.get("aur") or []) == expected.split(), packages
assert not packages.get("official"), packages
if expected:
    assert packages["aur_user"] == "labadmin", packages
assert not host.get("changes"), host["changes"]
assert not host.get("delete_candidates"), host["delete_candidates"]
if digest:
    assert host["bundle_sha256"] == digest
PY
}

record 0 versions-a remote admin-a 'sha256sum /usr/bin/dotm && pacman -Q dotm base-devel && paru --version && ruby -v && uname -r'
record 0 versions-b remote admin-b 'sha256sum /usr/bin/dotm && pacman -Q dotm && uname -r && ! command -v ruby && ! command -v paru && ! findmnt -rn -t 9p,virtiofs'
diff <(head -1 "$out/versions-a.stdout") <(head -1 "$out/versions-b.stdout")

for guest in a b; do
    logical=lab
    [[ $guest != a ]] || logical=control
    record 0 "setup-$guest" remote "admin-$guest" "sudo -n bash -s -- '$logical'" <<'GUEST'
set -euo pipefail
if command -v agy >/dev/null; then
    printf '%s\n' 'Expected a fresh target without agy' >&2
    exit 1
fi
dotm config set host "$1"
dotm config set aur_user labadmin
useradd -m -U agyfixture
useradd -m -U agyempty
runuser -u agyfixture -- bash -c '
    umask 077
    mkdir -p ~/.gemini/antigravity-cli
    printf "%s\n" "{\"notifications\":false}" > ~/.gemini/antigravity-cli/settings.json
'
GUEST
    record 0 "home-before-$guest" snapshot "$guest"
done

record 0 workspace on_a 'mkdir hosts && cat > hosts/control.rb && cp hosts/control.rb hosts/lab.rb' <<'RUBY'
use_module "dev/antigravity"
RUBY
record 0 build on_a 'dotm build --host control'
digest=$(python3 -c 'import json, sys; print(json.load(sys.stdin)["sha256"])' < "$out/build.stdout")
record 0 local-plan on_a 'dotm plan --sudo --json'
packages local-plan complete antigravity-cli "$digest"
record 0 local-apply on_a 'dotm apply --sudo --json'
packages local-apply succeeded antigravity-cli "$digest"
record 0 installed remote admin-a 'pacman -Q antigravity-cli && pacman -Qo /usr/bin/agy && sudo -n runuser -u agyfixture -- /usr/bin/agy --version'

record 0 local-repeat on_a 'dotm apply --sudo --json'
packages local-repeat succeeded '' "$digest"
record 0 remove-declaration on_a 'printf "# withdrawn\n" > hosts/control.rb'
record 0 local-withdrawn on_a 'dotm apply --sudo --json'
packages local-withdrawn succeeded ''
record 0 package-retained remote admin-a 'pacman -Q antigravity-cli'

record 3 remote-no-paru on_a 'dotm apply --host lab --sudo --json'
grep -Fq '/usr/bin/paru' "$out/remote-no-paru.stderr"
record 0 skip-package on_a 'cat > hosts/lab.rb' <<'RUBY'
use_module "dev/antigravity", package: nil
RUBY
record 0 remote-skip-plan on_a 'dotm plan --host lab --json'
packages remote-skip-plan complete ''
record 0 remote-skip-apply on_a 'dotm apply --host lab --sudo --json'
packages remote-skip-apply succeeded ''
record 0 target-only remote b "test ! -e '$workspace' && ! command -v agy && ! command -v paru && ! command -v ruby && ! findmnt -rn -t 9p,virtiofs"

for guest in a b; do
    record 0 "home-after-$guest" snapshot "$guest"
    cmp "$out/home-before-$guest.stdout" "$out/home-after-$guest.stdout"
done
