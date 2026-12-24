#!/usr/bin/env bash
set -euo pipefail
source "$(dirname "$0")/original-fixture.sh"
umask 077

if [[ $# != 1 || ! -f $1/current/ssh_config || ! -f $1/current/runner.pub ]]; then
    echo 'Usage: base-feature.sh /data/dotm/runs/<fresh-dual-run>' >&2
    exit 2
fi
run=$1
config=$run/current/ssh_config
base_tools=(bind btop inetutils iperf3 lm_sensors nmap smartmontools usbutils wget)
out=$(mktemp -d "$run/base-feature.XXXXXXXX")
printf 'Evidence directory %s\n' "$out"

remote() { timeout 180 ssh -T -o BatchMode=yes -o ConnectTimeout=5 -F "$config" "$@"; }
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

workspace=$(remote a 'mktemp -d /var/tmp/dotm-base.XXXXXXXX')
on_a() { remote a "cd '$workspace' && $1"; }
target_only() {
    remote b "! command -v git && test ! -e '$workspace' && ! findmnt -rn -t 9p,virtiofs"
}
dotm_target() {
    local role=$1 command=$2 host=
    [[ $role != b ]] || host='--host lab'
    on_a "dotm $command $host --bundle '$digest' --json"
}
build_stage() {
    local stage=$1
    record 0 "$stage-build" on_a 'dotm build --json --host lab'
    digest=$(jq -er '.hosts[0].sha256 | select(test("^[a-f0-9]{64}$"))' "$out/$stage-build.stdout")
}
check_digest() {
    jq -e --arg sha "$digest" '.hosts[0].bundle_sha256 == $sha' "$out/$1.stdout" >/dev/null
}
snapshot() {
    root_guest "$1" 'bash -s' <<'GUEST'
set -euo pipefail
files=(/etc/hostname /etc/localtime /etc/locale.conf /etc/locale.gen /etc/ssh/sshd_config)
if [[ -e /home/dotm_base_home/.ssh/authorized_keys ]]; then
    files+=(/home/dotm_base_home/.ssh/authorized_keys
        /home/dotm_base_home/.config/fish/conf.d/50-dotm.fish
        /home/dotm_base_home/.config/fish/functions/take.fish)
fi
stat -c '%i %a %U:%G %N' "${files[@]}"
sha256sum "${files[@]}"
cat /proc/sys/kernel/hostname
getent passwd dotm_base
GUEST
}

record 0 b-target-before target_only
record 0 a-ruby remote a "ruby --disable-gems -rerb -e 'puts RUBY_VERSION'"
grep -Eq '^3\.4\.[0-9]+$' "$out/a-ruby.stdout"
record 0 workspace on_a 'mkdir hosts keys && cat > keys/login.pub' < "$run/current/runner.pub"
for role in a b; do
    record 0 "$role-version" remote "$role" 'sha256sum /usr/bin/dotm && pacman -Q dotm fish openssh && uname -r'
    record 0 "$role-fixture" root_guest "$role" 'bash -s' <<'GUEST'
set -euo pipefail
for entry in dotm_base dotm_base_denied dotm-deploy 29102; do
    status=0
    getent passwd "$entry" || status=$?
    if [[ $status != 2 ]]; then
        printf 'Expected getent passwd %s to report no entry, got exit %s\n' "$entry" "$status" >&2
        exit 1
    fi
done
[[ ! -e /home/dotm_base_home && ! -e /etc/ssh/sshd_config.bak ]]
getent group wheel
getent group dotm
mkdir -m 0700 /var/tmp/dotm-base-before
for path in /etc/hostname /etc/localtime /etc/locale.conf /etc/locale.gen /etc/ssh/sshd_config; do
    if [[ -e $path || -L $path ]]; then
        cp -a "$path" /var/tmp/dotm-base-before/
    fi
done
useradd --create-home --shell /usr/bin/bash dotm_base_denied
install -d -m 0700 -o dotm_base_denied /home/dotm_base_denied/.ssh
install -m 0600 -o dotm_base_denied /home/runner/.ssh/authorized_keys /home/dotm_base_denied/.ssh/
dotm config set host lab
GUEST
    record 0 "$role-denied-user-before" remote -l dotm_base_denied "$role" 'id -un'
    grep -Fxq dotm_base_denied "$out/$role-denied-user-before.stdout"
done
diff <(head -n 1 "$out/a-version.stdout") <(head -n 1 "$out/b-version.stdout")

record 0 declaration on_a 'cat > hosts/lab.rb' <<'RUBY'
default_user "dotm_base", authorized_keys_files: "keys/login.pub"
use_feature "builtin/base", hostname: "dotm-base-lab", uid: 29102, home: "/home/dotm_base_home",
  lang: "de_DE.UTF-8", locales: %w[en_US.UTF-8 de_DE.UTF-8],
  ssh_extra_users: %w[dotm-deploy runner labadmin]
RUBY
build_stage valid
for role in a b; do
    record 0 "$role-missing-packages" remote "$role" \
        "status=0; pacman -T -- ${base_tools[*]} fish openssh sudo || status=\$?; [[ \$status == 0 || \$status == 127 ]]"
    record 0 "$role-plan" dotm_target "$role" plan
    check_digest "$role-plan"
    jq -e --rawfile missing "$out/$role-missing-packages.stdout" '
        .hosts[0].packages.official | sort == ($missing | split("\n") | map(select(length > 0)) | sort)
    ' "$out/$role-plan.stdout" >/dev/null
    record 0 "$role-apply" dotm_target "$role" apply
    check_digest "$role-apply"
    record 0 "$role-tools" remote "$role" \
        "pacman -Q -- ${base_tools[*]} && sensors -v && smartctl --version"
    payload=$(fixture_original_payload "$out/$role-apply.stdout" /etc/ssh/sshd_config)
    record 0 "$role-effective" root_guest "$role" "bash -s -- '$payload'" <<'GUEST'
set -euo pipefail
IFS=: read -r name pass uid gid comment account_home shell < <(getent passwd dotm_base)
[[ $name == dotm_base && $uid == 29102 && $account_home == /home/dotm_base_home && $shell == /usr/bin/fish ]]
groups=$(id -Gn dotm_base)
[[ " $groups " == *' wheel '* && " $groups " == *' dotm '* ]]
grep -Fx dotm-base-lab /etc/hostname
[[ $(hostnamectl --static hostname) == dotm-base-lab ]]
[[ $(readlink /etc/localtime) == /usr/share/zoneinfo/Asia/Shanghai ]]
[[ $(timedatectl show -p Timezone --value) == Asia/Shanghai ]]
grep -Fx 'LANG=de_DE.UTF-8' /etc/locale.conf
grep -Fx 'de_DE.UTF-8 UTF-8' /etc/locale.gen
grep -Fx 'en_US.UTF-8 UTF-8' /etc/locale.gen
locale -a | grep -Fxi de_DE.utf8
locale -a | grep -Fxi en_US.utf8
[[ $(stat -c '%a:%U' "$account_home/.ssh") == 700:dotm_base ]]
[[ $(stat -c '%a:%U' "$account_home/.ssh/authorized_keys") == 600:dotm_base ]]
for file in conf.d/50-dotm.fish functions/take.fish; do
    [[ $(stat -c '%a:%U' "$account_home/.config/fish/$file") == 600:dotm_base ]]
done
cmp /var/tmp/dotm-base-before/sshd_config "$1"
systemctl is-enabled --quiet sshd.service
systemctl is-active --quiet sshd.service
/usr/bin/sshd -T
GUEST
    for setting in 'port 22' 'permitrootlogin no' 'authenticationmethods publickey' \
        'passwordauthentication no' 'kbdinteractiveauthentication no' \
        'allowusers dotm_base' 'allowusers dotm-deploy' 'allowusers runner' 'allowusers labadmin'; do
        grep -Fxiq "$setting" "$out/$role-effective.stdout"
    done
    record 0 "$role-key" root_guest "$role" 'cat /home/dotm_base_home/.ssh/authorized_keys'
    cmp "$run/current/runner.pub" "$out/$role-key.stdout"
    record 0 "$role-login" remote -l dotm_base "$role" 'id -un'
    grep -Fxq dotm_base "$out/$role-login.stdout"
    record 255 "$role-denied-user" remote -l dotm_base_denied "$role" 'id -un'
    grep -Fq 'Permission denied (publickey)' "$out/$role-denied-user.stderr"
    record 0 "$role-before-repeat" snapshot "$role"
    record 0 "$role-repeat" dotm_target "$role" apply
    check_digest "$role-repeat"
    record 0 "$role-repeat-plan" dotm_target "$role" plan
    check_digest "$role-repeat-plan"
    jq -e '.hosts[0].packages.official | length == 0' "$out/$role-repeat-plan.stdout" >/dev/null
    jq -e '
        .hosts[0] | (.changes | length > 0 and all(.[]; .change == "unchanged")) and
        any(.login_shells[]; .name == "dotm_base" and .operation == "unchanged")
    ' "$out/$role-repeat.stdout" >/dev/null
    record 0 "$role-after-repeat" snapshot "$role"
    cmp "$out/$role-before-repeat.stdout" "$out/$role-after-repeat.stdout"
done

record 0 invalid-declaration on_a 'cat >> hosts/lab.rb' <<'RUBY'
use_module "network/sshd",
  extra_config: ["PermitRootLogin no", "AllowUsers dotm_base dotm-deploy runner labadmin", "InvalidDotmBaseDirective yes"]
RUBY
build_stage invalid
for role in a b; do
    record 1 "$role-invalid-apply" dotm_target "$role" apply
    check_digest "$role-invalid-apply"
    jq -e '
        .hosts[0].errors | any(.[].message; contains("file validation failed") and contains("InvalidDotmBaseDirective"))
    ' "$out/$role-invalid-apply.stdout" >/dev/null
    record 0 "$role-after-invalid" snapshot "$role"
    cmp "$out/$role-before-repeat.stdout" "$out/$role-after-invalid.stdout"
    record 0 "$role-login-after-invalid" remote -l dotm_base "$role" 'id -un'
    grep -Fxq dotm_base "$out/$role-login-after-invalid.stdout"
done

record 0 withdraw-declaration on_a 'printf "# Withdraw builtin/base.\n" > hosts/lab.rb'
build_stage withdraw
archive=$(jq -er '.hosts[0].path' "$out/withdraw-build.stdout")
on_a "cat -- $(printf '%q' "$archive")" > "$out/withdraw.bundle"
[[ $(sha256sum < "$out/withdraw.bundle" | cut -d' ' -f1) == "$digest" ]]
size=$(wc -c < "$out/withdraw.bundle")
for role in a b; do
    record 0 "$role-withdraw-plan" dotm_target "$role" plan
    check_digest "$role-withdraw-plan"
    jq -ce --arg digest "$digest" --argjson size "$size" '
        .hosts[0] | select(any(.login_shells[]; .name == "dotm_base" and .operation == "restore" and
            .before == "/usr/bin/fish" and .after == "/usr/bin/bash")) |
        .delete_candidates | select((map(.path) | sort) ==
            ["/etc/hostname", "/etc/locale.conf", "/etc/locale.gen", "/etc/localtime",
             "/etc/ssh/sshd_config", "/etc/sysctl.d/60-dotm-system.conf",
             "/home/dotm_base_home/.config/fish/conf.d/50-dotm.fish",
             "/home/dotm_base_home/.config/fish/functions/take.fish",
             "/home/dotm_base_home/.ssh/authorized_keys"]) |
        {frame_version: 1, expect_sha256: $digest, bundle_size: $size,
         delete_decisions: map({path, fingerprint, action:
           (if (.path | startswith("/home/dotm_base_home/")) then "delete" else "keep" end)})}
    ' "$out/$role-withdraw-plan.stdout" > "$out/$role-withdraw.frame-header"
    cat "$out/$role-withdraw.frame-header" "$out/withdraw.bundle" |
        record 0 "$role-withdraw" root_guest "$role" 'dotm __target --mode apply --json'
    check_digest "$role-withdraw"
    payload=$(fixture_original_payload "$out/$role-apply.stdout" /etc/ssh/sshd_config)
    record 0 "$role-restored" root_guest "$role" "bash -s -- '$payload'" <<'GUEST'
set -euo pipefail
account=$(getent passwd dotm_base)
[[ ${account##*:} == /usr/bin/bash ]]
[[ -d /home/dotm_base_home/.ssh && ! -e /home/dotm_base_home/.ssh/authorized_keys ]]
[[ ! -e /home/dotm_base_home/.config/fish/conf.d/50-dotm.fish ]]
[[ ! -e /home/dotm_base_home/.config/fish/functions/take.fish ]]
status=0
getent passwd dotm-deploy || status=$?
[[ $status == 2 ]]
before=/var/tmp/dotm-base-before
for dest in /etc/hostname /etc/localtime /etc/locale.conf /etc/locale.gen; do
    source=$before/${dest##*/}
    rm -- "$dest"
    if [[ -e $source || -L $source ]]; then
        cp -a -- "$source" "$dest"
    fi
done
install -m "$(stat -c %a "$before/sshd_config")" "$1" /etc/ssh/sshd_config
cmp "$before/sshd_config" /etc/ssh/sshd_config
hostnamectl --no-ask-password --transient hostname ""
locale-gen
/usr/bin/sshd -t
systemctl reload sshd.service
pacman -Q dotm fish openssh
GUEST
    record 0 "$role-tools-retained" remote "$role" "pacman -Q -- ${base_tools[*]}"
    record 0 "$role-denied-user-restored" remote -l dotm_base_denied "$role" 'id -un'
    grep -Fxq dotm_base_denied "$out/$role-denied-user-restored.stdout"
    record 0 "$role-released-plan" dotm_target "$role" plan
    jq -e '.hosts[0].delete_candidates | length == 0' "$out/$role-released-plan.stdout" >/dev/null
done
record 0 b-target-after target_only
printf 'Base feature acceptance passed on both Arch guests.\n'
