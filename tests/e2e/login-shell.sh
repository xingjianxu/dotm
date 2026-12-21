#!/usr/bin/env bash
set -euo pipefail
umask 077

if [[ $# != 1 || ! -f $1/current/ssh_config ]]; then
    echo 'Usage: login-shell.sh /data/dotm/runs/<fresh-dual-run>' >&2
    exit 2
fi
config=$1/current/ssh_config
out=$(mktemp -d "$1/login-shell.XXXXXXXX")
printf 'Evidence directory %s\n' "$out"

remote() { timeout 180 ssh -T -o BatchMode=yes -o ConnectTimeout=5 -F "$config" "$@"; }
record() {
    local expected=$1 label=$2 actual=0
    shift 2
    "$@" > "$out/$label.stdout" 2> "$out/$label.stderr" || actual=$?
    printf '%s\t%s\t%s\n' "$label" "$expected" "$actual" | tee -a "$out/status"
    if [[ $actual == "$expected" ]]; then
        return 0
    fi
    cat "$out/$label.stdout" "$out/$label.stderr" >&2
    return 1
}

workspace=$(remote a 'mktemp -d /var/tmp/dotm-login-shell.XXXXXXXX')
on_a() { remote a "cd '$workspace' && $1"; }
manifest() { on_a 'mkdir -p hosts && cat > hosts/lab.rb'; }
dotm_target() {
    local role=$1 command=$2
    if [[ $role == a ]]; then
        on_a "dotm $command --sudo --json"
    else
        on_a "dotm $command --host lab --sudo --json"
    fi
}
target_only() {
    remote b "! command -v ruby && ! command -v git && test ! -e '$workspace' && ! findmnt -rn -t 9p,virtiofs"
}
account_shell() {
    local role=$1 name=$2 path=$3 result
    result=$(remote "$role" "getent passwd '$name'") || return
    [[ ${result##*:} == "$path" ]] || {
        printf 'Expected %s for %s, observed %s\n' "$path" "$name" "${result##*:}" >&2
        return 1
    }
    printf '%s\n' "$result"
}
shell_plan() {
    local label=$1 name=$2 operation=$3 before=$4 after=$5
    jq -e --arg name "$name" --arg operation "$operation" --arg before "$before" --arg after "$after" '
      .hosts[0].login_shells | any(.name == $name and .operation == $operation and
        (.before // "") == $before and (.after // "") == $after)
    ' "$out/$label.stdout" >/dev/null
}

bash_path=/usr/bin/bash
fish_path=/usr/bin/fish
record 0 b-target-before target_only
for role in a b; do
    record 0 "$role-version" remote "$role" 'sha256sum /usr/bin/dotm && pacman -Q dotm && uname -r'
    record 0 "$role-binding" remote "admin-$role" 'sudo -n dotm config set host lab'
    record 0 "$role-runner-before" remote "$role" 'getent passwd runner'
    record 0 "$role-fixture" remote "admin-$role" 'bash -s' <<'GUEST'
set -euo pipefail
for user in dotmsha dotmshnil dotmshdrift dotmshalready dotmshnew dotmshmissing dotmshrecover dotmshretry; do
    ! getent passwd "$user" || exit 1
done
for user in dotmsha dotmshnil dotmshdrift dotmshrecover dotmshretry; do
    sudo -n useradd --create-home --shell /usr/bin/bash "$user"
done
GUEST
done
diff <(head -n 1 "$out/a-version.stdout") <(head -n 1 "$out/b-version.stdout")

manifest <<'RUBY'
for_user("dotmshmissing") { login_shell "/usr/bin/bash" }
RUBY
for role in a b; do
    record 4 "$role-missing" dotm_target "$role" plan
    grep -Fq 'account does not exist' "$out/$role-missing.stdout" "$out/$role-missing.stderr"
    record 0 "$role-not-created" remote "$role" '! getent passwd dotmshmissing'
done

manifest <<'RUBY'
default_user "dotmsha", nopasswd: false
login_shell "/usr/bin/printf"
RUBY
for role in a b; do
    record 4 "$role-unregistered" dotm_target "$role" apply
    grep -Fq '/usr/bin/printf is not registered in /etc/shells' "$out/$role-unregistered.stdout" "$out/$role-unregistered.stderr"
    record 0 "$role-unregistered-shell" account_shell "$role" dotmsha "$bash_path"
done

manifest <<'RUBY'
default_user "dotmsha", nopasswd: false
packages "fish"
login_shell "/usr/bin/fish", on_withdrawal: "/usr/bin/bash"
file "~/.config/fish/conf.d/50-dotm-proof.fish", content: "if true\n",
  validate: ["/usr/bin/fish", "--no-config", "--no-execute", "%s"]
RUBY
for role in a b; do
    record 0 "$role-before-fish-plan" dotm_target "$role" plan
    shell_plan "$role-before-fish-plan" dotmsha set "$bash_path" "$fish_path"
    record 1 "$role-invalid-config" dotm_target "$role" apply
    grep -iq 'validat' "$out/$role-invalid-config.stdout" "$out/$role-invalid-config.stderr"
    record 0 "$role-invalid-config-shell" account_shell "$role" dotmsha "$bash_path"
    record 0 "$role-fish-package" remote "$role" 'pacman -Q fish'
    record 0 "$role-fish-existing" remote "admin-$role"         'sudo -n useradd --create-home --shell /usr/bin/fish dotmshalready'
done

manifest <<'RUBY'
default_user "dotmsha", nopasswd: false
packages "fish"
account "dotmshnew"
login_shell default("/usr/bin/bash")
file "~/.config/fish/conf.d/50-dotm-proof.fish", content: "set -gx DOTM_LOGIN_SHELL_TEST active\n",
  validate: ["/usr/bin/fish", "--no-config", "--no-execute", "%s"]
%w[dotmsha dotmshnil dotmshdrift dotmshalready dotmshnew].each do |name|
  for_user name do
    login_shell "/usr/bin/fish", on_withdrawal: "/usr/bin/bash"
  end
end
RUBY
record 0 build on_a 'dotm build --host lab'
digest=$(jq -er .sha256 "$out/build.stdout")
for role in a b; do
    record 0 "$role-first-plan" dotm_target "$role" plan
    shell_plan "$role-first-plan" dotmsha set "$bash_path" "$fish_path"
    shell_plan "$role-first-plan" dotmshnew set '' "$fish_path"
    shell_plan "$role-first-plan" dotmshalready unchanged "$fish_path" "$fish_path"
    record 0 "$role-first" dotm_target "$role" apply
    jq -e --arg digest "$digest" '.hosts[0].bundle_sha256 == $digest' "$out/$role-first.stdout" >/dev/null
    for name in dotmsha dotmshnil dotmshdrift dotmshalready dotmshnew; do
        record 0 "$role-first-$name" account_shell "$role" "$name" "$fish_path"
    done
    record 0 "$role-real-login" remote "admin-$role" 'bash -s' <<'GUEST'
set -euo pipefail
sudo -n runuser -l dotmsha \
    -c 'status is-login; and test "$DOTM_LOGIN_SHELL_TEST" = active'
GUEST
done

on_a 'cat >> hosts/lab.rb' <<'RUBY'
%w[dotmshrecover dotmshretry].each do |name|
  for_user name do
    login_shell "/usr/bin/fish", on_withdrawal: "/usr/bin/bash"
  end
end
RUBY
for role in a b; do
    # Model interruption on either side of usermod, with a durable pending intent.
    record 0 "$role-seed-interruption" remote "admin-$role" 'bash -s' <<'GUEST'
set -euo pipefail
db=/var/lib/dotm-login-shells/state.db
for user in dotmshrecover dotmshretry; do
    uid=$(id -u "$user")
    sudo -n sqlite3 "$db" "INSERT INTO login_shell_intents
        (name, uid, before_shell, after_shell, on_withdrawal)
        VALUES ('$user', $uid, '/usr/bin/bash', '/usr/bin/fish', '/usr/bin/bash')"
done
sudo -n usermod --shell /usr/bin/fish dotmshrecover
GUEST
    record 0 "$role-repeat" dotm_target "$role" apply
    shell_plan "$role-repeat" dotmsha unchanged "$fish_path" "$fish_path"
    shell_plan "$role-repeat" dotmshrecover unchanged "$fish_path" "$fish_path"
    shell_plan "$role-repeat" dotmshretry set "$bash_path" "$fish_path"
    record 0 "$role-recovered" remote "admin-$role" 'bash -s' <<'GUEST'
set -euo pipefail
db=/var/lib/dotm-login-shells/state.db
test "$(sudo -n sqlite3 "$db" 'SELECT count(*) FROM login_shell_intents')" = 0
test "$(sudo -n sqlite3 "$db" "SELECT count(*) FROM managed_login_shells
  WHERE name IN ('dotmshrecover', 'dotmshretry') AND shell = '/usr/bin/fish'")" = 2
GUEST
    record 0 "$role-drift" remote "admin-$role" 'sudo -n usermod --shell /bin/bash dotmshdrift'
done

manifest <<'RUBY'
default_user "dotmsha", nopasswd: false
packages "fish"
file "~/.config/fish/conf.d/50-dotm-proof.fish", content: "set -gx DOTM_LOGIN_SHELL_TEST active\n",
  validate: ["/usr/bin/fish", "--no-config", "--no-execute", "%s"]
for_user "dotmshnil" do
  login_shell nil
end
RUBY
for role in a b; do
    record 0 "$role-withdraw-plan" dotm_target "$role" plan
    shell_plan "$role-withdraw-plan" dotmsha restore "$fish_path" "$bash_path"
    shell_plan "$role-withdraw-plan" dotmshnil release "$fish_path" "$fish_path"
    shell_plan "$role-withdraw-plan" dotmshdrift release /bin/bash /bin/bash
    record 0 "$role-withdraw" dotm_target "$role" apply
    record 0 "$role-restored" account_shell "$role" dotmsha "$bash_path"
    record 0 "$role-new-restored" account_shell "$role" dotmshnew "$bash_path"
    record 0 "$role-recovery-restored" account_shell "$role" dotmshrecover "$bash_path"
    record 0 "$role-retry-restored" account_shell "$role" dotmshretry "$bash_path"
    record 0 "$role-unclaimed-fish" account_shell "$role" dotmshalready "$fish_path"
    record 0 "$role-nil-keep" account_shell "$role" dotmshnil "$fish_path"
    record 0 "$role-drift-keep" account_shell "$role" dotmshdrift /bin/bash
done

manifest <<'RUBY'
default_user "dotmsha", nopasswd: false
packages "fish"
file "~/.config/fish/conf.d/50-dotm-proof.fish", content: "set -gx DOTM_LOGIN_SHELL_TEST active\n",
  validate: ["/usr/bin/fish", "--no-config", "--no-execute", "%s"]
RUBY
for role in a b; do
    record 0 "$role-release-removed" dotm_target "$role" apply
    record 0 "$role-nil-still-kept" account_shell "$role" dotmshnil "$fish_path"
    record 0 "$role-runner-after" remote "$role" 'getent passwd runner'
    cmp "$out/$role-runner-before.stdout" "$out/$role-runner-after.stdout"
done
record 0 b-target-after target_only
printf 'Login shell acceptance passed on both Arch guests.\n'
