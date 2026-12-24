#!/usr/bin/env bash
set -euo pipefail

[[ $EUID == 0 && $# == 0 ]] || {
    echo 'Run as root on a fresh Arch VM-A with the dotm package installed' >&2
    exit 2
}

base=$(mktemp -d /var/tmp/dotm-arch-accounts.XXXXXXXX)
chmod 0755 "$base"
printf 'Evidence: %s\n' "$base"

host=issue15
operator=dotm_member
new=dotm_new15
missing=dotm_missing15
late=dotm_late15
merged=dotm_merge15
alice_home=/srv/home/alice
db=/var/lib/dotm/state/state.db
workspace=$base/workspace
host_file=$workspace/hosts/$host.rb

sql() { sqlite3 -readonly -batch "$db" "$1"; }
at_workspace() {
    local user=$1
    shift
    # shellcheck disable=SC2016
    runuser -u "$user" -- bash -c 'cd "$1" && shift && exec /usr/bin/dotm "$@"' \
        dotm-accounts "$workspace" "$@"
}
manifest() { cat > "$host_file"; }
invoke_as() {
    local user=$1 expected=$2 name=$3 code=0
    shift 3
    at_workspace "$user" "$@" --json > "$base/$name.json" 2> "$base/$name.err" || code=$?
    if [[ $expected != "$code" ]]; then
        cat "$base/$name.json" "$base/$name.err" >&2
        printf 'Expected %s, got %s for %s\n' "$expected" "$code" "$name" >&2
        exit 1
    fi
}
invoke() { invoke_as "$operator" "$@"; }
json() {
    python3 -c 'import json, sys
value = json.load(sys.stdin)["hosts"][0]
for key in sys.argv[1].split("."):
    value = value[int(key)] if isinstance(value, list) else value[key]
print(value)' "$2" < "$base/$1.json"
}
account_value() {
    python3 -c '
import json, sys
host, = json.load(sys.stdin)["hosts"]
account, = [row for row in host["accounts"] if row["name"] == sys.argv[1]]
print(account[sys.argv[2]])
' "$2" "$3" < "$base/$1.json"
}
login_linger() { loginctl show-user --property=Linger --value alice; }
account_missing() {
    if getent passwd "$1"; then
        printf 'Unexpected account %s\n' "$1" >&2
        return 1
    fi
}
keep_withdrawn() {
    local name=$1 path
    shift
    [[ $(sql 'SELECT count(*) FROM managed_resources') == "$#" ]] || return 1
    manifest </dev/null
    if ! {
        for path; do printf 'k\n'; done
    } | (cd "$workspace" && timeout 30s script --quiet --return --command '/usr/bin/dotm apply --json' /dev/null) > "$base/$name.tty"; then
        cat "$base/$name.tty" >&2
        return 1
    fi
    [[ $(sql 'SELECT count(*) FROM managed_resources') == 0 ]] || return 1
    for path; do
        [[ -f $path || -L $path ]] || return 1
    done
}

pacman -Q dotm shadow systemd
[[ $(sql 'SELECT count(*) FROM host_binding') == 0 ]]
[[ $(sql 'SELECT count(*) FROM apply_runs') == 0 ]]
account_missing "$new"
account_missing "$missing"
account_missing "$late"
account_missing "$merged"
install -d -m 0755 /srv/home
usermod --move-home --home "$alice_home" alice
chmod 0755 "$alice_home"
install -m 0644 -o alice -g root /dev/null "$alice_home/.dotm-preserve15"
install -d -o "$operator" -g "$(id -gn "$operator")" -m 0755 "$workspace/hosts"
/usr/bin/dotm config set host "$host"

polkit_rule=
failed_marker=
cleanup() {
    if [[ -n $polkit_rule ]]; then rm -f "$polkit_rule"; fi
    if [[ -n $failed_marker ]]; then rmdir "$failed_marker"; fi
    systemctl stop dotm-issue15-pam >/dev/null 2>&1 || true
    systemctl start dotm.socket
}
trap cleanup EXIT
systemctl is-active dotm.socket
id -nG "$operator" | tr ' ' '\n' | grep -Fxq dotm
if id -nG dotm_outside | tr ' ' '\n' | grep -Fxq dotm; then
    echo 'The outside-account fixture unexpectedly belongs to the dotm group' >&2
    exit 1
fi

manifest <<'RUBY'
account 'dotm_new15'
for_user 'dotm_new15' do
  file '~/.dotm-new15', content: 'present'
end
for_user 'dotm_missing15' do
  file '~/.dotm-missing15', content: 'never'
end
file '/etc/dotm-issue15-unwritten', content: 'never'
RUBY
invoke 3 unensured apply
grep -q 'dotm_missing15.*does not exist' "$base/unensured.err"
[[ $(sql 'SELECT count(*) FROM host_binding') == 0 ]]
[[ $(sql 'SELECT count(*) FROM apply_runs') == 0 ]]
[[ ! -e /etc/dotm-issue15-unwritten ]]
account_missing "$new"
account_missing "$missing"
printf 'An unensured account stopped writes and binding.\n'

manifest <<'RUBY'
account 'dotm_new15'
for_user 'dotm_new15' do
  file '~/dir', content: 'not a directory'
  file '~/dir/child', content: 'cannot write'
end
RUBY
invoke 4 parent-conflict apply
grep -q 'declared parent ~/dir is not a directory' "$base/parent-conflict.err"
[[ $(sql 'SELECT count(*) FROM apply_runs') == 0 ]]
account_missing "$new"
printf 'The known relative parent conflict stopped account creation.\n'

protected=$base/.dotm-protected15
install -d -m 0755 "$protected"
printf 'preserve' > "$protected/keep"
manifest <<RUBY
account 'dotm_new15'
file '$protected', content: 'absolute'
for_user('dotm_new15') { file '~/.dotm-protected15', content: 'relative' }
RUBY
invoke 4 known-directory plan
invoke 4 blocked-directory apply
grep -q 'refusing to replace a nonempty directory' "$base/blocked-directory.err"
[[ $(< "$protected/keep") == preserve ]]

manifest <<RUBY
account 'dotm_new15'
file '$base/.dotm-forced15', content: 'absolute'
for_user('dotm_new15') do
  file '~/.dotm-forced15', content: force('first')
  file '~/.dotm-forced15', content: force('second')
end
RUBY
invoke 4 blocked-forced-contents apply
grep -q 'content: conflicting forced values' "$base/blocked-forced-contents.err"

manifest <<RUBY
account 'dotm_new15'
directory default('$base/.dotm-default15')
for_user('dotm_new15') do
  file force('~/.dotm-default15'), content: 'not a directory'
  file '~/.dotm-default15/child', content: 'cannot write'
end
RUBY
invoke 4 blocked-parent apply
grep -q 'declared parent ~/.dotm-default15 is not a directory' "$base/blocked-parent.err"
[[ $(sql 'SELECT count(*) FROM apply_runs') == 0 ]]
account_missing "$new"
printf 'Possible aliases did not hide known target or declaration conflicts.\n'

manifest <<'RUBY'
default_user 'alice', nopasswd: false
file '~/.dotm-file15', content: target_user
file '~/.dotm-preserve15', content: 'same group'
for_user 'dotm_new15' do
  file '~/.dotm-new15', content: target_user
end
account 'dotm_new15'
RUBY
state_before_create=$(sha256sum "$db")
systemctl stop dotm.socket
invoke 3 new-no-socket apply
grep -Fq 'dotm.socket' "$base/new-no-socket.err"
account_missing "$new"
[[ $(sha256sum "$db") == "$state_before_create" ]]

systemctl start dotm.socket
invoke_as dotm_outside 3 new-outside-group apply
grep -Fq 'dotm.socket' "$base/new-outside-group.err"
account_missing "$new"
[[ $(sha256sum "$db") == "$state_before_create" ]]

invoke 0 new-plan plan
[[ $(account_value new-plan "$new" create) == True ]]
[[ $(json new-plan deferred_resources.0.account) == "$new" ]]
account_missing "$new"
[[ $(sha256sum "$db") == "$state_before_create" ]]
invoke 0 new-apply apply
[[ $(account_value new-apply "$new" creation_result) == completed ]]
[[ $(json new-plan bundle_sha256) == "$(json new-apply bundle_sha256)" ]]
getent passwd alice "$new"
IFS=: read -r _ _ new_uid new_gid _ new_home _ < <(getent passwd "$new")
[[ $(stat -c '%u:%g' "$new_home/.dotm-new15") == "$new_uid:$new_gid" ]]
[[ $(stat -c '%u:%g' "$alice_home/.dotm-file15") == "$(id -u alice):$(id -g alice)" ]]
[[ $(stat -c '%u:%g' "$alice_home/.dotm-preserve15") == "$(id -u alice):0" ]]
[[ $(< "$new_home/.dotm-new15") == "$new" && $(< "$alice_home/.dotm-file15") == alice ]]
[[ ! -e /home/alice/.dotm-file15 ]]
stat -c '%n %u:%g' "$new_home/.dotm-new15" "$alice_home/.dotm-file15" "$alice_home/.dotm-preserve15"

systemd-run --unit=dotm-issue15-pam -p User=alice -p PAMName=login /usr/bin/sleep 600
for _ in {1..30}; do
    if login_linger > "$base/initial-linger" 2>/dev/null; then
        break
    fi
    sleep 0.2
done
[[ $(< "$base/initial-linger") == no ]]
manifest <<'RUBY'
account 'alice', linger: true
RUBY
# The previous apply left managed files. Their withdrawal still requires a
# readable fingerprint before this independent linger change can be previewed.
chmod 0700 "$new_home"
state_before_plan=$(sha256sum "$db")
systemctl stop dotm.socket
invoke 3 enable-plan-private-home plan
python3 - "$base/enable-plan-private-home.json" "$new_home/.dotm-new15" <<'PY'
import json
import sys

with open(sys.argv[1]) as stream:
    host, = json.load(stream)["hosts"]
assert any(issue.get("path") == sys.argv[2] and issue.get("attribute") == "withdrawal"
           for issue in host["incomplete_reasons"]), host
PY
systemctl start dotm.socket
invoke 0 enable-plan-via-socket plan
python3 - "$base/enable-plan-via-socket.json" "$new_home/.dotm-new15" <<'PY'
import json
import sys

with open(sys.argv[1]) as stream:
    host, = json.load(stream)["hosts"]
assert host["incomplete_reasons"] == [], host
assert any(candidate["path"] == sys.argv[2] for candidate in host["delete_candidates"]), host
PY
[[ $(sha256sum "$db") == "$state_before_plan" && $(login_linger) == no ]]
printf 'Only the socket-backed preview could read withdrawal candidates in the private home.\n'

keep_withdrawn keep-initial-files "$new_home/.dotm-new15" \
    "$alice_home/.dotm-file15" "$alice_home/.dotm-preserve15"
manifest <<'RUBY'
account 'alice', linger: true
RUBY
invoke 0 enable-plan plan
[[ $(json enable-plan accounts.0.linger.before) == False ]]
[[ $(login_linger) == no ]]
invoke 0 enable-apply apply
[[ $(login_linger) == yes ]]
marker=/var/lib/systemd/linger/alice
stamp=$(stat -c '%y' "$marker")
invoke 0 enable-again apply
[[ $(stat -c '%y' "$marker") == "$stamp" ]]
[[ $(json enable-again accounts.0.linger.before) == True ]]
printf 'loginctl show-user alice after enabling linger: %s\n' "$(login_linger)"

manifest <<'RUBY'
account 'alice', linger: false
RUBY
invoke 0 disable-apply apply
[[ $(login_linger) == no && ! -e $marker ]]
invoke 0 disable-again apply
printf 'loginctl show-user alice after disabling linger: %s\n' "$(login_linger)"
systemctl stop dotm-issue15-pam
invoke 0 disabled-plan plan
[[ $(json disabled-plan accounts.0.linger.before) == False ]]
invoke 0 disabled-offline apply

manifest <<'RUBY'
account 'alice'
RUBY
invoke 0 omit-after-disabled apply
[[ ! -e $marker ]]
loginctl enable-linger alice
invoke 0 omit-after-enabled apply
[[ $(login_linger) == yes ]]
manifest <<'RUBY'
default_user 'alice', nopasswd: false
file '~/.dotm-file15', content: target_user
RUBY
invoke 0 withdrawn apply
[[ $(login_linger) == yes ]]
[[ $(id -u "$new") == "$new_uid" ]]
getent passwd alice "$new"
printf 'Omitting and withdrawing linger preserved its actual state and both accounts.\n'

prospective_home=$(useradd -D | sed -n 's/^HOME=//p')/$late
last_success=$(sql 'SELECT run_id FROM last_success')
manifest <<RUBY
account '$late', linger: true
for_user('$late') do
  file '~/.dotm-late15', content: force('relative')
end
file '$prospective_home/.dotm-late15', content: force('absolute')
RUBY
invoke 1 late-conflict apply
late_uid=$(id -u "$late")
grep -q 'conflicting forced values' "$base/late-conflict.err"
[[ ! -e "$prospective_home/.dotm-late15" && ! -e /var/lib/systemd/linger/$late ]]
[[ $(sql 'SELECT run_id FROM last_success') == "$last_success" ]]
[[ $(sql 'SELECT status FROM apply_runs ORDER BY id DESC LIMIT 1') == failed ]]
[[ $(sql "SELECT status FROM apply_run_accounts WHERE name='$late' AND operation='create'") == completed ]]
manifest <<RUBY
account '$late'
for_user('$late') do
  file '~/.dotm-late15', content: 'recovered'
end
RUBY
invoke 0 late-retry apply
[[ $(id -u "$late") == "$late_uid" ]]
[[ $(< "$prospective_home/.dotm-late15") == recovered ]]
[[ $(sql "SELECT count(*) FROM apply_run_accounts WHERE name='$late' AND operation='create'") == 1 ]]
printf 'Late conflict preserved the new account and prior successful run. Retry applied without recreating it.\n'
keep_withdrawn keep-recovery-files "$prospective_home/.dotm-late15" "$alice_home/.dotm-file15"

merged_home=$(useradd -D | sed -n 's/^HOME=//p')/$merged
manifest <<RUBY
account '$merged'
for_user('$merged') do
  file '~/.dotm-merged15', content: force('first')
  file '~/.dotm-merged15', content: force('second')
end
symlink force('$merged_home/.dotm-merged15'), to: 'selected'
RUBY
invoke 0 merge-plan plan
account_missing "$merged"
invoke 0 merge-apply apply
[[ $(readlink "$merged_home/.dotm-merged15") == selected ]]
printf 'The absolute forced link selected the final type after resolving the new home.\n'
keep_withdrawn keep-merged-link "$merged_home/.dotm-merged15"

if command -v pkcheck >/dev/null; then
    action=org.freedesktop.login1.set-self-linger
    self_marker=/var/lib/systemd/linger/$operator
    rule=/etc/polkit-1/rules.d/20-dotm-issue15-linger-test.rules

    check_self_policy() {
        # shellcheck disable=SC2016
        runuser -u "$operator" -- bash -c '
            stat=$(cat "/proc/$$/stat")
            read -ra fields <<< "$(printf "%s" "$stat" | sed "s/^.*) //")"
            exec pkcheck --action-id "$1" --process "$$,${fields[19]},$UID"
        ' check-policy "$action"
    }

    wait_for_policy() {
        local expected=$1 code
        for _ in {1..30}; do
            code=0
            check_self_policy > "$base/polkit-policy-$expected.log" 2>&1 || code=$?
            if [[ $code == "$expected" ]]; then
                return 0
            fi
            sleep 0.2
        done
        cat "$base/polkit-policy-$expected.log" >&2
        return 1
    }

    wait_for_policy 0
    systemctl stop dotm.socket
    printf "account '%s', linger: true\n" "$operator" | manifest
    invoke 0 allow-self-linger apply
    [[ -e $self_marker ]]
    [[ $(loginctl show-user --property=Linger --value "$operator") == yes ]]
    printf 'The default polkit policy authorized direct self linger with the socket stopped.\n'

    [[ ! -e $rule ]]
    polkit_rule=$rule
    cat > "$base/polkit-rule" <<'POLKIT'
polkit.addRule(function(action, subject) {
    if (action.id === "org.freedesktop.login1.set-self-linger" &&
        subject.user === "dotm_member") {
        return polkit.Result.NO;
    }
});
POLKIT
    install -m 0644 "$base/polkit-rule" "$rule"
    wait_for_policy 1
    printf "account '%s', linger: false\n" "$operator" | manifest
    invoke 3 deny-direct-self-linger apply
    [[ -e $self_marker ]]
    systemctl start dotm.socket
    invoke 0 allow-socket-self-linger apply
    [[ ! -e $self_marker ]]
    printf 'With direct self linger denied by policy, the socket changed linger.\n'

    rm -f "$rule"
    polkit_rule=
    wait_for_policy 0
    # An unexpected directory at the marker makes the real logind write fail.
    mkdir "$self_marker"
    failed_marker=$self_marker
    last_success=$(sql 'SELECT run_id FROM last_success')
    invoke 1 fail-at-logind apply
    grep -q 'disable-linger failed' "$base/fail-at-logind.err"
    [[ -d $self_marker ]]
    [[ $(sql 'SELECT run_id FROM last_success') == "$last_success" ]]
    printf 'The socket-backed application reported the logind write failure.\n'
    rmdir "$self_marker"
    failed_marker=
else
    self_marker=/var/lib/systemd/linger/$operator
    code=0
    runuser -u "$operator" -- loginctl --no-ask-password enable-linger "$operator" > "$base/logind-no-polkit.log" 2>&1 || code=$?
    [[ $code != 0 && ! -e $self_marker ]]
    printf "account '%s', linger: true\n" "$operator" | manifest
    systemctl stop dotm.socket
    invoke 3 no-polkit-direct-self-linger apply
    [[ ! -e $self_marker ]]
    systemctl start dotm.socket
    invoke 0 no-polkit-socket-self-linger apply
    [[ -e $self_marker ]]
    [[ $(loginctl show-user --property=Linger --value "$operator") == yes ]]
    printf 'With polkit unavailable, the socket authorized the refused direct linger change.\n'
fi
