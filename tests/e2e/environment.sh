#!/usr/bin/env bash
# Remote shell assignments are expanded by the Arch guest.
# shellcheck disable=SC2016
set -euo pipefail
umask 077

[[ $# == 1 && -f $1/current/ssh_config ]] || {
    echo 'Usage: environment.sh /data/dotm/runs/<dual-run>' >&2
    exit 2
}
run=$1
out=$(mktemp -d "$run/environment.XXXXXXXX")
config=$run/current/ssh_config
printf 'Environment evidence %s\n' "$out"
remote() { ssh -T -F "$config" -o ControlPath=none "$@"; }
expect() {
    local wanted=$1 label=$2 code=0
    shift 2
    {
        printf '%s\t' "$label"
        printf '%q ' "$@"
        printf '\n'
    } >> "$out/commands.tsv"
    "$@" > "$out/$label.stdout" 2> "$out/$label.stderr" || code=$?
    printf '%s\t%s\t%s\n' "$label" "$wanted" "$code" >> "$out/exits.tsv"
    if [[ $wanted != "$code" ]]; then
        cat "$out/$label.stdout" "$out/$label.stderr" >&2
        printf 'Expected exit %s for %s, observed %s\n' "$wanted" "$label" "$code" >&2
        return 1
    fi
}

repo=$(remote a 'mktemp -d /var/tmp/dotm-env21.XXXXXXXX')
fixture=/var/tmp/dotm-env21-${out##*.}
from_a() { remote a "cd '$repo' && $1"; }
expect 0 a-build-id remote a 'uname -r; pacman -Q dotm; sha256sum /usr/bin/dotm; ruby --disable-gems -rerb -e "puts RUBY_VERSION"'
expect 0 b-build-id remote b 'uname -r; pacman -Q dotm; sha256sum /usr/bin/dotm'
expect 0 b-pure-before remote b '! command -v ruby && ! command -v git && ! findmnt -rn -t 9p,virtiofs'
for node in a b; do
    remote "admin-$node" "sudo -n bash -s -- '$fixture'" <<'ADMIN'
set -euo pipefail
probe="$1"
install -d -m 755 "$probe"
if ! getent passwd bob >/dev/null; then useradd -m -d /srv/dotm-env21-bob bob; fi
python3 - "$probe" <<'PY'
import pathlib, sys
p = pathlib.Path(sys.argv[1], 'probe.py')
p.write_text('''import json, os, pathlib, sys
keys = ('PATH', 'HOME', 'USER', 'LOGNAME', 'EDITOR', 'EMPTY', 'LITERAL', 'DOTM_ALICE', 'DOTM_BOB', 'UNCHECKED')
result = dict(uid=os.getuid(), gid=os.getgid(), cwd=os.getcwd(), argv=sys.argv[1:], variables={k: os.getenv(k) for k in keys})
if len(sys.argv) > 1 and sys.argv[1] == '--action':
    pathlib.Path('env21-action.json').write_text(json.dumps(result))
else:
    print(json.dumps(result))
''')
p.chmod(0o644)
PY
ADMIN
    expect 0 "${node}-nss" remote "$node" 'getent passwd alice; getent passwd bob'
done

remote a "bash -s -- '$repo' '$fixture'" <<'SETUP'
set -euo pipefail
cd "$1"
mkdir -p hosts features
cat > features/leaf.rb <<'RUBY'
env "PATH", prepend: ["/same", mklast("/tail"), "/ordinary"], append: ["/post"]
env "EDITOR", mkdefault("fallback")
env "EMPTY", ""
RUBY
cat > features/outer.rb <<'RUBY'
feature "leaf"
env "PATH", prepend: [mkfirst("/first"), "/same"], append: ["/ordinary", "/post"]
env "EDITOR", "outer"
RUBY
cat > hosts/lab.rb <<'RUBY'
feature "outer"
env "EDITOR", "vim"
env "LITERAL", %q{ 空#='"\$HOME }
ensure_user "newenv21"
for_user "newenv21" do
  env "EDITOR", "new-account"
end
for_user "alice" do
  env "EDITOR", "nvim"
  env "DOTM_ALICE", "only-alice"
  env "PATH", prepend: ["/alice/pre", "/same"], append: ["/alice/post"]
  file "~/env21-trigger", content: "action trigger"
RUBY
printf '  action "user-env21", watch: ["~/env21-trigger"], command: ["/usr/bin/python3", "%s/probe.py", "--action", "", "two words", "半"]\n' "$2" >> hosts/lab.rb
cat >> hosts/lab.rb <<'RUBY'
end
for_user "bob" do
  env "DOTM_BOB", "only-bob"
  env "PATH", ["/bob/replaced", "/usr/bin"]
end
RUBY
SETUP

for node in a b; do
    expect 0 "${node}-missing-inherits" remote "admin-$node" \
        "sudo -n /usr/bin/runuser -u alice -- /usr/bin/env PATH=:/before::/usr/bin:/before: UNCHECKED=untouched /usr/bin/dotm env exec -- /usr/bin/python3 '$fixture/probe.py'"
done
expect 0 build from_a 'dotm build --host lab'
expect 0 plan-b from_a 'dotm plan --host lab --sudo --json'
expect 0 apply-b from_a 'dotm apply --host lab --sudo --json'
expect 0 set-a-host remote admin-a 'sudo -n /usr/bin/dotm config set host lab'
expect 0 apply-a from_a 'dotm apply --sudo --json'

for node in a b; do
    remote "admin-$node" "sudo -n bash -s -- '$fixture'" <<'CHECK' > "$out/$node-files.log"
set -euo pipefail
system=/etc/dotm/environment/exec.json
stat -c '%a %u %g %n' "$system"
[[ $(stat -c '%a:%u:%g' "$system") == 644:0:0 ]]
for name in alice bob newenv21; do
    home=$(getent passwd "$name" | cut -d: -f6)
    snapshot="$home/.local/state/dotm/environment.json"
    stat -c '%a %u %g %n' "$snapshot"
    [[ $(stat -c '%a:%u:%g' "$snapshot") == "600:$(id -u "$name"):$(id -g "$name")" ]]
done
CHECK
    for user in alice bob; do
        expect 0 "$node-$user" remote "admin-$node" \
            "sudo -n /usr/bin/runuser -u $user -- /usr/bin/env HOME=/fake USER=fake XDG_STATE_HOME=/wrong PATH=/usr/local/sbin:/usr/local/bin:/usr/bin UNCHECKED=untouched /usr/bin/dotm env exec -- /usr/bin/python3 '$fixture/probe.py' '' 'two words' '半'"
    done
    expect 0 "$node-action" remote "admin-$node" \
        'home=$(getent passwd alice | cut -d: -f6); sudo -n /usr/bin/runuser -u alice -- cat "$home/env21-action.json"'
    expect 0 "$node-exit-signal" remote "admin-$node" 'sudo -n /usr/bin/runuser -u alice -- /usr/bin/python3 -c '\''import signal,subprocess; c=["/usr/bin/dotm","env","exec","--","/usr/bin/python3","-c"]; assert subprocess.run(c+["raise SystemExit(19)"]).returncode == 19; assert subprocess.run(c+["import os,signal; os.kill(os.getpid(),signal.SIGTERM)"]).returncode == -signal.SIGTERM'\'''
done

remote admin-b "sudo -n bash -s -- '$fixture'" <<'FAULT'
set -euo pipefail
home=$(getent passwd alice | cut -d: -f6)
file="$home/.local/state/dotm/environment.json"
mv "$file" "$file.good"
FAULT
expect 0 b-missing-user remote admin-b \
    "sudo -n /usr/bin/runuser -u alice -- /usr/bin/env PATH=/usr/bin /usr/bin/dotm env exec -- /usr/bin/python3 '$fixture/probe.py'"
remote admin-b 'home=$(getent passwd alice | cut -d: -f6); sudo -n /usr/bin/runuser -u alice -- sh -c '\''umask 077; printf invalid > "$1"'\'' sh "$home/.local/state/dotm/environment.json"'
expect 1 b-bad-user remote admin-b 'sudo -n /usr/bin/runuser -u alice -- /usr/bin/dotm env exec -- /usr/bin/true'
remote admin-b 'home=$(getent passwd alice | cut -d: -f6); sudo -n mv -- "$home/.local/state/dotm/environment.json.good" "$home/.local/state/dotm/environment.json"'
expect 0 b-pure-after remote b '! command -v ruby && ! command -v git && ! findmnt -rn -t 9p,virtiofs'

from_a 'cp hosts/lab.rb hosts/lab.valid; printf "\nenv \x27EDITOR\x27, mkforce(\x27a\x27)\nenv \x27EDITOR\x27, mkforce(\x27b\x27)\n" >> hosts/lab.rb'
expect 4 conflict-b from_a 'dotm plan --host lab --sudo --json'
from_a 'mv hosts/lab.valid hosts/lab.rb; cp hosts/lab.rb hosts/lab.valid; printf "\nenv \x27PATH\x27, prepend: [\x27invalid\x27]\n" >> hosts/lab.rb'
expect 2 invalid-build from_a 'dotm build --host lab'
from_a 'mv hosts/lab.valid hosts/lab.rb'

expect 0 b-path-inherited-empty-entries remote admin-b \
    'sudo -n /usr/bin/runuser -u alice -- /usr/bin/env PATH=:/usr/bin:: /usr/bin/dotm env exec -- /usr/bin/printenv PATH'
remote a "bash -s -- '$repo'" <<'EDGE'
set -euo pipefail
cd "$1"
cp hosts/lab.rb hosts/lab.valid
sed -i -e '/\/alice\/pre/d' -e 's/action trigger/append trigger/' hosts/lab.rb
cat >> hosts/lab.rb <<'RUBY'
env "PATH", []
for_user "alice" do
  env "PATH", append: ["/edge/only"]
end
RUBY
EDGE
expect 0 apply-empty-system-append from_a 'dotm apply --host lab --sudo --json'
expect 0 b-path-append-after-empty-system remote admin-b \
    'sudo -n /usr/bin/runuser -u alice -- /usr/bin/dotm env exec -- /usr/bin/printenv PATH'
expect 0 b-action-append-after-empty-system remote admin-b \
    'home=$(getent passwd alice | cut -d: -f6); sudo -n /usr/bin/runuser -u alice -- cat "$home/env21-action.json"'
from_a 'sed -i -e "s/append trigger/prepend trigger/" -e "s@append: \[\"/edge/only\"\]@prepend: [\"/edge/before\"]@" hosts/lab.rb'
expect 0 apply-empty-system-prepend from_a 'dotm apply --host lab --sudo --json'
expect 0 b-path-prepend-before-empty-system remote admin-b \
    'sudo -n /usr/bin/runuser -u alice -- /usr/bin/dotm env exec -- /usr/bin/printenv PATH'
expect 0 b-action-prepend-before-empty-system remote admin-b \
    'home=$(getent passwd alice | cut -d: -f6); sudo -n /usr/bin/runuser -u alice -- cat "$home/env21-action.json"'
from_a 'mv hosts/lab.valid hosts/lab.rb'
expect 0 restore-original-environment from_a 'dotm apply --host lab --sudo --json'

python3 - "$out" <<'PY'
import json, pathlib, sys
out = pathlib.Path(sys.argv[1])
read = lambda name: json.loads((out / (name + '.stdout')).read_text())
base = ['/usr/local/sbin', '/usr/local/bin', '/usr/bin']
path = ':'.join(['/alice/pre', '/same', '/first', '/ordinary', '/tail', *base, '/post', '/alice/post'])
for node in ('a', 'b'):
    nss = [line.split(':') for line in (out / (node+'-nss.stdout')).read_text().splitlines()]
    before = read(node+'-missing-inherits')['variables']
    assert (before['PATH'], before['EDITOR'], before['UNCHECKED']) == (':/before::/usr/bin:/before:', None, 'untouched')
    alice, bob = (read(f'{node}-{name}') for name in ('alice', 'bob'))
    assert [alice['uid'], bob['uid']] == [int(account[2]) for account in nss]
    assert alice['argv'] == bob['argv'] == ['', 'two words', '半']
    av, bv = alice['variables'], bob['variables']
    assert av['EDITOR'] == 'nvim' and bv['EDITOR'] == 'vim'
    assert av['DOTM_ALICE'] == 'only-alice' and bv['DOTM_ALICE'] is None
    assert bv['DOTM_BOB'] == 'only-bob' and av['DOTM_BOB'] is None
    assert av['EMPTY'] == bv['EMPTY'] == ''
    assert av['LITERAL'] == bv['LITERAL'] == ' 空#=\'"\\$HOME '
    assert av['PATH'] == path and bv['PATH'] == '/bob/replaced:/usr/bin'
    assert av['UNCHECKED'] == bv['UNCHECKED'] == 'untouched'
    action = read(node+'-action')
    assert action['uid'] == int(nss[0][2]) and action['gid'] == int(nss[0][3]) and action['cwd'] == nss[0][5]
    assert action['argv'] == ['--action', '', 'two words', '半']
    identity = ('HOME', 'USER', 'LOGNAME')
    assert tuple(action['variables'][key] for key in identity) == (nss[0][5], 'alice', 'alice')
    for key in ('PATH', 'EDITOR', 'EMPTY', 'LITERAL', 'DOTM_ALICE', 'DOTM_BOB'):
        assert action['variables'][key] == av[key], (key, action, alice)
plan = read('plan-b')['hosts'][0]
assert any(dep['account'] == 'newenv21' for dep in plan['deferred_resources'])
assert any(env['account'] == 'alice' and any(v['name']=='EDITOR' and v['after']=='nvim' and v['sources'] for v in env['variables']) for env in plan['environment'])
assert read('apply-b')['hosts'][0]['bundle_sha256'] == read('apply-a')['hosts'][0]['bundle_sha256']
missing = read('b-missing-user')['variables']
assert missing['EDITOR'] == 'vim' and missing['DOTM_ALICE'] is None
assert '/srv/home/alice/.local/state/dotm/environment.json' in (out/'b-bad-user.stderr').read_text()
assert len(read('conflict-b')['hosts'][0]['errors'][0]['sources']) == 2
assert 'invalid PATH' in (out/'invalid-build.stderr').read_text()
inherited = '/alice/pre:/same:/first:/ordinary:/tail::/usr/bin:::/post:/alice/post'
assert (out/'b-path-inherited-empty-entries.stdout').read_text() == inherited + '\n'
assert (out/'b-path-append-after-empty-system.stdout').read_text() == '/edge/only\n'
assert (out/'b-path-prepend-before-empty-system.stdout').read_text() == '/edge/before\n'
assert read('b-action-append-after-empty-system')['variables']['PATH'] == '/edge/only'
assert read('b-action-prepend-before-empty-system')['variables']['PATH'] == '/edge/before'
PY
printf 'Verified system and per-UID snapshots, argv, literal bytes, PATH, user actions, diagnostics, and direct signal propagation. Both Arch guests remain active.\n'
