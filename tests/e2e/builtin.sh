#!/usr/bin/env bash
set -euo pipefail
umask 077

if [[ $# != 1 || ! -f $1/current/ssh_config ]]; then
    echo 'Usage: builtin.sh /data/dotm/runs/<dual-run>' >&2
    exit 2
fi

run=$1
out=$(mktemp -d "$run/builtin.XXXXXXXX")
echo "Evidence directory $out"
config=$run/current/ssh_config
fixtures=$(dirname -- "$0")/builtin
resources=/usr/share/dotm
unused_module=builtin/modules/fixtures/unused/module.rb
used_asset=builtin/modules/fixtures/leaf/leaf.txt
evaluator=src/build/prelude.rb
disk_runtime=src/disk_cli/runtime.sh
install_preflight=src/install_cli/preflight.sh
changed_resources=("$unused_module" "$used_asset" "$evaluator" "$disk_runtime" "$install_preflight")
remote() { ssh -T -F "$config" "$@"; }
workspace=$(remote a 'mktemp -d /var/tmp/dotm-builtin.XXXXXXXX')
on_a() { remote a "cd '$workspace' && $*"; }
root_a() { remote admin-a "cd / && sudo -n sh -c 'cd \"$workspace\" && $*'"; }
a_backup=
b_backup=
restore_a() {
    local path
    for path in "${changed_resources[@]}"; do
        remote admin-a "sudo -n cp -a -- '$a_backup/$path' '$resources/$path'" || return
    done
    remote admin-a "sudo -n rm -rf -- '$a_backup'" || return
    a_backup=
}
restore_b() {
    remote admin-b "sudo -n mv -T -- '$b_backup/dotm' '$resources' && sudo -n rmdir -- '$b_backup'" || return
    b_backup=
}
cleanup() {
    local status=$?
    if [[ -n $a_backup ]]; then restore_a || status=1; fi
    if [[ -n $b_backup ]]; then restore_b || status=1; fi
    exit "$status"
}
trap cleanup EXIT
step() {
    local expected=$1 label=$2 code=0
    shift 2
    printf '%s\t' "$label" >> "$out/commands"
    printf '%q ' "$@" >> "$out/commands"
    printf '\n' >> "$out/commands"
    "$@" > "$out/$label.stdout" 2> "$out/$label.stderr" || code=$?
    printf '%s\t%s\n' "$label" "$code" | tee -a "$out/status"
    if [[ $expected == reject && $code != 0 || $code == "$expected" ]]; then
        return 0
    else
        cat "$out/$label.stdout" "$out/$label.stderr" >&2
        return 1
    fi
}

digest() { jq -er '.hosts[0].sha256' "$out/$1.stdout"; }
bundle_path() { jq -er '.hosts[0].path' "$out/$1.stdout"; }
plan_digest() { jq -er '.hosts[0].bundle_sha256' "$out/$1.stdout"; }
stamp() { on_a "stat -c '%i:%y' '$1'"; }
build() { on_a "XDG_CACHE_HOME=\$PWD/cache ${1:-dotm} build --json --host ${2:-lab}"; }
target_only() {
    remote b "! command -v git && test ! -e '$workspace' && ! findmnt -rn -t 9p,virtiofs"
}

step 0 version-a remote a 'set -e; pacman -Q dotm; sha256sum /usr/bin/dotm; ruby --disable-gems -rerb -e "abort unless RUBY_VERSION.start_with?(%q[3.4.]); puts RUBY_VERSION"; uname -r'
step 0 version-b remote b 'pacman -Q dotm; sha256sum /usr/bin/dotm; uname -r'
diff <(head -n 2 "$out/version-a.stdout") <(head -n 2 "$out/version-b.stdout")
for role in a b; do
    step 0 "package-$role" remote "admin-$role" 'set -e; systemd-detect-virt --vm --quiet
        sudo -n pacman -Qkk dotm
        pacman -Qo /usr/share/dotm/{builtin/features/group/feature.rb,builtin/modules/fixtures/sample/values.erb,src/build/evaluate.rb,src/disk_cli/runtime.sh,src/install_cli/installer.py}'
done
step 0 target-before target_only
step 0 preset-a remote admin-a 'sudo -n dotm config set host lab'
step 0 preset-b remote admin-b 'sudo -n dotm config set host lab'
step 0 host on_a 'mkdir hosts && cat > hosts/lab.rb' < "$fixtures/host.rb"
step 0 initial build
initial=$(digest initial)
bundle=$(bundle_path initial)
original_stamp=$(stamp "$bundle")
step 0 symlink-temp on_a 'mkdir private-tmp && ln -s private-tmp symlink-tmp'
step 0 symlink-temp-build on_a 'TMPDIR=$PWD/symlink-tmp XDG_CACHE_HOME=$PWD/another-cache dotm build --json --host lab'
[[ $(digest symlink-temp-build) == "$initial" ]]
step 0 repeated build
[[ $(digest repeated) == "$initial" && $(stamp "$bundle") == "$original_stamp" ]]
step 0 bundle on_a "cat '$bundle'"
[[ $(sha256sum "$out/bundle.stdout" | cut -d' ' -f1) == "$initial" ]]
tar --zstd -xOf "$out/bundle.stdout" manifest.json > "$out/manifest.json"
jq -e '
    [.declarations[] | select(.arguments[0] == "~/dotm-builtin/rendered")] |
    length == 2 and any(.[]; .target_user == "runner"
      and .source.path == "builtin/modules/fixtures/sample/module.rb"
      and .content.origin.path == "builtin/modules/fixtures/sample/values.erb"
      and (.module_origin.calls | length == 3))
' "$out/manifest.json" >/dev/null
jq -e '[.declarations[] | select(.arguments[0] == "~/dotm-builtin/one" or
    .arguments[0] == "~/dotm-builtin/two") | .feature_calls[-1]] |
    length == 2 and .[0].name == .[1].name and .[0].order != .[1].order' "$out/manifest.json" >/dev/null
step 0 index on_a 'cat cache/dotm/bundles/index.json'
jq -e '.entries[0].inputs as $inputs |
    ($inputs.read_files | keys) == ["hosts/lab.rb"] and
    ($inputs.builtin_definitions | keys) == [
      "builtin/features/group/feature.rb", "builtin/features/piece/feature.rb",
      "builtin/modules/fixtures/leaf/module.rb", "builtin/modules/fixtures/sample/module.rb",
      "builtin/modules/system/base/module.rb", "builtin/modules/system/sudo/module.rb"] and
    (["features/group.rb", "features/group/feature.rb"] - $inputs.missing_paths) == [] and
    all($inputs.missing_paths[]; startswith("modules/") | not)' "$out/index.stdout" >/dev/null

python3 - "$out/bundle.stdout" "$initial" > "$out/bundle.frame" <<'PY'
import json
import pathlib
import sys

data = pathlib.Path(sys.argv[1]).read_bytes()
header = {"frame_version": 1, "bundle_size": len(data), "expect_sha256": sys.argv[2], "delete_decisions": []}
sys.stdout.buffer.write(json.dumps(header).encode() + b"\n" + data)
PY

# Check syntax and run the generated artifacts below on B with the package resources hidden.
b_backup=$(remote admin-b "sudo -n mktemp -d /usr/share/.dotm-builtin.XXXXXXXX")
step 0 hide-target-resources remote admin-b "sudo -n mv -T -- '$resources' '$b_backup/dotm'"
for role in a b; do
    step 0 "plan-text-$role" remote "admin-$role" 'cd / && sudo -n dotm __target --mode plan --verbose' < "$out/bundle.frame"
    grep -Fq 'builtin/modules/fixtures/sample/module.rb:3' "$out/plan-text-$role.stdout"
    grep -Fq '调用自 hosts/lab.rb:3' "$out/plan-text-$role.stdout"
    grep -Fq 'builtin/modules/system/base/module.rb:' "$out/plan-text-$role.stdout"
    grep -Fq 'builtin/modules/system/sudo/module.rb:' "$out/plan-text-$role.stdout"
    grep -F 'builtin/modules/fixtures/leaf/module.rb:1' "$out/plan-text-$role.stdout" |
        grep -F '调用自 hosts/lab.rb:3' >/dev/null
    step 0 "plan-$role" remote "admin-$role" 'cd / && sudo -n dotm __target --mode plan --json' < "$out/bundle.frame"
    [[ $(plan_digest "plan-$role") == "$initial" ]]
    jq -e '.hosts[0].changes | any(.[]; .change == "add")' "$out/plan-$role.stdout" >/dev/null
    step 0 "apply-$role" remote "admin-$role" 'cd / && sudo -n dotm __target --mode apply --json' < "$out/bundle.frame"
    [[ $(plan_digest "apply-$role") == "$initial" ]]
    step 0 "replan-$role" remote "admin-$role" 'cd / && sudo -n dotm __target --mode plan --json' < "$out/bundle.frame"
    [[ $(plan_digest "replan-$role") == "$initial" ]]
    jq -e '.hosts[0].changes | length > 0 and all(.[]; .change == "unchanged")' "$out/replan-$role.stdout" >/dev/null
    step 0 "files-$role" remote "admin-$role" 'sudo -n bash -s' <<'GUEST'
set -euo pipefail
cd /home/runner/dotm-builtin
grep -Fx 'lab runner explicit=yes group=yes short=yes' rendered
grep -Fx 'lab other explicit=other' /home/other/dotm-builtin/rendered
grep -Fx 'static asset' static
grep -Fx 'leaf asset' leaf
test "$(cat one)" = one && test "$(cat two)" = two
test -d tree/empty && test ! -e tree/empty/.keep && test ! -e tree/excluded
test "$(readlink tree/dangling)" = ./missing
test "$(stat -c '%a' tree)" = 750
test "$(stat -c '%a %U' tree/nested/run)" = '755 runner'
grep -Fx 'LANG=C.UTF-8' /etc/locale.conf
visudo -cf /etc/sudoers.d/50-fixture
grep -F '/usr/bin/true' /etc/sudoers.d/50-fixture
GUEST
done
step 0 target-after target_only

step 0 explicit-host on_a 'cat > hosts/explicit.rb' <<'RUBY'
default_user "runner"
use_module "fixtures/sample", values: {explicit: "yes"}
RUBY
step 0 explicit-before build dotm explicit
explicit=$(digest explicit-before)
explicit_bundle=$(bundle_path explicit-before)
explicit_stamp=$(stamp "$explicit_bundle")
step 0 local-module on_a 'mkdir -p modules/fixtures && cat > modules/fixtures/sample.rb' <<'RUBY'
param :values, merge: :by_key
use_module "fixtures/sample", values: params[:values]
file "~/dotm-builtin/wrapper", content: "wrapped by the workspace"
RUBY
step 0 local-feature on_a 'mkdir features && cat > features/group.rb' <<'RUBY'
use_feature "builtin/group"
file "~/dotm-builtin/wrapped-feature", content: "wrapped by the workspace"
RUBY
step 0 wrapped-host on_a 'cp hosts/lab.rb hosts/wrapped.rb && cat >> hosts/wrapped.rb' <<'RUBY'
use_module "@/fixtures/sample", values: {wrapper: "yes"}
RUBY
step 0 wrapped build dotm wrapped
step 0 explicit-after build dotm explicit
[[ $(digest explicit-after) == "$explicit" && $(stamp "$explicit_bundle") == "$explicit_stamp" ]]
step 0 wrapped-bytes on_a "cat '$(bundle_path wrapped)'"
tar --zstd -xOf "$out/wrapped-bytes.stdout" manifest.json | jq -e '
    any(.declarations[]; .module_origin.name == "fixtures/sample" and .source.path == "modules/fixtures/sample.rb") and
    any(.declarations[]; .module_origin.name == "builtin/fixtures/sample" and
      any(.module_origin.calls[]; .parent == "fixtures/sample" and .site.path == "modules/fixtures/sample.rb")) and
    any(.declarations[]; .source.path == "features/group.rb")' >/dev/null

step 0 duplicate-module on_a 'mkdir modules/fixtures/sample && touch modules/fixtures/sample/module.rb'
step 2 reject-duplicate-module build dotm wrapped
grep -Fq 'modules/fixtures/sample.rb and modules/fixtures/sample/module.rb' "$out/reject-duplicate-module.stderr"
step 0 remove-duplicate-module on_a 'rm -r modules/fixtures/sample && mv modules/fixtures/sample.rb sample-wrapper'
step 0 unreadable-module on_a 'ln -s absent modules/fixtures/sample.rb'
step 2 reject-unreadable-module build dotm wrapped
grep -Fq 'cannot read modules/fixtures/sample.rb' "$out/reject-unreadable-module.stderr"
step 0 restore-local-entry on_a 'rm modules/fixtures/sample.rb && mv sample-wrapper modules/fixtures/sample.rb'
step 0 duplicate-feature on_a 'mkdir features/group && touch features/group/feature.rb'
step 2 reject-duplicate-feature build
grep -Fq 'features/group.rb and features/group/feature.rb' "$out/reject-duplicate-feature.stderr"
step 0 bad-local-feature on_a "rm -r features/group && printf 'raise \"local evaluation failed\"\n' > features/group.rb"
step 2 reject-local-feature-error build
grep -Fq 'features/group.rb:1' "$out/reject-local-feature-error.stderr"
grep -Fq 'hosts/lab.rb:2' "$out/reject-local-feature-error.stderr"
step 0 remove-overrides on_a 'rm modules/fixtures/sample.rb features/group.rb'
step 0 fallback build
[[ $(digest fallback) == "$initial" ]]
for spec in 'unknown|use_module "fixtures/missing"|builtin/modules/fixtures/missing/module.rb' \
    'legacy|use_module "builtin/sample"|invalid module name' \
    'local-missing|use_module "@/fixtures/sample"|modules/fixtures/sample.rb' \
    'invalid|use_feature "builtin/x/y"|invalid feature name' \
    'module|use_module "fixtures/loop"|module cycle' 'feature|use_feature "loop"|feature cycle'; do
    IFS='|' read -r label call diagnostic <<< "$spec"
    step 0 "bad-$label" on_a 'cat > hosts/error.rb' <<< "$call"
    step 2 "reject-$label" build dotm error
    grep -Fq "$diagnostic" "$out/reject-$label.stderr"
    grep -Fq 'hosts/error.rb:1' "$out/reject-$label.stderr"
    if [[ $diagnostic == *cycle ]]; then
        collection=modules/fixtures
        kind=module
        if [[ $diagnostic == 'feature cycle' ]]; then collection=features; kind=feature; fi
        grep -Fq "builtin/$collection/loop/$kind.rb:1" "$out/reject-$kind.stderr"
    fi
done

step 4 import-conflict on_a 'dotm import "$HOME/dotm-builtin/static" hosts/lab.rb'
grep -Fq 'builtin/modules/fixtures/sample/module.rb:4' "$out/import-conflict.stderr"
step 4 secret-conflict on_a 'dotm import "$HOME/dotm-builtin/static" hosts/lab.rb --secret secrets/builtin-fixture.age'
grep -Fq 'builtin/modules/fixtures/sample/module.rb:4' "$out/secret-conflict.stderr"
step 0 no-secret-files on_a 'test ! -e secrets'
step 4 tree-conflict on_a 'dotm import "$HOME/dotm-builtin/tree/nested/run" hosts/lab.rb'
grep -Fq 'builtin/modules/fixtures/sample/module.rb:5' "$out/tree-conflict.stderr"
step 0 import-same-name on_a 'mkdir -p modules/fixtures && printf "workspace import\n" > "$HOME/dotm-imported" &&
    dotm import "$HOME/dotm-imported" modules/fixtures/sample.rb &&
    grep -F "source:" modules/fixtures/sample.rb && cmp "$HOME/dotm-imported" modules/fixtures/sample/dotm-imported &&
    test ! -e builtin && rm -r modules/fixtures/sample modules/fixtures/sample.rb'
step 0 no-host-edits on_a 'cat hosts/lab.rb'
cmp "$fixtures/host.rb" "$out/no-host-edits.stdout"

# Keep one executable, workspace and cache while changing package-owned inputs.
a_backup=$(remote admin-a "cd '$resources' && sudo -n bash -ec '
    backup=\$(mktemp -d /var/tmp/dotm-packaged.XXXXXXXX)
    cp -a --parents -- $unused_module $used_asset $evaluator $disk_runtime $install_preflight \"\$backup\"
    printf \"%s\\n\" \"\$backup\"
'")
admin_cache=$a_backup/admin-cache
step 0 admin-base root_a "XDG_CACHE_HOME=\"$admin_cache\" dotm build --json --host lab"
admin_initial=$(digest admin-base)
admin_path=$(bundle_path admin-base)
[[ $admin_initial == "$initial" ]]
[[ $admin_path == "$admin_cache/dotm/bundles/$admin_initial.tar.zst" ]]
step 0 patch-unused remote admin-a "sudo -n tee -a '$resources/$unused_module'" <<< '# unused definition change'
step 0 unused-change build
[[ $(digest unused-change) == "$initial" && $(stamp "$bundle") == "$original_stamp" ]]
step 0 patch-used remote admin-a "sudo -n tee '$resources/$used_asset'" <<< 'changed leaf asset'
step 0 used-change build
updated=$(digest used-change)
[[ $updated != "$initial" ]]
step 0 used-bytes on_a "cat '$(bundle_path used-change)'"
tar --zstd -xOf "$out/used-bytes.stdout" manifest.json | jq -e '
    any(.declarations[]; .source.path == "builtin/modules/fixtures/leaf/module.rb" and
      .content.origin.path == "builtin/modules/fixtures/leaf/leaf.txt")' >/dev/null

# Use an independent cache owned by the administrative caller. Test unselected
# plan, explicit stale path and digest, and apply against the current library.
step 0 refresh-plan root_a "XDG_CACHE_HOME=\"$admin_cache\" dotm plan --json"
[[ $(plan_digest refresh-plan) == "$updated" ]]
step 0 refresh-preview root_a "XDG_CACHE_HOME=\"$admin_cache\" dotm plan --bundle \"$admin_path\" --json"
[[ $(plan_digest refresh-preview) == "$updated" ]]
step 0 refresh-apply root_a "XDG_CACHE_HOME=\"$admin_cache\" dotm apply --bundle \"$admin_initial\" --json"
[[ $(plan_digest refresh-apply) == "$updated" ]]
step 0 refreshed-file remote a 'grep -Fx "changed leaf asset" "$HOME/dotm-builtin/leaf"'
step 0 patch-evaluator remote admin-a "sudo -n tee -a '$resources/$evaluator'" <<< '# same DSL behavior, new evaluator bytes'
step 0 evaluator-change build
changed_evaluator=$(digest evaluator-change)
[[ $changed_evaluator != "$updated" ]]
step 0 restore-evaluator remote admin-a "sudo -n cp -a -- '$a_backup/$evaluator' '$resources/$evaluator'"
step 0 evaluator-restored build
[[ $(digest evaluator-restored) == "$updated" ]]

step 0 generator-host on_a 'cat > hosts/generator.rb' <<'RUBY'
boot bootloader: :systemd_boot
disks do
  disk :system, device: :runtime, preset: :gpt_btrfs
end
RUBY
step 0 disk-script on_a 'dotm disk script --host generator --output disk.sh'
step 0 install-script on_a 'dotm installer script --host generator --no-identities --output install.sh'
b_scripts=$(remote b 'mktemp -d /var/tmp/dotm-generator.XXXXXXXX')
for command in disk install; do
    step 0 "copy-$command-script" on_a "cat $command.sh"
    step 0 "send-$command-script" remote b "cat > '$b_scripts/$command.sh'" < "$out/copy-$command-script.stdout"
    step 0 "syntax-$command-script" remote b "cd '$b_scripts' && bash -n -- $command.sh"
done
step 0 disk-requirements remote b "cd '$b_scripts' && bash disk.sh requirements"
step 0 install-help remote b "cd '$b_scripts' && bash install.sh --help"
grep -Fxq '用法:' "$out/install-help.stdout"
grep -Fq 'bash SCRIPT' "$out/install-help.stdout"

for case in "disk:$disk_runtime" "installer:$install_preflight"; do
    command=${case%%:*}
    asset=${case#*:}
    step 0 "hide-$command-source" remote admin-a "sudo -n rm -- '$resources/$asset'"
    step reject "missing-$command-source" on_a "dotm $command script --host generator --output missing-$command.sh"
    grep -Fq "$resources/$asset" "$out/missing-$command-source.stderr"
    step 0 "no-$command-output" on_a "test ! -e missing-$command.sh && test ! -e missing-$command.tar.zst"
    step 0 "restore-$command-source" remote admin-a "sudo -n cp -a -- '$a_backup/$asset' '$resources/$asset'"
done
step 0 restore-initiator-resources restore_a
step 0 restore-target-resources restore_b
step 0 check-initiator-resources remote admin-a 'sudo -n pacman -Qkk dotm'
step 0 check-target-resources remote admin-b 'sudo -n pacman -Qkk dotm'
step 0 elf-after remote a 'sha256sum /usr/bin/dotm'
diff <(sed -n 2p "$out/version-a.stdout") "$out/elf-after.stdout"
printf 'initial_bundle=%s\nupdated_bundle=%s\nchanged_evaluator_bundle=%s\n' "$initial" "$updated" "$changed_evaluator" | tee "$out/digests"
