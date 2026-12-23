#!/usr/bin/env bash
set -euo pipefail
umask 077

[[ $# == 1 && -f $1/current/ssh_config && -S $1/current/b/vnc.sock ]] || {
    echo 'Usage: pam.sh /data/dotm/runs/<dual-run-with-desktop-b>' >&2
    exit 2
}
run=$1
out=$(mktemp -d "$run/pam.XXXXXXXX")
config=$run/current/ssh_config
qmp=$run/current/b/qmp.sock
console=$(cd -- "$(dirname -- "$0")" && pwd)/pam-console.py
password=dotmfixture23
printf 'Evidence directory %s\n' "$out"
remote() { ssh -F "$config" "$@"; }
expect() {
    local expected=$1 name=$2 code=0
    shift 2
    {
        printf '%s\t' "$name"
        printf '%q ' "$@"
        printf '\n'
    } >> "$out/commands.tsv"
    "$@" > "$out/$name.stdout" 2> "$out/$name.stderr" || code=$?
    printf '%s\t%s\t%s\n' "$name" "$expected" "$code" >> "$out/exits.tsv"
    if [[ $code != "$expected" ]]; then
        cat "$out/$name.stderr" >&2
        printf 'Expected %s for %s, observed %s\n' "$expected" "$name" "$code" >&2
        return 1
    fi
}
workspace=$(remote a 'mktemp -d /var/tmp/dotm-pam.XXXXXXXX')
from_a() { remote a "cd '$workspace' && dotm $*"; }
write_config() { remote a "cat > '$workspace/hosts/lab.rb'"; }
remote a "mkdir -p '$workspace/hosts'"
for node in a b; do
    expect 0 "version-$node" remote "$node" 'pacman -Q dotm pam; sha256sum /usr/bin/dotm'
done
cmp "$out/version-a.stdout" "$out/version-b.stdout"
expect 0 pure-b-before remote b '! command -v ruby && ! command -v git && ! findmnt -rn -t 9p,virtiofs'
remote admin-b 'sudo -n pacman -S --needed --noconfirm lightdm lightdm-gtk-greeter xfce4-session xfce4-panel xfwm4 xfdesktop xfce4-settings xfce4-appfinder sqlite xorg-server xorg-xauth xdotool xterm zsh fish python' > "$out/role-setup.log"
remote admin-b "sudo -n bash -s -- '$password' '$(cat "$run/current/runner.pub")'" <<'SETUP'
set -euo pipefail
password=$1
key=$2
install -d -m 0700 /var/lib/dotm-pam-fixture
install -d -m 0755 /usr/lib/pam.d
chmod 0600 /etc/pam.d/sshd
cp -a /etc/pam.d/{login,sshd,system-login} /var/lib/dotm-pam-fixture/
cp -a /etc/pam.d/login /usr/lib/pam.d/login
rm /etc/pam.d/login
for shell in bash zsh fish; do
    name=pam-$shell
    useradd -m -s "/usr/bin/$shell" "$name"
    printf '%s:%s\n' "$name" "$password" | chpasswd
    home=$(getent passwd "$name" | cut -d: -f6)
    install -d -o "$name" -g "$name" -m 0700 "$home/.ssh" "$home/.config/fish"
    printf '%s\n' "$key" | install -o "$name" -g "$name" -m 0600 /dev/stdin "$home/.ssh/authorized_keys"
    case "$shell" in
        bash | zsh)
            if [[ $shell == bash ]]; then profile=.bash_profile; else profile=.zprofile; fi
            cat > "$home/$profile" <<'PROFILE'
if test "$(tty)" = /dev/tty3; then
    case "$SHELL" in */bash) export PATH="$PATH:/opt/dotm/bash-profile" ;; esac
    /usr/local/bin/dotm-login-probe tty
    exit
fi
echo DOTM_SHELL_READY
PROFILE
            ;;
        fish)
            cat > "$home/.config/fish/config.fish" <<'PROFILE'
if status is-interactive
    if test (tty) = /dev/tty3
        /usr/local/bin/dotm-login-probe tty
        exit
    end
    echo DOTM_SHELL_READY
end
PROFILE
            ;;
    esac
    chown -R "$name:$name" "$home"
done
install -d /usr/local/bin /usr/share/applications /etc/lightdm/lightdm.conf.d
cat > /usr/local/bin/dotm-login-probe <<'PY'
#!/usr/bin/python
import json, os, sys
from pathlib import Path
keys = ('EDITOR', 'DOTM_SPACES', 'DOTM_EMPTY', 'DOTM_DOLLAR', 'DOTM_QUOTES', 'PATH', 'SHELL', 'XDG_SESSION_TYPE')
data = {key: os.getenv(key) for key in keys}
data['uid'] = os.getuid()
encoded = json.dumps(data, ensure_ascii=False)
if sys.argv[1:] == ['desktop']:
    (Path.home() / 'dotm-desktop-result').write_text(encoded + '\n')
elif sys.argv[1:] == ['tty']:
    assert os.ttyname(0) == '/dev/tty3'
    (Path.home() / 'dotm-tty-result').write_text(encoded + '\n')
else:
    print('DOTM_PAM_JSON=' + encoded)
PY
chmod 0755 /usr/local/bin/dotm-login-probe
cat > /usr/local/bin/dotm-pam-stage <<'PY'
#!/usr/bin/python
import json, os
from pathlib import Path
keys = ('PAM_SERVICE', 'PAM_USER', 'PAM_TTY', 'PATH', 'EDITOR')
with Path('/var/lib/dotm-pam-fixture/stage.jsonl').open('a') as output:
    output.write(json.dumps({key: os.getenv(key) for key in keys}) + '\n')
PY
chmod 0755 /usr/local/bin/dotm-pam-stage
cat > /usr/share/applications/dotm-login-probe.desktop <<'DESKTOP'
[Desktop Entry]
Type=Application
Name=dotm login probe
Exec=/usr/local/bin/dotm-login-probe desktop
Terminal=false
Categories=Utility;
DESKTOP
cat > /etc/lightdm/lightdm.conf.d/80-dotm-lab.conf <<'LIGHTDM'
[Seat:*]
greeter-session=lightdm-gtk-greeter
user-session=xfce
greeter-hide-users=true
greeter-show-manual-login=true
LIGHTDM
systemctl restart lightdm
SETUP

snapshot() {
    remote admin-b 'sudo -n bash -s' <<'SNAPSHOT'
for path in /etc/pam.d/{login,sshd,system-login,lightdm,dotm-env-session} /usr/lib/pam.d/login /var/lib/dotm/state/state.db; do
    if test -e "$path"; then sha256sum "$path"; else echo "$path absent"; fi
done
SNAPSHOT
}
expect 0 before snapshot
printf "login_env 'test-not-allowed'\n" | write_config
expect 4 rejected-service from_a apply --host lab --json
rg -q 'manual integration' "$out/rejected-service.stdout"
printf "login_env 'login'\nenv 'DOTM_UNREPRESENTABLE', 'a#b'\n" | write_config
expect 4 rejected-literal from_a apply --host lab --json
rg -q 'DOTM_UNREPRESENTABLE' "$out/rejected-literal.stdout"
expect 0 after-rejections snapshot
cmp "$out/before.stdout" "$out/after-rejections.stdout"

printf "login_env 'login'\n" | write_config
remote admin-b 'printf "session [success=1 default=ignore] pam_permit.so\nsession required pam_env.so\n" | sudo -n tee /etc/pam.d/login >/dev/null'
expect 0 jump-before snapshot
expect 4 rejected-jump from_a apply --host lab --json
rg -q 'complex or malformed PAM controls' "$out/rejected-jump.stdout"
expect 0 jump-after snapshot
cmp "$out/jump-before.stdout" "$out/jump-after.stdout"
remote admin-b 'printf "session optional pam_permit.so\n" | sudo -n tee /etc/pam.d/login >/dev/null'
expect 4 rejected-anchor from_a apply --host lab --json
rg -q 'session anchor' "$out/rejected-anchor.stdout"
remote admin-b 'sudo -n rm /etc/pam.d/login'

printf "login_env 'sshd'\n" | write_config
remote admin-b 'sudo -n cp /etc/ssh/sshd_config /var/lib/dotm-pam-fixture/sshd_config; printf "UsePAM no\n" | sudo -n tee /etc/ssh/sshd_config >/dev/null; sudo -n /usr/bin/sshd -T | grep -iqx "usepam no"'
expect 0 usepam-before snapshot
expect 4 rejected-usepam from_a apply --host lab --json
rg -q 'effective sshd UsePAM' "$out/rejected-usepam.stdout"
expect 0 usepam-after snapshot
cmp "$out/usepam-before.stdout" "$out/usepam-after.stdout"
write_config <<'RUBY'
login_env 'sshd'
use_module 'network/sshd'
env 'DOTM_PLANNED_USEPAM', 'enabled'
RUBY
expect 0 planned-usepam from_a plan --host lab --json
expect 1 planned-usepam-no-error rg -q 'effective sshd UsePAM' "$out/planned-usepam.stdout" "$out/planned-usepam.stderr"
remote admin-b 'sudo -n cp /var/lib/dotm-pam-fixture/sshd_config /etc/ssh/sshd_config'

write_config <<'RUBY'
login_env 'login', 'sshd', 'lightdm'
env 'EDITOR', 'default-editor'
env 'DOTM_SPACES', '  space = 中文  '
env 'DOTM_EMPTY', ''
env 'DOTM_DOLLAR', '$HOME ${PATH}'
env 'DOTM_QUOTES', %q{'quote' "double" back\slash}
env 'PATH', prepend: ['/opt/dotm/system']
for_user 'pam-bash' do
  env 'EDITOR', 'bash-editor'
  env 'PATH', append: ['/opt/dotm/bash']
end
for_user 'pam-zsh' do
  env 'EDITOR', 'zsh-editor'
end
RUBY
# Establish a real SSH session before applying. The same shell must survive publication.
ssh -F "$config" -l pam-fish b 'echo ready; sleep 3; echo retained' > "$out/prior-session.log" &
prior=$!
for _ in {1..20}; do grep -q '^ready$' "$out/prior-session.log" && break; sleep .1; done
grep -q '^ready$' "$out/prior-session.log"
expect 0 plan-text from_a plan --host lab
rg -q 'PAM login environment is available to new sessions' "$out/plan-text.stdout"
expect 0 plan from_a plan --host lab --json
rg -q 'PAM login environment is available to new sessions' "$out/plan.stdout"
expect 0 apply from_a apply --host lab --json
wait "$prior"
grep -q '^retained$' "$out/prior-session.log"
expect 0 durable-layout remote admin-b 'sudo -n bash -s' <<'VERIFY'
set -euo pipefail
fixture=/var/lib/dotm-pam-fixture
cmp "$fixture/login" /usr/lib/pam.d/login
cmp "$fixture/sshd" /etc/pam.d/sshd.bak
cmp "$fixture/system-login" /etc/pam.d/system-login
sed '/^# BEGIN dotm login environment$/,/^# END dotm login environment$/d' /etc/pam.d/login | cmp "$fixture/login"
test "$(stat -c '%u:%g %a' /etc/pam.d/login)" = '0:0 644'
for file in /etc/pam.d/sshd /etc/pam.d/sshd.bak; do
    test "$(stat -c '%u:%g %a' "$file")" = '0:0 600'
done
test ! -e /etc/dotm/.current/environment
for dir in /etc/security/dotm /etc/security/dotm/users; do
    test "$(stat -c '%u:%g %a' "$dir")" = '0:0 755'
done
for file in /etc/pam.d/dotm-env-session /etc/security/dotm/{system.env,system.conf,users/*.env,users/*.conf}; do
    test "$(stat -c '%u:%g %a' "$file")" = '0:0 644'
done
grep -qx 'session substack dotm-env-session' /etc/pam.d/login
awk '/pam_env.so/ && $0 !~ /user_readenv=0/ { exit 1 }' /etc/pam.d/dotm-env-session
sqlite3 /var/lib/dotm/state/state.db 'SELECT service,path,length(digest),installed FROM pam_blocks ORDER BY service;'
VERIFY
printf 'lightdm|/etc/pam.d/lightdm|64|1\nlogin|/etc/pam.d/login|64|1\nsshd|/etc/pam.d/sshd|64|1\n' | cmp - "$out/durable-layout.stdout"

remote admin-b 'printf "\nsession optional pam_exec.so type=open_session /usr/local/bin/dotm-pam-stage\n" | sudo -n tee -a /etc/pam.d/login >/dev/null'
expect 0 hand-edit-before remote admin-b 'stat -c %i /etc/pam.d/login; sha256sum /etc/pam.d/login'
expect 0 apply-repeat from_a apply --host lab --json
expect 0 hand-edit-after remote admin-b 'stat -c %i /etc/pam.d/login; sha256sum /etc/pam.d/login'
cmp "$out/hand-edit-before.stdout" "$out/hand-edit-after.stdout"

remote admin-b 'sudo -n systemctl start getty@tty3.service'
for shell in bash zsh fish; do
    expect 0 "console-$shell" python3 "$console" tty "$qmp" "pam-$shell" "$password"
    for _ in {1..12}; do
        if remote -l "pam-$shell" b 'test -s ~/dotm-tty-result'; then break; fi
        sleep 1
    done
    expect 0 "tty-$shell" remote -l "pam-$shell" b 'cat ~/dotm-tty-result'
    expect 0 "ssh-$shell" python3 "$console" session "$config" "pam-$shell"
    expect 0 "direct-$shell" remote -l "pam-$shell" b /usr/bin/printenv EDITOR
    expect 0 "direct-probe-$shell" remote -l "pam-$shell" b /usr/local/bin/dotm-login-probe
    expect 0 "uid-$shell" remote -l "pam-$shell" b id -u
done
expect 0 pam-stage remote admin-b 'sudo -n cat /var/lib/dotm-pam-fixture/stage.jsonl'

greeter=$(remote admin-b 'loginctl list-sessions --no-legend' | awk '$3=="lightdm" && $4=="seat0" {print $1}')
remote admin-b "sudo -n loginctl activate '$greeter'"
sleep 1
expect 0 greeter-image python3 "$console" screen "$qmp" "$out/greeter.png"
expect 0 lightdm-login python3 "$console" login "$qmp" pam-bash "$password"
for _ in {1..30}; do
    if remote admin-b 'loginctl list-sessions --no-legend | grep -Eq "pam-bash +seat0"'; then break; fi
    sleep 1
done
expect 0 actual-desktop remote admin-b 'loginctl list-sessions --no-legend | grep -E "pam-bash +seat0"; sudo -n journalctl -b -u lightdm --no-pager | grep "session opened for user pam-bash"'
for _ in {1..15}; do
    if remote admin-b 'pgrep -u pam-bash -x xfce4-panel >/dev/null'; then break; fi
    sleep 1
done
expect 0 menu-open remote admin-b 'sudo -n /usr/bin/runuser -u pam-bash -- env DISPLAY=:0 XAUTHORITY=/home/pam-bash/.Xauthority xdotool key alt+F3'
sleep 1
expect 0 menu-search remote admin-b 'sudo -n /usr/bin/runuser -u pam-bash -- env DISPLAY=:0 XAUTHORITY=/home/pam-bash/.Xauthority xdotool type "dotm login probe"'
sleep 1
expect 0 menu-image python3 "$console" screen "$qmp" "$out/menu.png"
expect 0 menu-launch remote admin-b 'sudo -n /usr/bin/runuser -u pam-bash -- env DISPLAY=:0 XAUTHORITY=/home/pam-bash/.Xauthority xdotool key Return'
for _ in {1..15}; do
    if remote -l pam-bash b 'test -s ~/dotm-desktop-result'; then break; fi
    sleep 1
done
expect 0 desktop-probe remote -l pam-bash b 'cat ~/dotm-desktop-result'

python3 - "$out" <<'PY'
import json, sys
from pathlib import Path
root=Path(sys.argv[1]); stage=[json.loads(line) for line in (root/'pam-stage.stdout').read_text().splitlines()]
for shell, editor in [('bash','bash-editor'),('zsh','zsh-editor'),('fish','default-editor')]:
    expected_uid=int((root/f'uid-{shell}.stdout').read_text())
    assert (root/f'direct-{shell}.stdout').read_text().strip() == editor
    for mode in ['tty','ssh','direct-probe']:
        raw=(root/f'{mode}-{shell}.stdout').read_text().removeprefix('DOTM_PAM_JSON=')
        data=json.loads(raw)
        assert data['EDITOR'] == editor and data['uid'] == expected_uid, (mode, data)
        assert data['SHELL'].endswith('/'+shell), data
        assert data['DOTM_EMPTY'] == '' and data['DOTM_SPACES'] == '  space = 中文  ', data
        assert data['DOTM_DOLLAR'] == '$HOME ${PATH}' and data['DOTM_QUOTES'] == '\'quote\' "double" back\\slash', data
    item=next(entry for entry in stage if entry['PAM_SERVICE'] == 'login' and entry['PAM_USER'] == f'pam-{shell}')
    assert item['PAM_TTY'] == '/dev/tty3' and item['EDITOR'] == editor, item
    assert item['PATH'].startswith('/opt/dotm/system:'), item
    assert item['PATH'].endswith(':/opt/dotm/bash') == (shell=='bash'), item
    shell_path=json.loads((root/f'tty-{shell}.stdout').read_text())['PATH']
    print(shell, 'PAM PATH',item['PATH'],'shell PATH',shell_path)
    if shell == 'bash':
        assert '/opt/dotm/bash-profile' not in item['PATH'].split(':')
        assert shell_path.endswith(':/opt/dotm/bash-profile'), shell_path
desktop=json.loads((root/'desktop-probe.stdout').read_text())
assert desktop['EDITOR']=='bash-editor' and desktop['XDG_SESSION_TYPE']=='x11' and desktop['uid']==int((root/'uid-bash.stdout').read_text()),desktop
PY

remote admin-b 'sudo -n cp /etc/pam.d/login /var/lib/dotm-pam-fixture/good-login; sudo -n sed -i "s/^session substack dotm-env-session$/session optional pam_permit.so/" /etc/pam.d/login'
expect 0 tampered-before snapshot
expect 4 rejected-tamper from_a apply --host lab --json
rg -q 'PAM managed marker is modified' "$out/rejected-tamper.stdout"
expect 0 tampered-after snapshot
cmp "$out/tampered-before.stdout" "$out/tampered-after.stdout"
remote admin-b 'sudo -n cp /var/lib/dotm-pam-fixture/good-login /etc/pam.d/login'
expect 0 pure-b-after remote b '! command -v ruby && ! command -v git && ! findmnt -rn -t 9p,virtiofs'
printf 'Arch PAM TTY, SSH and LightDM desktop acceptance passed. Both QEMU guests remain active.\n'
