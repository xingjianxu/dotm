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
role='! command -v ruby && ! command -v git && ! findmnt -rn -t 9p,virtiofs && test ! -e .git && test ! -e hosts && test ! -e hosts.rb'
step 0 build-a on_a "$build"
step 0 build-b on_b "$build"
cmp "$out/build-a.stdout" "$out/build-b.stdout"
step 0 role-before on_b "$role"
step 0 fixture-b on_b "sudo -n bash -s -- '$base'" <<'BASH'
set -euo pipefail
base=$1
useradd -Um bob
install -d -m 0755 "$base" "$base/keys"
dotm config set host_age_identity "$base/keys/host.key"
dotm config set user_age_identities.alice "$base/keys/alice.key"
dotm config set user_age_identities.bob "$base/keys/bob.key"
dotm key init --system
test "$(stat -c '%a' "$base/keys/host.key")" = 600
for user in alice bob; do
    dotm key init -i "$base/keys/$user.key" > "$base/$user.pub"
    chown "$user:$user" "$base/keys/$user.key"
    runuser -u "$user" -- dotm key public | cmp - "$base/$user.pub"
    cat "$base/$user.pub"
done
xdg=$base/interactive
install -d -o alice -g alice "$xdg"
runuser -u alice -- env XDG_CONFIG_HOME="$xdg" dotm config set age_identity "$xdg/other.key"
runuser -u alice -- env XDG_CONFIG_HOME="$xdg" dotm key init > "$base/other.pub"
runuser -u alice -- env XDG_CONFIG_HOME="$xdg" dotm key public | cmp - "$base/other.pub"
runuser -u alice -- env XDG_CONFIG_HOME="$xdg" dotm key public -i "$base/keys/alice.key" | cmp - "$base/alice.pub"
test "$(stat -c '%a' "$xdg/other.key")" = 600
# A usable old key must never substitute for the configured Alice path.
install -o alice -g alice -m 0600 -D "$base/keys/alice.key" /srv/home/alice/.config/dotm/age/keys.txt
printf 'prior content\n' > "$base/host.conf"
install -d "$base/override/dotm"
printf 'age_identity = "%s"\n' "$xdg/other.key" > "$base/override/dotm/config.toml"
BASH
step 0 config-b on_b 'sudo -n dotm config'
for key in host_age_identity user_age_identities.alice user_age_identities.bob; do
    rg -q -F "$key = \"$base/keys/" "$out/config-b.stdout"
done
step 0 pub-dirs on_a 'mkdir -p hosts/lab/keys/users'
sed -n '1p' "$out/fixture-b.stdout" | on_a 'cat > hosts/lab/keys/host.pub'
sed -n '2p' "$out/fixture-b.stdout" | on_a 'cat > hosts/lab/keys/users/alice.pub'
sed -n '3p' "$out/fixture-b.stdout" | on_a 'cat > hosts/lab/keys/users/bob.pub'
step 0 fixture-a on_a "bash -s -- '$base' '$tag'" <<'BASH'
set -euo pipefail
base=$1 tag=$2
cat > hosts/lab.rb <<RUBY
host_age_key
user_age_key 'alice'
user_age_key 'bob'
file '$base/host.conf', content: secret('host'), mode: 0o600
for_user('alice') { file '~/$tag.conf', content: secret('alice'), mode: 0o600 }
for_user('bob') { file '~/$tag.conf', content: secret('bob'), mode: 0o600 }
for_user('runner') { file '~/$tag.conf', content: secret('fallback'), mode: 0o600 }
RUBY
printf 'fixture-host-63\0\377' | dotm secret set --host lab --system host
printf 'fixture-alice-63' | dotm secret set --host lab --user alice alice
printf 'fixture-bob-63' | dotm secret set --host lab --user bob bob
printf 'fixture-fallback-63' | dotm secret set --host lab --user runner fallback
BASH
step 0 build on_a 'dotm build --host lab'
digest=$(python3 -c 'import json,sys; print(json.load(sys.stdin)["sha256"])' < "$out/build.stdout")
bundle=$(python3 -c 'import json,shlex,sys; print(shlex.quote(json.load(sys.stdin)["path"]))' < "$out/build.stdout")
on_a "cat -- $bundle" > "$out/bundle.dotm"
[[ $(sha256sum "$out/bundle.dotm" | cut -d' ' -f1) == "$digest" ]]
python3 - "$out/bundle.dotm" "$digest" > "$out/frame" <<'PY'
import json, pathlib, sys
bundle = pathlib.Path(sys.argv[1]).read_bytes()
header = dict(frame_version=1, expect_sha256=sys.argv[2], bundle_size=len(bundle),
              delete_decisions=[])
sys.stdout.buffer.write(json.dumps(header).encode() + b"\n" + bundle)
PY

state() { on_b "sudo -n sha256sum /var/lib/dotm/state.db '$base/host.conf'"; }
step 0 initial-state state
step 0 missing-key on_b "sudo -n mv '$base/keys/alice.key' '$base/keys/alice.saved'"
step 3 plan-missing on_a "dotm plan --host lab --sudo --bundle '$digest' --json"
step 0 linked-key on_b "sudo -n ln -s alice.saved '$base/keys/alice.key'"
step 3 apply-linked on_a "dotm apply --host lab --sudo --bundle '$digest' --json"
step 0 blocked-state state
cmp "$out/initial-state.stdout" "$out/blocked-state.stdout"
step 0 restore-key on_b "sudo -n mv -T '$base/keys/alice.saved' '$base/keys/alice.key'"
step 0 swapped-account on_b "sudo -n dotm config set user_age_identities.bob '$base/keys/alice.key'"
step 3 plan-swapped on_a "dotm plan --host lab --sudo --bundle '$digest' --json"
step 0 restore-account on_b "sudo -n dotm config set user_age_identities.bob '$base/keys/bob.key'"

receive="sudo -n env HOME='$base/override' XDG_CONFIG_HOME='$base/override' dotm"
step 0 plan on_b "$receive plan --bundle - --json" < "$out/frame"
step 0 apply on_b "$receive apply --bundle - --json" < "$out/frame"
python3 - "$out/plan.stdout" "$out/apply.stdout" "$base/host.conf" "$digest" <<'PY'
import json, pathlib, sys
plan, applied = (json.loads(pathlib.Path(path).read_bytes())["hosts"][0] for path in sys.argv[1:3])
assert plan["bundle_sha256"] == applied["bundle_sha256"] == sys.argv[4]
change = next(c for c in plan["changes"] if c["path"] == sys.argv[3])
assert {"attribute": "content", "before": "redacted", "after": "redacted"} in change["diff"]
assert applied["status"] == "succeeded"
PY
step 0 inspect on_b "sudo -n bash -s -- '$base' '$tag'" <<'BASH'
set -euo pipefail
base=$1 tag=$2
cmp "$base/host.conf" <(printf 'fixture-host-63\0\377')
cmp <(dotm decrypt "$base/host.conf.bak") <(printf 'prior content\n')
for user in alice bob runner; do
    account_home=$(getent passwd "$user" | cut -d: -f6)
    file=$account_home/$tag.conf
    suffix=$user
    if [[ $user == runner ]]; then suffix=fallback; fi
    cmp "$file" <(printf 'fixture-%s-63' "$suffix")
    test "$(stat -c '%U:%a' "$file")" = "$user:600"
done
! grep -aEq 'fixture-(host|alice|bob|fallback)-63' /var/lib/dotm/state.db
BASH
on_a 'cat hosts/lab/secrets/users/alice/alice.age' |
    on_b "sudo -n install -o alice -g alice -m 0600 /dev/stdin '$base/interactive/alice.age'"
step 0 readable-user-identity on_b "sudo -n bash -s -- '$base'" <<'BASH'
set -euo pipefail
base=$1
xdg=$base/interactive
runuser -u alice -- env XDG_CONFIG_HOME="$xdg" dotm config set age_identity "$base/keys/alice.key"
trap 'chmod 644 /etc/dotm/config.toml' EXIT
chmod 600 /etc/dotm/config.toml
runuser -u alice -- env XDG_CONFIG_HOME="$xdg" dotm decrypt "$xdg/alice.age" |
    cmp - <(printf 'fixture-alice-63')
BASH
step 0 ssh-replay on_a "dotm apply --host lab --sudo --bundle '$digest' --json"
step 0 role-after on_b "$role"
if rg -a -l 'fixture-(host|alice|bob|fallback)-63' "$out"/*.stdout "$out"/*.stderr; then
    echo 'Sensitive fixture content leaked to evidence' >&2
    exit 1
fi
printf 'Verified bundle %s\n' "$digest"
