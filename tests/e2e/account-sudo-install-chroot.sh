#!/usr/bin/env bash
set -euo pipefail
umask 077

# Provision a fresh, expendable Arch root with base and the same dotm package
# installed on the VM. The target needs sudo (a dependency of dotm) and no Ruby.
if [[ $# != 2 || $EUID != 0 ]] || ! systemd-detect-virt --vm --quiet; then
    echo 'Run as root in a disposable Arch VM: account-sudo-install-chroot.sh TARGET_ROOT INSTALL_APPLY_SH' >&2
    exit 2
fi
root=$(realpath -e -- "$1")
installer=$(realpath -e -- "$2")
policy=/etc/sudoers.d/50-dotm-account-sudo
[[ $root == /var/tmp/*/root && -f $root/etc/arch-release && $(stat -c %u "$root") == 0 ]]
[[ -x $root/usr/bin/visudo && ! -e $root/usr/bin/ruby && ! -S $root/run/systemd/private ]]
[[ ! -e $root$policy && ! -L $root$policy ]]
[[ $(ruby --disable-gems -rerb -e 'puts RUBY_VERSION') == 3.4.* ]]
cmp /usr/bin/dotm "$root/usr/bin/dotm"
# shellcheck source=/dev/null
source "$installer"

work=$(mktemp -d /var/tmp/dotm-account-sudo-offline.XXXXXXXX)
machine=${work##*/}
machine=${machine,,}
pid=
mounted=false
cleanup() {
    if [[ -n $pid ]]; then
        machinectl poweroff "$machine" 2>/dev/null || kill "$pid" 2>/dev/null || true
        wait "$pid" || true
    fi
    if [[ $mounted == true ]]; then umount "$root"; fi
}
trap cleanup EXIT
echo "Evidence directory $work"
pacman --root "$root" -Q dotm sudo
sha256sum /usr/bin/dotm "$root/usr/bin/dotm" "$installer"

mkdir -p "$work/workspace/hosts"
cd "$work/workspace"
export XDG_CACHE_HOME=$work/cache XDG_CONFIG_HOME=$work/config
cat > hosts/lab.rb <<'RUBY'
default_user "dotm367offline"
account target_user, comment: "Offline default account"
use_module "system/users", users: {
  "dotm367offline2" => { nopasswd: true },
  "dotm367locked" => { nopasswd: false }
}
RUBY
/usr/bin/dotm build --json --host lab > "$work/build.json"
readarray -t build_info < <(python -c 'import json, sys; d=json.load(sys.stdin)["hosts"][0]; print(d["path"]); print(d["sha256"])' < "$work/build.json")
[[ ${#build_info[@]} == 2 ]]
mount --bind "$root" "$root"
mounted=true
install_apply "$root" e30583479af39903ced3a308a069486e "${build_info[@]}" \
    > "$work/install.json" 2> "$work/install.stderr"
stat -c '%a %U:%G' "$root$policy" | grep -Fx '440 root:root'
tail -n +2 "$root$policy" | diff - <(printf '%s\n' \
    'dotm367offline ALL=(ALL:ALL) NOPASSWD: ALL' \
    'dotm367offline2 ALL=(ALL:ALL) NOPASSWD: ALL')
grep -E '^dotm367offline:[^:]*:[0-9]+:[0-9]+:Offline default account:/home/dotm367offline:' "$root/etc/passwd"
[[ -d $root/home/dotm367offline && ! -S $root/run/systemd/private ]]
chroot "$root" /usr/bin/visudo -c > "$work/visudo.stdout"

systemd-nspawn --directory="$root" --machine="$machine" --boot --private-network \
    --link-journal=no --settings=no > "$work/boot.log" 2>&1 &
pid=$!
target_command() {
    nsenter --target "$leader" --mount --pid --uts --net --root --wd=/ "$@"
}
for ((i=0; i<150; i++)); do
    leader=$(machinectl show "$machine" -p Leader --value 2>/dev/null || true)
    if [[ $leader =~ ^[1-9][0-9]*$ ]] &&
        target_command /usr/bin/systemctl is-active --quiet multi-user.target 2> "$work/readiness.err"; then
        break
    fi
    kill -0 "$pid"
    sleep .2
done
(( i < 150 ))
for user in dotm367offline dotm367offline2; do
    target_command /usr/bin/runuser -u "$user" -- /usr/bin/sudo -k -n /usr/bin/id -u |
        tee "$work/$user.uid" | grep -Fx '0'
done
target_command /usr/bin/getent passwd dotm367locked | tee "$work/dotm367locked.passwd"
if target_command /usr/bin/runuser -u dotm367locked -- /usr/bin/sudo -k -n /usr/bin/true \
    > "$work/dotm367locked.stdout" 2> "$work/dotm367locked.stderr"; then
    echo 'The opt-out account gained sudo access.' >&2
    exit 1
fi
