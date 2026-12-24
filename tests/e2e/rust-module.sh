#!/usr/bin/env bash
# Use fresh VM-A/B overlays with the same dotm package. Run one stage to resume a download.
set -euo pipefail
source "$(dirname "$0")/original-fixture.sh"
umask 077

if [[ $# -lt 1 || $# -gt 2 || ! -f $1/current/ssh_config ]]; then
    echo 'Usage: rust-module.sh /data/dotm/runs/<fresh-dual-run> [setup|install|verify|version|failure|withdraw]' >&2
    exit 2
fi
config=$1/current/ssh_config
out=$1/rust-module
mkdir -p "$out"
printf 'Evidence directory %s\n' "$out"

remote() { timeout 35m ssh -T -o BatchMode=yes -o ConnectTimeout=5 -F "$config" "$@"; }
record() {
    local expected=$1 label=$2 actual=0
    shift 2
    "$@" > "$out/$label.stdout" 2> "$out/$label.stderr" || actual=$?
    printf '%s\t%s\t%s\n' "$label" "$expected" "$actual" | tee -a "$out/status"
    if (( actual != expected )); then
        cat "$out/$label.stdout" "$out/$label.stderr" >&2
        return 1
    fi
}

on_a() { remote a "cd '$workspace' && $1"; }
target_only() { remote b "test ! -e '$workspace' && ! findmnt -rn -t 9p,virtiofs"; }
run_dotm() {
    local target=''
    if [[ $1 == b ]]; then target='--host lab'; fi
    on_a "dotm $2 $target --json"
}
write_host() { on_a 'cat > hosts/lab.rb'; }

stage_setup() {
    workspace=$(remote a 'mktemp -d /var/tmp/dotm-rust.XXXXXXXX')
    echo "$workspace" > "$out/workspace"
    record 0 b-target-before target_only
    for role in a b; do
        record 0 "$role-version" remote "$role" 'sha256sum /usr/bin/dotm && uname -r && pacman -Q dotm'
        record 0 "$role-bind" remote "admin-$role" 'sudo -n dotm config set host lab'
        record 0 "$role-fixture" remote "$role" 'bash -s' <<'GUEST'
set -euo pipefail
[[ ! -e ~/.rustup && ! -e ~/.cargo/config && ! -e ~/.cargo/config.toml ]]
if pacman -Qq rust || pacman -Qq rustup; then exit 1; fi
mkdir -p ~/.cargo
echo '# Previous Cargo configuration' > ~/.cargo/config.toml
GUEST
    done
    diff <(head -n 1 "$out/a-version.stdout") <(head -n 1 "$out/b-version.stdout")
    on_a 'mkdir hosts'
}

stage_install() {
    write_host <<'RUBY'
default_user "runner"
use_module "dev/rust"
RUBY
    record 0 initial-build on_a 'dotm build --json --host lab'
    for role in a b; do
        record 0 "$role-plan" run_dotm "$role" plan
    done
    record 0 a-install run_dotm a apply &
    local first=$! failed=0
    record 0 b-install run_dotm b apply </dev/null || failed=1
    wait "$first" || failed=1
    (( failed == 0 ))
    jq -es --arg sha "$(jq -er '.hosts[0].sha256' "$out/initial-build.stdout")" \
        'all(.[]; .hosts[0].bundle_sha256 == $sha)' "$out"/{a,b}-{plan,install}.stdout >/dev/null
}

stage_verify() {
    for role in a b; do
        record 0 "$role-develop" remote "$role" 'dotm env exec -- bash -s' <<'GUEST'
set -euo pipefail
pacman -Q rustup base-devel python
[[ $RUSTUP_DIST_SERVER == https://mirrors.tuna.tsinghua.edu.cn/rustup ]]
[[ $RUSTUP_UPDATE_ROOT == "$RUSTUP_DIST_SERVER/rustup" ]]
[[ $(rustup default) == stable-* ]]
rustup show
rustc -V
cargo -V
rust-analyzer --version
rustup component list --installed | grep -Fx rust-src
for file in ~/.cargo/config.toml ~/.config/dotm/rust-toolchains.json; do
    [[ $(stat -c '%a:%U' "$file") == 600:runner ]]
done
grep -F 'sparse+https://mirrors.tuna.tsinghua.edu.cn/crates.io-index/' ~/.cargo/config.toml
cd "$(mktemp -d)"
cargo init --quiet --vcs none --name rust_probe
echo 'itoa = "=1.0.15"' >> Cargo.toml
cat > src/main.rs <<'RS'
fn main() {
    assert_eq!(itoa::Buffer::new().format(42), "42");
}
RS
cargo fetch
test -n "$(find ~/.cargo/registry/cache -path '*/mirrors.tuna.tsinghua.edu.cn-*/itoa-1.0.15.crate' -print -quit)"
cargo run --offline
cargo test --offline
cargo fmt --check
cargo clippy --offline --all-targets -- -D warnings
GUEST
        record 0 "$role-repeat" run_dotm "$role" apply
        jq -e '.hosts[0].actions == []' "$out/$role-repeat.stdout" >/dev/null
    done
}

stage_version() {
    # Cover the second toolchain on B only to avoid downloading its artifacts twice.
    write_host <<'RUBY'
default_user "runner"
use_module "dev/rust", default_toolchain: "1.90.0", mirror: :official, toolchains: {
  "stable" => { targets: "wasm32-unknown-unknown" },
  "1.90.0" => { profile: :minimal, components: nil }
}, extra_config: "[net]\nretry = 5"
RUBY
    record 0 b-pinned run_dotm b apply
    record 0 b-probe-pinned remote b 'dotm env exec -- bash -s' <<'GUEST'
set -euo pipefail
rustc -V | grep -F 'rustc 1.90.0 '
rustup target list --toolchain stable --installed | grep -Fx wasm32-unknown-unknown
rustc +stable --target wasm32-unknown-unknown --crate-type lib -o /tmp/probe.rlib - <<<'pub fn probe() {}'
python -c 'import tomllib; assert tomllib.load(open(".cargo/config.toml", "rb"))["net"]["retry"] == 5'
GUEST
}

stage_failure() {
    write_host <<'RUBY'
default_user "runner"
use_module "dev/rust", extra_config: "[net]\nretry = -1"
RUBY
    record 2 invalid-cargo on_a 'dotm build --host lab'
    write_host <<'RUBY'
default_user "runner"
use_module "dev/rust", default_toolchain: "1.999.0"
RUBY
    record 1 b-missing-version run_dotm b apply
    grep -Fq '1.999.0' "$out"/b-missing-version.{stdout,stderr}
    record 0 b-kept-default remote b 'rustup default | grep -F 1.90.0-'

    write_host <<'RUBY'
default_user "runner"
use_module "dev/rust", mirror: :official, extra_config: "[net]\nretry = 5"
RUBY
    record 0 b-legacy remote b 'touch ~/.cargo/config && sha256sum ~/.cargo/config.toml'
    record 1 b-reject-legacy run_dotm b apply
    grep -Fq 'legacy ~/.cargo/config' "$out"/b-reject-legacy.{stdout,stderr}
    record 0 b-no-overwrite remote b 'rm ~/.cargo/config && sha256sum ~/.cargo/config.toml'
    cmp "$out/b-legacy.stdout" "$out/b-no-overwrite.stdout"

    # Fail the user action without changing the declaration between failure and retry.
    local mode
    mode=$(remote b 'stat -c %a ~/.rustup/settings.toml')
    (
        trap 'remote b "chmod $mode ~/.rustup/settings.toml"' EXIT
        remote b 'chmod 000 ~/.rustup/settings.toml'
        record 1 b-denied run_dotm b apply
    )
    record 0 b-retry-plan run_dotm b plan
    jq -e '.hosts[0].actions[] | select(.name == "install-rust-toolchains" and .status == "failed")' \
        "$out/b-retry-plan.stdout" >/dev/null
    record 0 b-retry run_dotm b apply
    jq -e '.hosts[0].actions[] | select(.name == "install-rust-toolchains" and .status == "succeeded")' \
        "$out/b-retry.stdout" >/dev/null
    record 0 b-official remote b 'dotm env exec -- bash -s' <<'GUEST'
set -euo pipefail
[[ ! -v RUSTUP_DIST_SERVER && ! -v RUSTUP_UPDATE_ROOT ]]
[[ $(rustup default) == stable-* ]]
rustup toolchain list | grep -F '1.90.0-'
if grep -qF tuna ~/.cargo/config.toml; then exit 1; fi
GUEST
}

stage_withdraw() {
    write_host <<'RUBY'
default_user "runner"
RUBY
    record 0 withdraw-build on_a 'dotm build --json --host lab'
    local bundle
    bundle=$(jq -er '.hosts[0].path' "$out/withdraw-build.stdout")
    on_a "cat -- $(printf '%q' "$bundle")" > "$out/withdraw.bundle"
    for role in a b; do
        record 0 "$role-withdraw-plan" run_dotm "$role" plan
        python3 - "$out/withdraw.bundle" "$out/$role-withdraw-plan.stdout" > "$out/$role.frame" <<'PY'
from pathlib import Path
import hashlib, json, sys

bundle = Path(sys.argv[1]).read_bytes()
host, = json.loads(Path(sys.argv[2]).read_text())["hosts"]
digest = hashlib.sha256(bundle).hexdigest()
assert digest == host["bundle_sha256"]
items = host["delete_candidates"]
assert {i["path"] for i in items} == {
    "/home/runner/.cargo/config.toml", "/home/runner/.config/dotm/rust-toolchains.json"
}, items
decisions = [dict(path=i["path"], fingerprint=i["fingerprint"], action="delete") for i in items]
header = dict(frame_version=1, expect_sha256=digest, bundle_size=len(bundle), delete_decisions=decisions)
sys.stdout.buffer.write(json.dumps(header).encode() + b"\n" + bundle)
PY
        record 0 "$role-withdraw" remote "admin-$role" 'sudo -n dotm __target --mode apply --json' < "$out/$role.frame"
        payload=$(fixture_original_payload "$out/$role-install.stdout" /home/runner/.cargo/config.toml)
        record 0 "$role-copy-original" remote "admin-$role" "sudo -n bash -ec 'test ! -e /home/runner/.cargo/config.toml; install -o runner -g runner -m 0600 $payload /home/runner/.cargo/config.toml'"
        record 0 "$role-restore" remote "$role" 'bash -s'  <<'GUEST'
set -euo pipefail
[[ ! -e ~/.config/dotm/rust-toolchains.json ]]
grep -Fx '# Previous Cargo configuration' ~/.cargo/config.toml
test -d ~/.cargo/registry/cache
rustc +stable -V
pacman -Q rustup
GUEST
    done
    record 0 b-target-after target_only
}

if [[ ${2-all} != setup && ${2-all} != all ]]; then
    read -r workspace < "$out/workspace"
    [[ $workspace =~ ^/var/tmp/dotm-rust\.[[:alnum:]]+$ ]]
fi
case ${2-all} in
    all) stage_setup; stage_install; stage_verify; stage_version; stage_failure; stage_withdraw ;;
    setup|install|verify|version|failure|withdraw) "stage_$2" ;;
    *) exit 2 ;;
esac
printf 'Rust module acceptance (%s) passed.\n' "${2-all}"
