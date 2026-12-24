#!/usr/bin/env bash
set -euo pipefail
source "$(dirname "$0")/original-fixture.sh"
umask 077

if [[ $# != 1 || ! -f $1/current/ssh_config ]]; then
    echo 'Usage: fish-module.sh /data/dotm/runs/<fresh-dual-run>' >&2
    exit 2
fi
config=$1/current/ssh_config
out=$(mktemp -d "$1/fish-module.XXXXXXXX")
printf 'Evidence directory %s\n' "$out"

remote() { timeout 180 ssh -T -o BatchMode=yes -o ConnectTimeout=5 -F "$config" "$@"; }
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

workspace=$(remote a 'mktemp -d /var/tmp/dotm-fish.XXXXXXXX')
on_a() { remote a "cd '$workspace' && $1"; }
dotm_target() {
    local role=$1 command=$2
    if [[ $role == a ]]; then
        on_a "dotm $command --json"
    else
        on_a "dotm $command --host lab --json"
    fi
}
target_only() {
    remote b "! command -v git && test ! -e '$workspace' && ! findmnt -rn -t 9p,virtiofs"
}
snapshot() {
    remote "$1" 'cd ~/.config/fish && find . -type f ! -name fish_variables -print0 |
        sort -z | xargs -0 -r stat -c "%a %U:%G %i %n" &&
        find . -type f ! -name fish_variables -print0 | sort -z | xargs -0 -r sha256sum'
}

record 0 b-target-before target_only
for role in a b; do
    record 0 "$role-version" remote "$role" 'sha256sum /usr/bin/dotm && pacman -Q dotm && uname -r'
    record 0 "$role-binding" remote "admin-$role" 'sudo -n dotm config set host lab'
    record 0 "$role-shell-before" remote "$role" 'getent passwd runner | cut -d: -f7'
    record 0 "$role-fixture" remote "$role" 'bash -s' <<'GUEST'
set -euo pipefail
dir=$HOME/.config/fish
if pacman -Q fish 2>/dev/null; then
    echo 'Fixture requires a fresh guest without Fish' >&2
    exit 1
fi
test ! -e "$dir"
mkdir -p "$dir/conf.d" "$HOME/path-one" "$HOME/path-two"
printf '%s\n' 'set -g DOTM_ORIGINAL yes' > "$dir/conf.d/50-dotm.fish"
chmod 0640 "$dir/conf.d/50-dotm.fish"
printf '%s\n' 'set -g DOTM_LOCAL yes' > "$dir/config.fish"
printf '%s\n' 'set -g DOTM_NEIGHBOR yes' > "$dir/conf.d/local.fish"
GUEST
done
diff <(head -n 1 "$out/a-version.stdout") <(head -n 1 "$out/b-version.stdout")
on_a 'mkdir -p hosts/lab/functions hosts/lab/completions features'
on_a 'cat > hosts/lab.rb' <<'RUBY'
default_user "runner"
use_module "shell/fish", shortcuts: false, extra_config: "if true"
RUBY
for role in a b; do
    record 0 "$role-old" snapshot "$role"
    record 1 "$role-invalid-first" dotm_target "$role" apply
    grep -iq 'validat' "$out/$role-invalid-first.stdout" "$out/$role-invalid-first.stderr"
    record 0 "$role-old-after-invalid" snapshot "$role"
    cmp "$out/$role-old.stdout" "$out/$role-old-after-invalid.stdout"
done

on_a 'cat > features/fish_defaults.rb' <<'RUBY'
use_module "shell/fish", env: { Gone: "retire me" }, functions: { fish_fixture_drop: "echo drop" },
  completions: { fish_fixture_drop: "complete -c fish_fixture_drop -f -a 'stay stop'" },
  plugins: { autopair: true, systemd: true }
RUBY
on_a 'cat > hosts/lab/functions/fish_fixture_tool.fish' <<'FISH'
function fish_fixture_tool
    printf '%s\n' '<% raise "not ERB" %>' $argv
end
FISH
on_a 'cat > hosts/lab/completions/fish_fixture_tool.fish' <<'FISH'
complete -c fish_fixture_tool -f -a 'start stop'
FISH
on_a 'cat > hosts/lab.rb' <<'RUBY'
default_user "runner"
use_feature "fish_defaults"
use_module "shell/fish",
  env: { Gone: nil, DOTM_LITERAL: %q($HOME 'c' \ test), DotmCase: "upper", dotmcase: "lower" },
  path_prepend: ["~/path-one", "~/path-two", "~/missing-directory"],
  aliases: { fish_fixture_alias: "echo alias" },
  abbreviations: { gst: "git status" },
  greeting: "Fish fixture welcome",
  functions: {
    fish_fixture_inline: 'printf "%s\n" $argv',
    fish_fixture_tool: { script: resource_text("functions/fish_fixture_tool.fish") }
  },
  completions: { fish_fixture_tool: resource_text("completions/fish_fixture_tool.fish") },
  extra_config: ["set -g DOTM_EXTRA ok"]
RUBY
record 0 valid-build on_a 'dotm build --json --host lab'
digest=$(jq -er '.hosts[0].sha256' "$out/valid-build.stdout")
for role in a b; do
    record 0 "$role-first" dotm_target "$role" apply
    role_home=$(remote "$role" 'printf "%s" "$HOME"')
    payload=$(fixture_original_payload "$out/$role-first.stdout" "$role_home/.config/fish/conf.d/50-dotm.fish")
    record 0 "$role-original" remote "admin-$role" "sudo -n cmp '$payload' -" < <(printf '%s\n' 'set -g DOTM_ORIGINAL yes')
    jq -e --arg digest "$digest" '.hosts[0].bundle_sha256 == $digest' "$out/$role-first.stdout" >/dev/null
    record 0 "$role-effective" remote "$role" 'bash -s' <<'GUEST'
set -euo pipefail
cd ~/.config/fish
pacman -Q fish
for dir in functions completions; do
    [[ $(stat -c '%a:%U' "$dir") == 755:runner && -w $dir ]]
done
for file in conf.d/50-dotm.fish functions/fish_fixture_{inline,tool,drop}.fish completions/fish_fixture_{tool,drop}.fish \
    functions/{take,systemctl}.fish functions/_autopair_{backspace,insert_left,insert_right,insert_same,tab}.fish; do
    [[ $(stat -c '%a:%U' "$file") == 600:runner ]]
    head -1 "$file" | grep -Fx '# Managed by dotm (builtin/shell/fish)'
done
export TERM=xterm PATH="/usr/bin:$HOME/path-two"
fish -c '
    test "$DotmCase" = upper; and test "$dotmcase" = lower; and not set -q Gone
    and test "$PATH[1]" = "$HOME/path-one"; and test "$PATH[2]" = "$HOME/path-two"
    and not contains -- "$HOME/missing-directory" $PATH
    and test (count (string match -- "$HOME/path-two" $PATH)) -eq 1
    and test "$DOTM_LOCAL:$DOTM_NEIGHBOR:$DOTM_EXTRA" = yes:yes:ok
    and not functions -q fish_fixture_alias; and not abbr --query gst
    and not abbr --query md; and not abbr --query scu; and not set -q autopair_pairs
    and test "$fish_greeting" != "Fish fixture welcome"
'
fish -c 'printenv DOTM_LITERAL' | cmp - <(printf "%s\n" "\$HOME 'c' \\ test")
fish -c 'fish_fixture_tool "two words" done' | cmp - <(printf '%s\n' '<% raise "not ERB" %>' 'two words' done)
fish -c 'fish_fixture_inline "first arg" end' | cmp - <(printf '%s\n' 'first arg' end)
fish -c 'fish_fixture_drop' | grep -Fx drop
fish --no-config -c 'not set -qU fish_user_paths'
fish -ic 'abbr --query gst; and test "$fish_greeting" = "Fish fixture welcome"; and fish_fixture_alias two' | grep -Fx 'alias two'
fish -ic 'complete -C "fish_fixture_tool st"' | cmp - <(printf '%s\n' start stop)
fish -ic 'complete -C "fish_fixture_drop st"' | cmp - <(printf '%s\n' stay stop)

probe_dir=$(mktemp -d)
trap 'rm -rf -- "$probe_dir"' EXIT
fish -c 'take "$argv[1]/two words"; and test "$PWD" = "$argv[1]/two words"' "$probe_dir"
fish -ic '
    for name in .. ... md se sc scu jr jru
        builtin abbr --query -- "$name"; or exit 1
    end
    functions --query _autopair_insert_left
    and bind --mode default "(" | string match -q -- "*_autopair_insert_left*"
'

mkdir "$probe_dir/bin"
cat > "$probe_dir/bin/systemctl" <<'MOCK'
#!/bin/sh
printf 'systemctl\n'
printf '<%s>\n' "$@"
MOCK
cat > "$probe_dir/bin/sudo" <<'MOCK'
#!/bin/sh
printf 'sudo\n'
printf '<%s>\n' "$@"
MOCK
chmod 700 "$probe_dir/bin/"{systemctl,sudo}
fish -ic '
    set -gx PATH "$argv[1]"
    functions --query systemctl
    and systemctl --user restart dotm-fixture.service
    and systemctl status dotm-fixture.service
    and systemctl restart dotm-fixture.service
' "$probe_dir/bin" | cmp - <(printf '%s\n' systemctl '<--user>' '<restart>' '<dotm-fixture.service>' \
    systemctl '<status>' '<dotm-fixture.service>' sudo '<systemctl>' '<restart>' '<dotm-fixture.service>')
GUEST
    record 0 "$role-files" snapshot "$role"
    record 0 "$role-repeat" dotm_target "$role" apply
    record 0 "$role-repeat-plan" dotm_target "$role" plan
    jq -e --arg digest "$digest" '.hosts[0] | .bundle_sha256 == $digest and
        ((.packages.official // []) | length == 0) and (.delete_candidates | length == 0) and
        (.changes | length > 0 and all(.change == "unchanged"))' "$out/$role-repeat-plan.stdout" >/dev/null
    record 0 "$role-files-repeat" snapshot "$role"
    cmp "$out/$role-files.stdout" "$out/$role-files-repeat.stdout"
done

on_a 'cp hosts/lab.rb hosts/lab.rb.valid && cat >> hosts/lab.rb' <<'RUBY'
use_module "shell/fish", aliases: { fish_fixture_broken: "if true" }
RUBY
record 1 b-invalid-alias dotm_target b apply
grep -iq 'validat' "$out/b-invalid-alias.stdout" "$out/b-invalid-alias.stderr"
record 0 b-after-invalid-alias snapshot b
cmp "$out/b-files.stdout" "$out/b-after-invalid-alias.stdout"
on_a 'mv hosts/lab.rb.valid hosts/lab.rb'

for kind in functions completions; do
    path="hosts/lab/$kind/fish_fixture_tool.fish"
    on_a "cp -- '$path' '$path.original' && echo 'if true' >> '$path'"
    record 1 "b-invalid-$kind" dotm_target b apply
    grep -iq 'validat' "$out/b-invalid-$kind.stdout" "$out/b-invalid-$kind.stderr"
    record 0 "b-after-invalid-$kind" snapshot b
    cmp "$out/b-files.stdout" "$out/b-after-invalid-$kind.stdout"
    on_a "mv -- '$path.original' '$path'"
done

# Noninteractive deletion approvals must match each guest's own current fingerprints.
withdraw() {
    local phase=$1 archive digest size role
    shift
    record 0 "$phase-build" on_a 'dotm build --json --host lab'
    archive=$(jq -er '.hosts[0].path' "$out/$phase-build.stdout")
    on_a "cat -- $(printf '%q' "$archive")" > "$out/$phase.bundle"
    digest=$(sha256sum < "$out/$phase.bundle" | cut -d' ' -f1)
    size=$(wc -c < "$out/$phase.bundle")
    [[ $digest == "$(jq -er '.hosts[0].sha256' "$out/$phase-build.stdout")" ]]
    for role in a b; do
        record 0 "$role-$phase-plan" dotm_target "$role" plan
        jq -ce --arg digest "$digest" --argjson size "$size" --args '
          .hosts[0] | select(.bundle_sha256 == $digest) | .delete_candidates
          | select((map(.path) | sort) == ($ARGS.positional | map("/home/runner/.config/fish/" + .) | sort))
          | {frame_version: 1, expect_sha256: $digest, bundle_size: $size,
             delete_decisions: map({path, fingerprint, action: "delete"})}
        ' "$@" < "$out/$role-$phase-plan.stdout" > "$out/$role-$phase.frame-header"
        cat "$out/$role-$phase.frame-header" "$out/$phase.bundle" |
            record 0 "$role-$phase-apply" remote "admin-$role" 'sudo -n dotm __target --mode apply --json'
    done
}
on_a 'cat >> hosts/lab.rb' <<'RUBY'
use_module "shell/fish", functions: { fish_fixture_drop: nil }, completions: { fish_fixture_drop: nil },
  plugins: { autopair: false, systemd: nil }
RUBY
withdraw partial functions/fish_fixture_drop.fish completions/fish_fixture_drop.fish functions/systemctl.fish \
    functions/_autopair_{backspace,insert_left,insert_right,insert_same,tab}.fish
for role in a b; do
    record 0 "$role-partial-effective" remote "$role" "fish -c 'not functions -q fish_fixture_drop
      and test ! -e ~/.config/fish/completions/fish_fixture_drop.fish
      and test (fish_fixture_inline retained) = retained
      and test (count (complete -C \"fish_fixture_tool st\")) -eq 2'"
    record 0 "$role-partial-interactive" remote "$role" "fish -ic 'builtin abbr --query md
      and not builtin abbr --query scu
      and not set -q autopair_pairs
      and not functions -q systemctl
      and not functions -q _autopair_insert_left
      and functions -q take'"
done
on_a 'echo "# Fish module withdrawn" > hosts/lab.rb'
withdraw entire conf.d/50-dotm.fish functions/fish_fixture_{inline,tool}.fish functions/take.fish completions/fish_fixture_tool.fish
for role in a b; do
    role_home=$(remote "$role" 'printf "%s" "$HOME"')
    payload=$(fixture_original_payload "$out/$role-first.stdout" "$role_home/.config/fish/conf.d/50-dotm.fish")
    record 0 "$role-restore-original" remote "admin-$role" "sudo -n bash -ec 'test ! -e \"$role_home/.config/fish/conf.d/50-dotm.fish\"; install -o runner -g runner -m 0600 \"$payload\" \"$role_home/.config/fish/conf.d/50-dotm.fish\"'"
    record 0 "$role-restore" remote "$role" 'bash -s'  <<'GUEST'
set -euo pipefail
cd ~/.config/fish
for file in completions/fish_fixture_tool.fish functions/fish_fixture_{inline,tool}.fish functions/take.fish; do
    test ! -e "$file"
done
fish -c 'not functions -q fish_fixture_tool; and not set -q DOTM_EXTRA; and test "$DOTM_ORIGINAL:$DOTM_LOCAL:$DOTM_NEIGHBOR" = yes:yes:yes'
pacman -Q fish
GUEST
    record 0 "$role-shell-after" remote "$role" 'getent passwd runner | cut -d: -f7'
    cmp "$out/$role-shell-before.stdout" "$out/$role-shell-after.stdout"
done
record 0 b-target-after target_only
printf 'Fish module acceptance passed on both Arch guests.\n'
