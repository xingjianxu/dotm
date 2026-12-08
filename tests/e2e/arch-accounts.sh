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
alice_home=/srv/home/alice
db=/var/lib/dotm/state.db
sudo_log=/var/log/dotm-arch-accounts.log
workspace=$base/workspace
host_file=$workspace/hosts/$host.rb

sql() { sqlite3 -readonly -batch "$db" "$1"; }
attempts() {
    if [[ -e $sudo_log ]]; then
        awk '/COMMAND=\/usr\/bin\/dotm/ { count++ } END { print count+0 }' "$sudo_log"
    else
        echo 0
    fi
}
at_workspace() {
    # shellcheck disable=SC2016
    runuser -u "$operator" -- bash -c 'cd "$1" && shift && exec /usr/bin/dotm "$@"' \
        dotm-accounts "$workspace" "$@"
}
manifest() { cat > "$host_file"; }
invoke() {
    local expected=$1 name=$2 code=0
    shift 2
    at_workspace "$@" --json > "$base/$name.json" 2> "$base/$name.err" || code=$?
    if [[ $expected != "$code" ]]; then
        cat "$base/$name.json" "$base/$name.err" >&2
        printf 'Expected %s, got %s for %s\n' "$expected" "$code" "$name" >&2
        exit 1
    fi
}
json() {
    python3 -c 'import json, sys
value = json.load(sys.stdin)["hosts"][0]
for key in sys.argv[1].split("."):
    value = value[int(key)] if isinstance(value, list) else value[key]
print(value)' "$2" < "$base/$1.json"
}
login_linger() { loginctl show-user --property=Linger --value alice; }
account_missing() {
    if getent passwd "$1"; then
        printf 'Unexpected account %s\n' "$1" >&2
        return 1
    fi
}

pacman -Q dotm shadow systemd sudo
[[ $(sql 'SELECT count(*) FROM host_binding') == 0 ]]
[[ $(sql 'SELECT count(*) FROM apply_runs') == 0 ]]
account_missing "$new"
account_missing "$missing"
account_missing "$late"
install -d -m 0755 /srv/home
usermod --move-home --home "$alice_home" alice
chmod 0755 "$alice_home"
install -m 0644 -o alice -g root /dev/null "$alice_home/.dotm-preserve15"
install -d -o "$operator" -g "$(id -gn "$operator")" -m 0755 "$workspace/hosts"
/usr/bin/dotm config set host "$host"

cat > "$base/sudoers" <<'SUDOERS'
Defaults:dotm_member logfile="/var/log/dotm-arch-accounts.log", timestamp_timeout=0
dotm_member ALL=(root) NOPASSWD: /usr/bin/dotm
SUDOERS
visudo -cf "$base/sudoers"
install -m 0440 "$base/sudoers" /etc/sudoers.d/dotm-arch-accounts

manifest <<'RUBY'
ensure_user 'dotm_new15'
for_user 'dotm_new15' do
  file '~/.dotm-new15', content: 'present'
end
for_user 'dotm_missing15' do
  file '~/.dotm-missing15', content: 'never'
end
file '/etc/dotm/issue15-unwritten', content: 'never'
RUBY
before=$(attempts)
invoke 3 unensured apply
grep -q 'dotm_missing15.*does not exist' "$base/unensured.err"
[[ $(attempts) == "$before" ]]
[[ $(sql 'SELECT count(*) FROM host_binding') == 0 ]]
[[ $(sql 'SELECT count(*) FROM apply_runs') == 0 ]]
[[ ! -e /etc/dotm/issue15-unwritten ]]
account_missing "$new"
account_missing "$missing"
printf 'An unensured account stopped writes, binding and sudo.\n'

manifest <<'RUBY'
default_user 'alice'
file '~/.dotm-file15', content: target_user
file '~/.dotm-preserve15', content: 'same group'
for_user 'dotm_new15' do
  file '~/.dotm-new15', content: target_user
end
ensure_user 'dotm_new15'
RUBY
invoke 0 new-plan plan
[[ $(json new-plan accounts.0.create) == True ]]
[[ $(json new-plan deferred_resources.0.account) == "$new" ]]
[[ $(attempts) == "$before" ]]
account_missing "$new"
invoke 0 new-apply apply
[[ $(attempts) == $((before + 1)) ]]
[[ $(json new-apply accounts.0.creation_result) == completed ]]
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
trap 'systemctl stop dotm-issue15-pam' EXIT
for _ in {1..30}; do
    if login_linger > "$base/initial-linger" 2>/dev/null; then
        break
    fi
    sleep 0.2
done
[[ $(< "$base/initial-linger") == no ]]
manifest <<'RUBY'
ensure_user 'alice', linger: true
RUBY
invoke 0 enable-plan plan
[[ $(json enable-plan accounts.0.linger.before) == False ]]
[[ $(login_linger) == no ]]
invoke 0 enable-apply apply
[[ $(login_linger) == yes ]]
marker=/var/lib/systemd/linger/alice
stamp=$(stat -c '%y' "$marker")
before=$(attempts)
invoke 0 enable-again apply
[[ $(stat -c '%y' "$marker") == "$stamp" ]]
[[ $(attempts) == "$before" ]]
[[ $(json enable-again accounts.0.linger.before) == True ]]
printf 'loginctl show-user alice after enabling linger: %s\n' "$(login_linger)"

manifest <<'RUBY'
ensure_user 'alice', linger: false
RUBY
invoke 0 disable-apply apply
[[ $(login_linger) == no && ! -e $marker ]]
before=$(attempts)
invoke 0 disable-again apply
[[ $(attempts) == "$before" ]]
printf 'loginctl show-user alice after disabling linger: %s\n' "$(login_linger)"
systemctl stop dotm-issue15-pam
trap - EXIT
invoke 0 disabled-plan plan
[[ $(json disabled-plan accounts.0.linger.before) == False ]]
invoke 0 disabled-offline apply
[[ $(attempts) == "$before" ]]

manifest <<'RUBY'
ensure_user 'alice'
RUBY
invoke 0 omit-after-disabled apply
[[ ! -e $marker ]]
loginctl enable-linger alice
before=$(attempts)
invoke 0 omit-after-enabled apply
[[ $(login_linger) == yes && $(attempts) == "$before" ]]
manifest <<'RUBY'
default_user 'alice'
file '~/.dotm-file15', content: target_user
RUBY
invoke 0 withdrawn apply
[[ $(login_linger) == yes && $(attempts) == "$before" ]]
[[ $(id -u "$new") == "$new_uid" ]]
getent passwd alice "$new"
printf 'Omitting and withdrawing linger preserved its actual state and both accounts.\n'

prospective_home=$(useradd -D | sed -n 's/^HOME=//p')/$late
last_success=$(sql 'SELECT run_id FROM last_success')
manifest <<RUBY
ensure_user '$late', linger: true
for_user('$late') do
  file '~/.dotm-late15', content: mkforce('relative')
end
file '$prospective_home/.dotm-late15', content: mkforce('absolute')
RUBY
invoke 1 late-conflict apply
late_uid=$(id -u "$late")
grep -q 'conflicting forced values' "$base/late-conflict.err"
[[ ! -e "$prospective_home/.dotm-late15" && ! -e /var/lib/systemd/linger/$late ]]
[[ $(sql 'SELECT run_id FROM last_success') == "$last_success" ]]
[[ $(sql 'SELECT status FROM apply_runs ORDER BY id DESC LIMIT 1') == failed ]]
[[ $(sql "SELECT status FROM apply_run_accounts WHERE name='$late' AND operation='create'") == completed ]]
manifest <<RUBY
ensure_user '$late'
for_user('$late') do
  file '~/.dotm-late15', content: 'recovered'
end
RUBY
invoke 0 late-retry apply
[[ $(id -u "$late") == "$late_uid" ]]
[[ $(< "$prospective_home/.dotm-late15") == recovered ]]
[[ $(sql "SELECT count(*) FROM apply_run_accounts WHERE name='$late' AND operation='create'") == 1 ]]
printf 'Late conflict preserved the new account and prior successful run. Retry applied without recreating it.\n'
