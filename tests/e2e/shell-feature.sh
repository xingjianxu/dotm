#!/usr/bin/env bash
set -euo pipefail
umask 077

if [[ $# != 1 || ! -f $1/current/ssh_config ]]; then
    echo 'Usage: shell-feature.sh /data/dotm/runs/<fresh-dual-run>' >&2
    exit 2
fi
config=$1/current/ssh_config
out=$(mktemp -d "$1/shell-feature.XXXXXXXX")
printf 'Evidence directory %s\n' "$out"

remote() { timeout 180 ssh -T -o BatchMode=yes -o ConnectTimeout=5 -F "$config" "$@"; }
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

workspace=$(remote a 'mktemp -d /var/tmp/dotm-shell-feature.XXXXXXXX')
on_a() { remote a "cd '$workspace' && $1"; }
manifest() { on_a 'mkdir -p hosts && cat > hosts/lab.rb'; }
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
account_shell() {
    local role=$1 name=$2 path=$3 entry
    entry=$(remote "$role" "getent passwd '$name'") || return
    printf '%s\n' "$entry"
    [[ ${entry##*:} == "$path" ]]
}
snapshot() {
    remote "admin-$1" 'bash -s' <<'GUEST'
set -euo pipefail
sudo -n bash -c '
  cd /home/dotm_shell_default/.config/fish
  find . -type f ! -name fish_variables -print0 | sort -z |
    xargs -0 -r stat -c "%a %U:%G %i %n"
  find . -type f ! -name fish_variables -print0 | sort -z | xargs -0 -r sha256sum
'
GUEST
}

record 0 b-target-before target_only
for role in a b; do
    record 0 "$role-version" remote "$role" 'sha256sum /usr/bin/dotm && pacman -Q dotm && uname -r'
    record 0 "$role-binding" remote "admin-$role" 'sudo -n dotm config set host lab'
    record 0 "$role-runner-before" remote "$role" 'getent passwd runner'
    record 0 "$role-fixture" remote "admin-$role" 'bash -s' <<'GUEST'
set -euo pipefail
for user in dotm_shell_default dotm_shell_other; do
    ! getent passwd "$user" || exit 1
    sudo -n useradd --create-home --home-dir "/home/$user" --shell /usr/bin/bash "$user"
done
for package in fish ripgrep fd fzf bat eza zoxide bind btop inetutils iperf3 nmap usbutils wget; do
    ! pacman -Q "$package" 2>/dev/null || exit 1
done
sudo -n runuser -u dotm_shell_default -- bash -s <<'USER'
set -euo pipefail
dir=/home/dotm_shell_default/.config/fish
mkdir -p "$dir/conf.d"
printf 'set -gx DOTM_ORIGINAL retained\n' > "$dir/conf.d/50-dotm.fish"
chmod 0640 "$dir/conf.d/50-dotm.fish"
printf 'set -gx DOTM_LOCAL retained\n' > "$dir/conf.d/local.fish"
printf 'set -gx DOTM_USER retained\n' > "$dir/config.fish"
USER
sudo -n runuser -u dotm_shell_other -- bash -s <<'USER'
set -euo pipefail
dir=/home/dotm_shell_other/.config/fish/conf.d
mkdir -p "$dir"
cat > "$dir/00-user-bindings.fish" <<'FISH'
if status is-interactive
    function zi
        echo user-owned-zi
    end
    function dotm-shell-user-history
        echo user-owned-history
    end
    bind \cr dotm-shell-user-history
end
FISH
USER
GUEST
done
diff <(head -n 1 "$out/a-version.stdout") <(head -n 1 "$out/b-version.stdout")

manifest <<'RUBY'
default_user "dotm_shell_other"
use_feature "builtin/shell", login_shell: nil, package: ["ripgrep"],
  fish: { package: nil, path_prepend: nil, shortcuts: false }
RUBY
for role in a b; do
    record 0 "$role-selected-plan" dotm_target "$role" plan
    jq -e '.hosts[0].packages.official == ["ripgrep"]' "$out/$role-selected-plan.stdout" >/dev/null
    record 0 "$role-selected" dotm_target "$role" apply
    record 0 "$role-selected-effective" remote "admin-$role" 'bash -s' <<'GUEST'
set -euo pipefail
pacman -Q ripgrep
for package in fish fd fzf bat eza zoxide bind btop inetutils iperf3 nmap usbutils wget; do
    ! pacman -Q "$package" 2>/dev/null || exit 1
done
sudo -n test ! -e /home/dotm_shell_other/.config/fish/conf.d/50-dotm.fish
GUEST
    record 0 "$role-selected-shell" account_shell "$role" dotm_shell_other /usr/bin/bash
done

manifest <<'RUBY'
default_user "dotm_shell_default", nopasswd: false
use_feature "builtin/shell", fish: { shortcuts: false, extra_config: "if true" }
RUBY
for role in a b; do
    record 0 "$role-original" snapshot "$role"
    record 0 "$role-invalid-plan" dotm_target "$role" plan
    jq -e '
        .hosts[0] |
        ((.packages.official | sort) == ["bat", "bind", "btop", "eza", "fd", "fish", "fzf", "inetutils", "iperf3", "nmap", "usbutils", "wget", "zoxide"]) and
        any(.login_shells[]; .name == "dotm_shell_default" and .operation == "set" and
            .before == "/usr/bin/bash" and .after == "/usr/bin/fish")
    ' "$out/$role-invalid-plan.stdout" >/dev/null
    record 1 "$role-invalid" dotm_target "$role" apply
    grep -iq 'validat' "$out/$role-invalid.stdout" "$out/$role-invalid.stderr"
    record 0 "$role-invalid-shell" account_shell "$role" dotm_shell_default /usr/bin/bash
    record 0 "$role-after-invalid" snapshot "$role"
    cmp "$out/$role-original.stdout" "$out/$role-after-invalid.stdout"
    record 0 "$role-legacy-abbr" remote "admin-$role" \
        "sudo -n runuser -u dotm_shell_other -- /usr/bin/fish -c 'set --universal _fish_abbr_z \"echo dotm-legacy-z\"'"
done

manifest <<'RUBY'
default_user "dotm_shell_default", nopasswd: false
use_feature "builtin/shell",
  fish: { greeting: "", env: { DOTM_SHELL_CONFIG: "active" }, extra_config: "set -g DOTM_SHELL_EXTRA active" }
for_user "dotm_shell_other" do
  use_feature "builtin/shell", fish: { path_prepend: nil, integrations: { fzf: false } }
  use_module "shell/fish", as_login_shell: false
end
RUBY
record 0 valid-build on_a 'dotm build --json --host lab'
digest=$(jq -er '.hosts[0].sha256' "$out/valid-build.stdout")
for role in a b; do
    record 0 "$role-first" dotm_target "$role" apply
    jq -e --arg digest "$digest" '.hosts[0].bundle_sha256 == $digest' "$out/$role-first.stdout" >/dev/null
    record 0 "$role-first-fish" account_shell "$role" dotm_shell_default /usr/bin/fish
    record 0 "$role-first-module-override" account_shell "$role" dotm_shell_other /usr/bin/bash
    record 0 "$role-tools" remote "admin-$role" 'bash -s' <<'GUEST'
set -euo pipefail
pacman -Q fish ripgrep fd fzf bat eza zoxide bind btop inetutils iperf3 nmap usbutils wget
fixture=$(mktemp -d)
printf 'dotm feature search fixture\n' > "$fixture/probe.txt"
rg --no-filename -F 'feature search' "$fixture" | grep -Fx 'dotm feature search fixture'
fd -t f '^probe\.txt$' "$fixture" -x basename | grep -Fx probe.txt
bat --paging=never --color=never --style=plain "$fixture/probe.txt" | cmp - "$fixture/probe.txt"
eza -1 "$fixture" | grep -Fx probe.txt
printf '%s\n' probe enabled | fzf --filter=probe | grep -Fx probe
GUEST
    record 0 "$role-fish-resources" remote "admin-$role" 'bash -s' <<'GUEST'
set -euo pipefail
dir=/home/dotm_shell_default/.config/fish
sudo -n bash -c '
    set -euo pipefail
    dir=$1
    [[ $(stat -c "%a:%U" "$dir/conf.d/50-dotm.fish") == 600:dotm_shell_default ]]
    head -1 "$dir/conf.d/50-dotm.fish" | grep -Fx "# Managed by dotm (builtin/shell/fish)"
    [[ $(stat -c "%a:%U" "$dir/conf.d/50-dotm.fish.bak") == 600:dotm_shell_default ]]
    grep -Fx "set -gx DOTM_ORIGINAL retained" "$dir/conf.d/50-dotm.fish.bak"
    grep -Fx "set -gx DOTM_LOCAL retained" "$dir/conf.d/local.fish"
    grep -Fx "set -gx DOTM_USER retained" "$dir/config.fish"
' bash "$dir"
GUEST
    record 0 "$role-path" remote "admin-$role" 'bash -s' <<'GUEST'
set -euo pipefail
sudo -n runuser -u dotm_shell_default -- env PATH=/usr/bin fish -c '
    not test -e "$HOME/.local/bin"
    and not contains -- "$HOME/.local/bin" $PATH
    and mkdir -p "$HOME/.local/bin"
'
sudo -n runuser -u dotm_shell_default -- env PATH=/usr/bin fish -c 'fish -c "$argv[1]"' '
    test "$PATH[1]" = "$HOME/.local/bin"
    and test (count (string match -- "$HOME/.local/bin" $PATH)) -eq 1
'
sudo -n runuser -u dotm_shell_other -- mkdir -p /home/dotm_shell_other/.local/bin
sudo -n runuser -u dotm_shell_other -- env PATH=/usr/bin fish -c '
    test -d "$HOME/.local/bin"
    and not contains -- "$HOME/.local/bin" $PATH
'
GUEST
    record 0 "$role-noninteractive" remote "admin-$role" 'bash -s' <<'GUEST'
set -euo pipefail
sudo -n runuser -l dotm_shell_default -c '
    status is-login
    and not status is-interactive
    and test "$PATH[1]" = "$HOME/.local/bin"
    and test "$DOTM_SHELL_CONFIG:$DOTM_SHELL_EXTRA:$DOTM_LOCAL:$DOTM_USER" = active:active:retained:retained
    and not functions --query z
    and not functions --query fzf-history-widget
    and echo login-ok
'
GUEST
    grep -Fxq login-ok "$out/$role-noninteractive.stdout"
    [[ ! -s "$out/$role-noninteractive.stderr" ]]
    record 0 "$role-interactive" remote "admin-$role" 'bash -s' <<'GUEST'
set -euo pipefail
sudo -n runuser -u dotm_shell_default -- env TERM=xterm /usr/bin/fish -ic '
    status is-interactive
    and test "$PATH[1]" = "$HOME/.local/bin"
    and test -z "$fish_greeting"
    and builtin abbr --query md
    and functions --query take
    and functions --query fzf-history-widget
    and bind \cr | string match --quiet "*fzf-history-widget*"
    and functions --query z zi
    and cd -- "$HOME"
    and set -l target "$HOME/dotm-shell-fixture/dotm-zoxide-ranked"
    and mkdir -p -- "$target"
    and command zoxide add -- "$target"
    and z dotm-zoxide-ranked
    and test "$PWD" = "$target"
'
sudo -n runuser -u dotm_shell_other -- env TERM=xterm /usr/bin/fish -ic '
    functions --query __zoxide_z __zoxide_zi
    and set --query --universal _fish_abbr_z
    and abbr --query z
    and abbr --show | string match --quiet "*dotm-legacy-z*"
    and functions zi | string match --quiet "*echo user-owned-zi*"
    and test (zi) = user-owned-zi
    and not functions --query fzf-history-widget
    and bind \cr | string match --quiet "*dotm-shell-user-history*"
'
GUEST
    record 0 "$role-files" snapshot "$role"
    record 0 "$role-repeat" dotm_target "$role" apply
    record 0 "$role-repeat-plan" dotm_target "$role" plan
    jq -e --arg digest "$digest" '
        .hosts[0] | .bundle_sha256 == $digest and
        ((.packages.official // []) | length == 0) and (.delete_candidates | length == 0) and
        (.changes | length == 4 and all(.change == "unchanged")) and
        any(.login_shells[]; .name == "dotm_shell_default" and .operation == "unchanged")
    ' "$out/$role-repeat-plan.stdout" >/dev/null
    record 0 "$role-files-repeat" snapshot "$role"
    cmp "$out/$role-files.stdout" "$out/$role-files-repeat.stdout"
done

manifest <<'RUBY'
default_user "dotm_shell_default", nopasswd: false
use_feature "builtin/shell",
  fish: { greeting: "", env: { DOTM_SHELL_CONFIG: "active" }, extra_config: "set -g DOTM_SHELL_EXTRA active" }
use_module "shell/fish", as_login_shell: false
for_user "dotm_shell_other" do
  use_feature "builtin/shell", login_shell: nil, fish: { path_prepend: nil, integrations: { fzf: false } }
  use_module "shell/fish", as_login_shell: true
end
RUBY
for role in a b; do
    record 0 "$role-release-plan" dotm_target "$role" plan
    jq -e '
        .hosts[0].login_shells |
        any(.name == "dotm_shell_default" and .operation == "release" and
            .before == "/usr/bin/fish" and .after == "/usr/bin/fish") and
        any(.name == "dotm_shell_other" and .operation == "set" and
            .before == "/usr/bin/bash" and .after == "/usr/bin/fish")
    ' "$out/$role-release-plan.stdout" >/dev/null
    record 0 "$role-release" dotm_target "$role" apply
    record 0 "$role-module-false-kept" account_shell "$role" dotm_shell_default /usr/bin/fish
    record 0 "$role-other-tracked" account_shell "$role" dotm_shell_other /usr/bin/fish
done

manifest <<'RUBY'
# Withdraw the feature from both accounts.
RUBY
record 0 withdraw-build on_a 'dotm build --json --host lab'
archive=$(jq -er '.hosts[0].path' "$out/withdraw-build.stdout")
on_a "cat -- $(printf '%q' "$archive")" > "$out/withdraw.bundle"
digest=$(sha256sum < "$out/withdraw.bundle" | cut -d' ' -f1)
size=$(wc -c < "$out/withdraw.bundle")
[[ $digest == "$(jq -er '.hosts[0].sha256' "$out/withdraw-build.stdout")" ]]
for role in a b; do
    record 0 "$role-withdraw-plan" dotm_target "$role" plan
    jq -ce --arg digest "$digest" --argjson size "$size" '
        .hosts[0] | select(.bundle_sha256 == $digest) |
        select(any(.login_shells[]; .name == "dotm_shell_other" and .operation == "restore" and
          .before == "/usr/bin/fish" and .after == "/usr/bin/bash")) |
        .delete_candidates |
        select((map(.path) | sort) == ["/home/dotm_shell_default/.config/fish/conf.d/50-dotm.fish",
                                      "/home/dotm_shell_default/.config/fish/functions/take.fish",
                                      "/home/dotm_shell_other/.config/fish/conf.d/50-dotm.fish",
                                      "/home/dotm_shell_other/.config/fish/functions/take.fish"]) |
        {frame_version: 1, expect_sha256: $digest, bundle_size: $size,
         delete_decisions: map({path, fingerprint, action: "delete"})}
    ' < "$out/$role-withdraw-plan.stdout" > "$out/$role-withdraw.frame-header"
    cat "$out/$role-withdraw.frame-header" "$out/withdraw.bundle" |
        record 0 "$role-withdraw" remote "admin-$role" 'sudo -n dotm __target --mode apply --json'
    record 0 "$role-withdraw-fish" account_shell "$role" dotm_shell_default /usr/bin/fish
    record 0 "$role-withdraw-bash" account_shell "$role" dotm_shell_other /usr/bin/bash
    record 0 "$role-withdraw-resources" remote "admin-$role" 'bash -s' <<'GUEST'
set -euo pipefail
for user in dotm_shell_default dotm_shell_other; do
    sudo -n test ! -e "/home/$user/.config/fish/conf.d/50-dotm.fish"
    sudo -n test ! -e "/home/$user/.config/fish/functions/take.fish"
done
dir=/home/dotm_shell_default/.config/fish
sudo -n mv -- "$dir/conf.d/50-dotm.fish.bak" "$dir/conf.d/50-dotm.fish"
sudo -n chown dotm_shell_default:dotm_shell_default "$dir/conf.d/50-dotm.fish"
sudo -n chmod 0640 "$dir/conf.d/50-dotm.fish"
[[ $(sudo -n stat -c '%a:%U:%G' "$dir/conf.d/50-dotm.fish") == 640:dotm_shell_default:dotm_shell_default ]]
sudo -n runuser -l dotm_shell_default -c '
    test "$DOTM_ORIGINAL:$DOTM_LOCAL:$DOTM_USER" = retained:retained:retained
    and not set -q DOTM_SHELL_CONFIG
    and test -d "$HOME/.local/bin"
    and not contains -- "$HOME/.local/bin" $PATH
'
pacman -Q fish ripgrep fd fzf bat eza zoxide bind btop inetutils iperf3 nmap usbutils wget
GUEST
    record 0 "$role-runner-after" remote "$role" 'getent passwd runner'
    cmp "$out/$role-runner-before.stdout" "$out/$role-runner-after.stdout"
done
record 0 b-target-after target_only
printf 'Shell feature acceptance passed on both Arch guests.\n'
