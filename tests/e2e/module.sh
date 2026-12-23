#!/usr/bin/env bash
set -euo pipefail
umask 077

if [[ $# != 2 || ! -f $1/current/ssh_config || ! -f $2 ]]; then
    echo 'Usage: module.sh /data/dotm/runs/<dual-run> <previous-dotm-arch-package>' >&2
    exit 2
fi

run=$1
previous=$2
out=$(mktemp -d "$run/module.XXXXXXXX")
guest_ssh=$run/current/ssh_config
remote() { ssh -T -F "$guest_ssh" "$@"; }
on_a() { remote a "cd '$repo' && $1"; }
step() {
    local expected=$1 label=$2 code=0
    shift 2
    "$@" > "$out/$label.stdout" 2> "$out/$label.stderr" || code=$?
    printf '%s %s\n' "$label" "$code" >> "$out/status"
    if [[ $code != "$expected" ]]; then
        cat "$out/$label.stdout" "$out/$label.stderr" >&2
        printf '%s returned %s (expected %s)\n' "$label" "$code" "$expected" >&2
        return 1
    fi
}

frame() {
    python3 - "$1" <<'PYTHON'
import hashlib
import json
import pathlib
import sys

bundle = pathlib.Path(sys.argv[1]).read_bytes()
metadata = {
    "frame_version": 1,
    "bundle_size": len(bundle),
    "expect_sha256": hashlib.sha256(bundle).hexdigest(),
    "delete_decisions": [],
}
sys.stdout.buffer.write(json.dumps(metadata).encode() + b"\n" + bundle)
PYTHON
}

printf 'Evidence directory %s\n' "$out"
step 0 version-a remote a 'pacman -Q dotm; sha256sum /usr/bin/dotm; ruby --disable-gems -rerb -e "puts RUBY_VERSION"'
step 0 version-b remote b 'set -e; pacman -Q dotm; sha256sum /usr/bin/dotm; ! command -v ruby && ! command -v git && ! findmnt -rn -t 9p,virtiofs'
diff <(awk '/\/usr\/bin\/dotm/{print $1}' "$out/version-a.stdout") <(awk '/\/usr\/bin\/dotm/{print $1}' "$out/version-b.stdout")
step 0 old-dotm remote b 'cd /var/tmp && bsdtar -xOf - usr/bin/dotm > issue65-old-dotm && chmod 700 issue65-old-dotm' < "$previous"
step 0 old-builder remote a 'cd /var/tmp && bsdtar -xOf - usr/bin/dotm > issue65-old-dotm && chmod 700 issue65-old-dotm' < "$previous"
repo=$(remote a 'mktemp -d /var/tmp/dotm-module.XXXXXXXX')
step 0 fixture on_a 'bash -s' <<'GUEST'
set -euo pipefail
mkdir -p hosts features modules/shared modules/right
for host in dotm-control dotm-target; do
    cat > "hosts/$host.rb" <<'RUBY'
default_user "runner"
use_feature "dev"
use_feature "ops"
RUBY
done
cat > features/dev.rb <<'RUBY'
use_module "@/left", email: "build@example.org"
RUBY
cat > features/ops.rb <<'RUBY'
use_module "@/right"
RUBY
cat > modules/left.rb <<'RUBY'
param :email, required: true
use_module "@/shared", email: params[:email], editor: "vim", aliases: { st: "status" }
file "~/module-conflict", content: "left", mode: 0o600
RUBY
cat > modules/right/module.rb <<'RUBY'
use_module "@/shared", editor: "nvim", aliases: { lg: "log" }
file "~/module-conflict", content: "right", mode: 0o600
RUBY
cat > modules/shared.rb <<'RUBY'
param :email, required: true
param :editor
param :aliases, merge: :by_key
file "~/module-settings", content: template("settings.erb")
RUBY
cat > modules/shared/settings.erb <<'ERB'
<%= host_id %> <%= target_user %> <%= params[:email] %> <%= params[:editor] %> <%= params[:aliases].keys.join(",") %>
ERB
printf 'imported settings\n' > "$HOME/module-imported"
GUEST

step 2 parameter-conflict on_a 'dotm build --host dotm-target'
grep -F "conflicting parameter :editor" "$out/parameter-conflict.stderr"
grep -F "modules/right/module.rb:1" "$out/parameter-conflict.stderr"
step 0 host-parameters on_a 'bash -s' <<'GUEST'
set -euo pipefail
for host in dotm-control dotm-target; do
    printf 'use_module "@/shared", editor: "hx"\n' >> "hosts/$host.rb"
done
GUEST

step 0 import on_a 'dotm import "$HOME/module-imported" modules/shared.rb --user runner && rm "$HOME/module-imported"'
step 4 resource-conflict on_a 'dotm plan --host dotm-target --json'
grep -Fq 'conflicting module values' "$out/resource-conflict.stdout"
step 4 reject-apply on_a 'dotm apply --host dotm-target --json'
step 0 unchanged-after-rejection remote b 'test ! -e "$HOME/module-settings" && test ! -e "$HOME/module-imported"'
step 0 host-resources on_a 'bash -s' <<'GUEST'
set -euo pipefail
for host in dotm-control dotm-target; do
    printf 'file "~/module-conflict", content: "chosen"\n' >> "hosts/$host.rb"
done
GUEST

step 0 builds on_a 'dotm build --json --host dotm-control --host dotm-target'
bundle=$(remote a "cd '$repo' && dotm build --json --host dotm-target | ruby -rjson -e 'puts JSON.parse(STDIN.read).fetch(\"hosts\").fetch(0).fetch(\"path\")'")
remote a "cat '$bundle'" > "$out/module.dotm"
frame "$out/module.dotm" > "$out/module.frame"
step 4 legacy-rejects-module remote b '/var/tmp/issue65-old-dotm plan --bundle - --json' < "$out/module.frame"
grep -F 'module_resource_resolution' "$out/legacy-rejects-module.stderr"
step 0 legacy-build on_a 'bash -s' <<'GUEST'
set -euo pipefail
mkdir -p legacy/hosts
printf "default_user 'runner'\nfile '~/module-legacy', content: 'old bundle'\n" > legacy/hosts/dotm-target.rb
cd legacy
/var/tmp/issue65-old-dotm build --host dotm-target
GUEST
legacy_bundle=$(python3 -c 'import json,sys; print(json.load(sys.stdin)["path"])' < "$out/legacy-build.stdout")
remote a "cat '$legacy_bundle'" > "$out/legacy.dotm"
frame "$out/legacy.dotm" > "$out/legacy.frame"
step 0 reads-legacy-bundle remote b 'dotm __target --mode plan --json' < "$out/legacy.frame"
grep -Fq 'module-legacy' "$out/reads-legacy-bundle.stdout"
step 0 previews on_a 'dotm plan --json && dotm plan --host dotm-target --json'
step 0 apply-a on_a 'dotm apply --json'
step 0 apply-b on_a 'dotm apply --host dotm-target --json'
for pair in 'a dotm-control' 'b dotm-target'; do
    read -r role host <<< "$pair"
    step 0 "verify-$role" remote "$role" "set -e
        grep -Fx '$host runner build@example.org hx lg,st' \"\$HOME/module-settings\"
        grep -Fx 'imported settings' \"\$HOME/module-imported\"
        test \"\$(cat \"\$HOME/module-conflict\")\" = chosen
        test \"\$(stat -c %a \"\$HOME/module-conflict\")\" = 600
        stat -c '%i %y' \"\$HOME/module-settings\""
done
step 0 repeat on_a 'dotm apply --host dotm-target --json'
step 0 repeat-file remote b 'stat -c "%i %y" "$HOME/module-settings"'
diff <(tail -n 1 "$out/verify-b.stdout") "$out/repeat-file.stdout"

step 0 rebuild on_a 'printf "new template\n" >> modules/shared/settings.erb; dotm build --json --host dotm-target'
before=$(python3 -c 'import json, sys; print(next(host["sha256"] for host in json.load(sys.stdin)["hosts"] if host["host"] == "dotm-target"))' < "$out/builds.stdout")
after=$(python3 -c 'import json, sys; print(json.load(sys.stdin)["hosts"][0]["sha256"])' < "$out/rebuild.stdout")
if [[ $before == "$after" ]]; then
    echo 'Module template change did not invalidate the build cache' >&2
    exit 1
fi
