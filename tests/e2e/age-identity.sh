#!/usr/bin/env bash
set -Eeuo pipefail
umask 077

# Run on the KVM host after installing the same Arch package on two fresh guests.
[[ $# == 1 && -f $1/current/ssh_config ]] || {
    echo 'Usage: age-identity.sh /data/dotm/runs/<dual-run>' >&2
    exit 2
}
run=$1
out=$(mktemp -d "$run/age-identity.XXXXXXXX")
tag=${out##*/}
config=$run/current/ssh_config
base=/var/tmp/$tag
trap 'printf "Stopped at line %s. Evidence in %s\n" "$LINENO" "$out" >&2' ERR
printf 'Evidence directory %s\n' "$out"

remote() { ssh -T -F "$config" "$@"; }
repo=$(remote a mktemp -d /var/tmp/age-workspace.XXXXXXXX)
on_a() { remote a "cd '$repo' && $1"; }
on_b() { remote admin-b "$@"; }
step() {
    local expected=$1 label=$2 status=0
    shift 2
    printf '%s\t' "$label" >> "$out/status"
    "$@" >"$out/$label.stdout" 2>"$out/$label.stderr" || status=$?
    printf '%s\t%s\n' "$expected" "$status" >> "$out/status"
    if [[ $status != "$expected" ]]; then
        cat "$out/$label.stderr" >&2
        return 1
    fi
}

build='sha256sum /usr/bin/dotm && pacman -Q dotm && dotm --version'
role='! command -v git && ! findmnt -rn -t 9p,virtiofs && test ! -e .git && test ! -e hosts && test ! -e hosts.rb'
step 0 build-a on_a "$build"
step 0 build-b on_b "$build"
cmp "$out/build-a.stdout" "$out/build-b.stdout"
step 0 role-before on_b "$role"
step 0 installer-tools-a remote admin-a 'pacman -Q age || sudo -n pacman -Sy --needed --noconfirm age'
step 0 workspace on_a 'mkdir -p hosts && touch hosts/lab.rb'
management=$(remote a 'umask 077; mktemp -d /dev/shm/dotm-age-management.XXXXXXXX')
step 0 terminal-driver remote a "cat > '$management/age-pty.py'" < "$(dirname "$0")/age-pty.py"
step 0 key-init on_a "XDG_DATA_HOME='$management/data' dotm secret key init --identity '$management/keys.txt' &&
    test ! -e '$management/data/dotm/identity.age'"
step 0 get-public on_a 'dotm secret key public'
step 0 key-export on_a "python3 '$management/age-pty.py' 2 dotm secret key export '$management/export.age' \
    --identity '$management/keys.txt'"
step 0 key-decrypt remote a "umask 077; python3 '$management/age-pty.py' 1 age --decrypt \
    -o '$management/export.txt' '$management/export.age' &&
    cmp '$management/keys.txt' '$management/export.txt'"
step 0 key-compare remote a "age-keygen -y '$management/keys.txt'"
cmp "$out/get-public.stdout" "$out/key-compare.stdout"
step 0 system-key-a remote admin-a "sudo -n test ! -e /etc/dotm/.current/age.txt &&
    sudo -n install -D -o root -g root -m 0600 '$management/keys.txt' /etc/dotm/.current/age.txt"
remote a "cat '$management/keys.txt'" |
    step 0 key-b on_b 'sudo -n install -D -o root -g root -m 0600 /dev/stdin /etc/dotm/.current/age.txt'
step 0 key-alternative remote a "umask 077; age-keygen -o '$management/wrong.txt'"
remote a "cat '$management/wrong.txt'" |
    step 0 wrong-key-b on_b 'sudo -n install -o root -g root -m 0600 /dev/stdin /etc/dotm/.current/wrong.txt'
step 0 fixture-b on_b "sudo -n bash -s -- '$base'" <<'BASH'
set -euo pipefail
source "$(dirname "$0")/original-fixture.sh"
base=$1
useradd -Um bob
install -d -m 0755 "$base"
printf 'prior content\n' > "$base/host.conf"
test "$(stat -c '%U:%G:%a' /etc/dotm/.current/age.txt)" = root:root:600
BASH
step 0 fixture-a on_a "bash -s -- '$base' '$tag'" <<'BASH'
set -euo pipefail
base=$1 tag=$2
cat > hosts/lab.rb <<RUBY
file '$base/host.conf', content: secret('@/secrets/wifi-password.age'), mode: 0o600
for_user('alice') { file '~/$tag.conf', content: secret('@/secrets/alice.age'), mode: 0o600 }
for_user('bob') { file '~/$tag.conf', content: secret('@/secrets/bob.age'), mode: 0o600 }
for_user('runner') { file '~/$tag.conf', content: secret('@/secrets/fallback.age'), mode: 0o600 }
RUBY
printf 'fixture-host-63\0\377' | dotm secret encrypt secrets/wifi-password.age
printf 'fixture-alice-63' | dotm secret encrypt secrets/alice.age
printf 'fixture-bob-63' | dotm secret encrypt secrets/bob.age
printf 'fixture-fallback-63' | dotm secret encrypt secrets/fallback.age
printf 'fixture-unused-63' | dotm secret encrypt secrets/unused.age
cat > hosts/desktop.rb <<RUBY
for_user('alice') { file '~/$tag.conf', content: secret('@/secrets/wifi-password.age'), mode: 0o600 }
RUBY
BASH
step 0 default-key-a on_a "dotm secret decrypt secrets/wifi-password.age |
    cmp - <(printf 'fixture-host-63\0\377')"
step 0 installer-default-key-a remote admin-a "sudo -n bash -s -- '$management' '$repo'" <<'BASH'
set -euo pipefail
umask 077
management=$1 repo=$2
scratch=$management/installer-check
terminal=$management/age-pty.py
export XDG_DATA_HOME=$scratch/installer-data
installer=$scratch/install-lab.sh
legacy=$XDG_DATA_HOME/dotm/identity.age
mkdir -p "$XDG_DATA_HOME/dotm" "$scratch/other-repo/hosts" "$scratch/install-repo/hosts"

cd "$scratch/other-repo"
touch hosts/other.rb
dotm secret key import "$management/wrong.txt" --identity "$scratch/other.txt"
python3 "$terminal" 2 dotm secret key export "$legacy" --identity "$scratch/other.txt"
legacy_digest=$(sha256sum < "$legacy")

cd "$scratch/install-repo"
install -D -m 0600 "$repo/keys/dotm.pub" keys/dotm.pub
install -D -m 0600 "$repo/secrets/wifi-password.age" secrets/wifi-password.age
cat > hosts/lab.rb <<'RUBY'
disks do
  disk :system, device: :runtime, preset: :gpt_btrfs
end
file '/etc/dotm-install-fixture', content: secret('@/secrets/wifi-password.age'), mode: 0o600
RUBY
python3 "$terminal" 2 dotm installer script --host lab --output "$installer"
test "$(stat -c '%U:%G:%a' "$installer")" = root:root:700
test "$(sha256sum < "$legacy")" = "$legacy_digest"
python3 "$terminal" 1 bash "$installer" plan --online --unlock |
    tee "$scratch/installer-preview.log"
grep -Fq '工作区私钥与引用密文: 已验证' "$scratch/installer-preview.log"
BASH
step 0 second-host on_a 'dotm build --host desktop'
step 0 build on_a 'dotm build --json --host lab'
digest=$(python3 -c 'import json,sys; print(json.load(sys.stdin)["hosts"][0]["sha256"])' < "$out/build.stdout")
bundle=$(python3 -c 'import json,shlex,sys; print(shlex.quote(json.load(sys.stdin)["hosts"][0]["path"]))' < "$out/build.stdout")
on_a "cat -- $bundle" > "$out/bundle.dotm"
[[ $(sha256sum "$out/bundle.dotm" | cut -d' ' -f1) == "$digest" ]]
python3 - "$out/bundle.dotm" "$digest" > "$out/frame" <<'PY'
import json, pathlib, sys
bundle = pathlib.Path(sys.argv[1]).read_bytes()
header = dict(frame_version=1, expect_sha256=sys.argv[2], bundle_size=len(bundle),
              delete_decisions=[])
sys.stdout.buffer.write(json.dumps(header).encode() + b"\n" + bundle)
PY

state() { on_b "sudo -n sha256sum /var/lib/dotm/state/state.db '$base/host.conf'"; }
step 0 initial-state state
key=/etc/dotm/.current/age.txt
step 0 missing-key on_b "sudo -n mv '$key' '$key.saved'"
step 3 plan-missing on_a "dotm plan --host lab --bundle '$digest' --json"
step 0 linked-key on_b "sudo -n ln -s '${key##*/}.saved' '$key'"
step 3 apply-linked on_a "dotm apply --host lab --bundle '$digest' --json"
step 0 wrong-key on_b "sudo -n rm '$key' && sudo -n cp -p /etc/dotm/.current/wrong.txt '$key'"
step 3 apply-wrong on_a "dotm apply --host lab --bundle '$digest' --json"
step 0 two-keys on_b "sudo -n bash -c 'cat /etc/dotm/.current/wrong.txt >> $key; cat $key.saved >> $key'"
step 3 apply-multiple on_a "dotm apply --host lab --bundle '$digest' --json"
step 0 blocked-state state
cmp "$out/initial-state.stdout" "$out/blocked-state.stdout"
step 0 restore-key on_b "sudo -n mv -T '$key.saved' '$key'"
receive="sudo -n env HOME='$base/override' XDG_DATA_HOME='$base/override' dotm"
step 0 plan on_b "$receive __target --mode plan --json" < "$out/frame"
step 0 apply on_b "$receive __target --mode apply --json" < "$out/frame"
python3 - "$out/plan.stdout" "$out/apply.stdout" "$base/host.conf" "$digest" <<'PY'
import json, pathlib, sys
plan, applied = (json.loads(pathlib.Path(path).read_bytes())["hosts"][0] for path in sys.argv[1:3])
assert plan["bundle_sha256"] == applied["bundle_sha256"] == sys.argv[4]
change = next(c for c in plan["changes"] if c["path"] == sys.argv[3])
assert {"attribute": "content", "before": "redacted", "after": "redacted"} in change["diff"]
assert applied["status"] == "succeeded"
PY
payload=$(fixture_original_payload "$out/apply.stdout" "$base/host.conf")
step 0 inspect on_b "sudo -n bash -s -- '$base' '$tag' '$payload'" <<'BASH'
set -euo pipefail
base=$1 tag=$2
cmp "$base/host.conf" <(printf 'fixture-host-63\0\377')
cmp <(dotm secret decrypt "$3") <(printf 'prior content\n')
for user in alice bob runner; do
    account_home=$(getent passwd "$user" | cut -d: -f6)
    file=$account_home/$tag.conf
    suffix=$user
    if [[ $user == runner ]]; then suffix=fallback; fi
    cmp "$file" <(printf 'fixture-%s-63' "$suffix")
    test "$(stat -c '%U:%a' "$file")" = "$user:600"
done
! grep -aEq 'fixture-(host|alice|bob|fallback|unused)-63' /var/lib/dotm/state/state.db
BASH
on_a 'cat secrets/alice.age' |
    step 0 alice-ciphertext on_b "sudo -n install -o alice -g alice -m 0600 /dev/stdin '$base/alice.age'"
step 0 user-cannot-read-target-key on_b "sudo -n bash -s -- '$base'" <<'BASH'
set -euo pipefail
base=$1
if runuser -u alice -- dotm secret decrypt "$base/alice.age" > /dev/null; then
    echo 'Unprivileged decrypt unexpectedly read the target key' >&2
    exit 1
fi
dotm secret decrypt "$base/alice.age" | cmp - <(printf 'fixture-alice-63')
BASH
step 0 remove-system-key-a remote admin-a 'sudo -n rm /etc/dotm/.current/age.txt'
step 0 remove-key-fixtures remote admin-a "sudo -n rm -rf '$management'"
step 0 ssh-replay on_a "dotm apply --host lab --bundle '$digest' --json"
step 0 role-after on_b "$role"
if rg -a -l 'fixture-(host|alice|bob|fallback|unused)-63' "$out"/*.stdout "$out"/*.stderr; then
    echo 'Sensitive fixture content leaked to evidence' >&2
    exit 1
fi
printf 'Verified bundle %s\n' "$digest"
