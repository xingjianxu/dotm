#!/usr/bin/env bash
set -euo pipefail
umask 077

[[ $# == 1 && -f $1/current/ssh_config ]] || {
    echo 'Usage: account-sudo.sh /data/dotm/runs/<fresh-dual-run>' >&2
    exit 2
}
config=$1/current/ssh_config
out=$(mktemp -d "$1/account-sudo.XXXXXXXX")
echo "Evidence directory $out"

remote() { timeout 180 ssh -T -o BatchMode=yes -o ConnectTimeout=10 -F "$config" "$@"; }
root_guest() { remote "admin-$1" "sudo -n $2"; }
record() {
    local expected=$1 label=$2 actual=0
    shift 2
    "$@" > "$out/$label.stdout" 2> "$out/$label.stderr" || actual=$?
    printf '%s\t%s\t%s\n' "$label" "$expected" "$actual" | tee -a "$out/status"
    if [[ $expected != "$actual" ]]; then
        cat "$out/$label.stdout" "$out/$label.stderr" >&2
        return 1
    fi
}

workspace=$(remote a 'mktemp -d /var/tmp/dotm-account-sudo.XXXXXXXX')
on_a() { remote a "cd '$workspace' && $1"; }
policy=/etc/sudoers.d/50-dotm-account-sudo
unrelated=/etc/sudoers.d/50-dotm
accounts=(dotm367default dotm367direct dotm367existing dotm367switch)
active=()
cleanup() {
    local role
    for role in "${active[@]}"; do
        root_guest "$role" "bash -s -- '$policy' '$unrelated' ${accounts[*]}" <<'GUEST' || true
set -euo pipefail
if mountpoint -q /usr/bin/visudo; then umount /usr/bin/visudo; fi
sqlite3 /var/lib/dotm/state/state.db 'DROP TRIGGER IF EXISTS fail_sudo_completion; DROP TRIGGER IF EXISTS fail_sudo_rename;'
rm -f -- "$1" "$2"
shift 2
for name in "$@"; do
    if id "$name" >/dev/null 2>&1; then userdel --remove "$name"; fi
done
GUEST
    done
    remote a "rm -rf -- '$workspace'" || true
}
trap cleanup EXIT

record 0 a-version remote a 'sha256sum /usr/bin/dotm && pacman -Q dotm sudo && ruby --disable-gems -rerb -e "puts RUBY_VERSION"'
record 0 b-version remote b 'sha256sum /usr/bin/dotm && pacman -Q dotm sudo && ! command -v ruby && ! command -v git && ! findmnt -rn -t 9p,virtiofs'
diff <(head -n 1 "$out/a-version.stdout") <(head -n 1 "$out/b-version.stdout")
grep -Eq '^3\.4\.' "$out/a-version.stdout"
on_a 'mkdir hosts'

write_config() {
    local stage=$1
    {
        case "$stage" in
            initial)
                cat <<'RUBY'
default_user "dotm367default"
account "dotm367direct", nopasswd: true
use_module "system/users", users: {
  "dotm367existing" => { comment: "Updated existing account", nopasswd: true }
}
RUBY
                ;;
            switch)
                cat <<'RUBY'
default_user "dotm367switch"
account target_user, comment: "Attributes from account DSL"
RUBY
                ;;
            revoke)
                printf '%s\n' 'default_user "dotm367switch", nopasswd: false'
                ;;
            checkpoint-first)
                printf '%s\n' 'default_user "dotm367default"'
                ;;
            checkpoint-second)
                cat <<'RUBY'
default_user "dotm367switch"
action "watch-sudoers", scope: :system, watch: "/etc/sudoers.d/50-dotm-account-sudo",
  command: ["/usr/bin/true"]
RUBY
                ;;
        esac
        cat <<'RUBY'
use_module "system/sudo", rules: {
  unrelated: { user: "dotm367existing", run_as: "root", nopasswd: true, commands: ["/usr/bin/echo"] }
}
RUBY
    } | on_a 'cat > hosts/lab.rb'
    record 0 "$stage-build" on_a '/usr/bin/dotm build --json --host lab'
    digest=$(jq -er '.hosts[0].sha256 | select(test("^[a-f0-9]{64}$"))' "$out/$stage-build.stdout")
}
run_dotm() {
    local role=$1 command=$2 host=
    [[ $role == a ]] || host='--host lab'
    on_a "/usr/bin/dotm $command $host --bundle '$digest' --json"
}
check_sudo() {
    local role=$1 user=$2 command=$3
    root_guest "$role" "/usr/bin/runuser -u '$user' -- /usr/bin/sudo -k -n $command"
}
policy_state() { root_guest "$1" "bash -c 'stat -c \"%i %a %U:%G\" \"$policy\"; sha256sum \"$policy\"'"; }

for role in a b; do
    record 0 "$role-clean-baseline" root_guest "$role" "bash -s -- '$policy' '$unrelated' ${accounts[*]}" <<'GUEST'
set -euo pipefail
[[ ! -e $1 && ! -L $1 && ! -e $2 && ! -L $2 ]]
shift 2
for name in "$@"; do
    if id "$name" >/dev/null 2>&1; then
        printf 'Fixture account already exists: %s\n' "$name" >&2
        exit 1
    fi
done
visudo -c
GUEST
    active+=("$role")
    record 0 "$role-host-binding" root_guest "$role" '/usr/bin/dotm config set host lab'
    record 0 "$role-existing-user" root_guest "$role" 'useradd -M -c "Existing account" dotm367existing'
done

write_config initial
record 0 a-external-policy root_guest a "bash -s -- '$policy'" <<'GUEST'
set -euo pipefail
install -o root -g root -m 0440 /dev/stdin "$1" <<'RULE'
# Preexisting policy fixture
RULE
GUEST
record 0 a-before-external policy_state a
record 4 a-refuse-external run_dotm a apply
grep -F "$policy" "$out/a-refuse-external.stdout" "$out/a-refuse-external.stderr"
record 0 a-after-external policy_state a
cmp "$out/a-before-external.stdout" "$out/a-after-external.stdout"
root_guest a "rm -- '$policy'"

for role in a b; do
    record 0 "$role-initial-plan" run_dotm "$role" plan
    jq -e --arg path "$policy" '
        .hosts[0] |
        any(.accounts[]; .name == "dotm367default" and .create) and
        any(.accounts[]; .name == "dotm367direct" and .create) and
        any(.accounts[]; .name == "dotm367existing" and (.create | not)) and
        any(.changes[]; .path == $path)
    ' "$out/$role-initial-plan.stdout" >/dev/null
    record 0 "$role-initial-apply" run_dotm "$role" apply
    record 0 "$role-initial-policy" root_guest "$role" "bash -s -- '$policy'" <<'GUEST'
set -euo pipefail
stat -c '%a %U:%G' "$1" | grep -Fx '440 root:root'
visudo -c
tail -n +2 "$1" | diff - <(printf '%s\n' \
    'dotm367default ALL=(ALL:ALL) NOPASSWD: ALL' \
    'dotm367direct ALL=(ALL:ALL) NOPASSWD: ALL' \
    'dotm367existing ALL=(ALL:ALL) NOPASSWD: ALL')
getent passwd dotm367existing | cut -d: -f5 | grep -Fx 'Updated existing account'
test -d /home/dotm367default
GUEST
    for name in "${accounts[@]:0:3}"; do
        record 0 "$role-$name-sudo" check_sudo "$role" "$name" '/usr/bin/id -u'
        grep -Fx '0' "$out/$role-$name-sudo.stdout"
    done
    record 0 "$role-before-repeat" policy_state "$role"
    record 0 "$role-repeat" run_dotm "$role" apply
    record 0 "$role-after-repeat" policy_state "$role"
    cmp "$out/$role-before-repeat.stdout" "$out/$role-after-repeat.stdout"
done

write_config switch
record 0 b-before-validator-fault policy_state b
root_guest b 'mount --bind /usr/bin/false /usr/bin/visudo'
record 1 b-reject-validator-fault run_dotm b apply
root_guest b 'umount /usr/bin/visudo'
grep -F 'file validation failed' "$out/b-reject-validator-fault.stdout" "$out/b-reject-validator-fault.stderr"
record 0 b-after-validator-fault policy_state b
cmp "$out/b-before-validator-fault.stdout" "$out/b-after-validator-fault.stdout"

for role in a b; do
    record 0 "$role-switch-apply" run_dotm "$role" apply
    record 0 "$role-switch-account" root_guest "$role" 'getent passwd dotm367switch | cut -d: -f5 | grep -Fx "Attributes from account DSL"'
    record 0 "$role-switch-sudo" check_sudo "$role" dotm367switch '/usr/bin/id -u'
    grep -Fx '0' "$out/$role-switch-sudo.stdout"
    for name in "${accounts[@]:0:3}"; do
        record 1 "$role-$name-sudo-revoked" check_sudo "$role" "$name" '/usr/bin/true'
    done
    record 0 "$role-independent-policy" check_sudo "$role" dotm367existing '/usr/bin/echo still-authorized'
    grep -Fx 'still-authorized' "$out/$role-independent-policy.stdout"
done

db=/var/lib/dotm/state/state.db
write_config checkpoint-first
root_guest b "sqlite3 '$db'" <<SQL
CREATE TRIGGER fail_sudo_completion BEFORE INSERT ON apply_run_resources
WHEN NEW.path='$policy' AND NEW.status='completed'
BEGIN SELECT RAISE(ABORT, 'sudo policy completion checkpoint'); END;
SQL
record 1 b-published-without-completion run_dotm b apply
root_guest b "sqlite3 '$db' 'DROP TRIGGER fail_sudo_completion'"
grep -F 'sudo policy completion checkpoint' "$out/b-published-without-completion.stdout" "$out/b-published-without-completion.stderr"
record 0 b-first-policy-active check_sudo b dotm367default '/usr/bin/id -u'
grep -Fx '0' "$out/b-first-policy-active.stdout"
record 0 b-first-policy-state policy_state b

write_config checkpoint-second
root_guest b "sqlite3 '$db'" <<SQL
CREATE TRIGGER fail_sudo_rename BEFORE INSERT ON action_write_intents
WHEN NEW.path='$policy'
BEGIN SELECT RAISE(ABORT, 'sudo policy before rename checkpoint'); END;
SQL
record 1 b-staged-without-publication run_dotm b apply
root_guest b "sqlite3 '$db' 'DROP TRIGGER fail_sudo_rename'"
grep -F 'sudo policy before rename checkpoint' "$out/b-staged-without-publication.stdout" "$out/b-staged-without-publication.stderr"
record 0 b-first-policy-preserved policy_state b
cmp "$out/b-first-policy-state.stdout" "$out/b-first-policy-preserved.stdout"

write_config revoke
before_size=$(root_guest a "stat -c %s '$policy'")
[[ $before_size =~ ^[0-9]+$ ]]
root_guest a "bash -c 'printf \"%s\\n\" \"# Local policy edit\" >> \"$policy\"'"
record 0 a-before-local-edit policy_state a
record 4 a-preserve-local-edit run_dotm a apply
grep -F "$policy" "$out/a-preserve-local-edit.stdout" "$out/a-preserve-local-edit.stderr"
record 0 a-after-local-edit policy_state a
cmp "$out/a-before-local-edit.stdout" "$out/a-after-local-edit.stdout"
root_guest a "truncate -s '$before_size' '$policy'"

for role in a b; do
    record 0 "$role-revoke-plan" run_dotm "$role" plan
    jq -e --arg path "$policy" '.hosts[0].automatic_withdrawals | index($path) != null' \
        "$out/$role-revoke-plan.stdout" > /dev/null
    record 0 "$role-revoke-apply" run_dotm "$role" apply
    record 0 "$role-policy-removed" root_guest "$role" "bash -c 'test ! -e \"$policy\" && getent passwd dotm367switch && visudo -c'"
    record 1 "$role-last-sudo-revoked" check_sudo "$role" dotm367switch '/usr/bin/true'
    record 1 "$role-first-sudo-revoked" check_sudo "$role" dotm367default '/usr/bin/true'
    record 0 "$role-independent-policy-retained" check_sudo "$role" dotm367existing '/usr/bin/echo still-authorized'
    grep -Fx 'still-authorized' "$out/$role-independent-policy-retained.stdout"
    record 0 "$role-revoke-repeat" run_dotm "$role" apply
done
