#!/usr/bin/env bash
# Use fresh VM-A/B overlays with the same dotm package. Run one stage to resume a download.
set -euo pipefail
umask 077

if [[ $# -lt 1 || $# -gt 2 || ! -f $1/current/ssh_config ]]; then
    echo 'Usage: js-module.sh /data/dotm/runs/<fresh-dual-run> [setup|install|verify|failure|withdraw]' >&2
    exit 2
fi
config=$1/current/ssh_config
out=$1/js-module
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
target_only() { remote b "! command -v ruby && test ! -e '$workspace' && ! findmnt -rn -t 9p,virtiofs"; }
run_dotm() {
    local target=''
    if [[ $1 == b ]]; then target='--host lab'; fi
    on_a "dotm $2 $target --sudo --json"
}
write_host() { on_a 'cat > hosts/lab.rb'; }

stage_setup() {
    workspace=$(remote a 'mktemp -d /var/tmp/dotm-js.XXXXXXXX')
    echo "$workspace" > "$out/workspace"
    record 0 target-before target_only
    for role in a b; do
        record 0 "$role-version" remote "$role" 'sha256sum /usr/bin/dotm && uname -r && pacman -Q dotm'
        record 0 "$role-bind" remote "admin-$role" 'sudo -n dotm config set host lab'
        record 0 "$role-fixture" remote "$role" 'bash -s' <<'GUEST'
set -euo pipefail
test ! -e ~/.npmrc
test ! -e ~/.local/lib/node_modules
echo 'fund=false' > ~/.npmrc
mkdir -p ~/.local/bin ~/.config/dotm
echo retained > ~/.local/bin/tsc
echo '{"npm":{},"tools":{"@biomejs/biome":"2.6.11","node-gyp":"13.2.0","pnpm":"12.29.0","typescript":"6.0.3","typescript-language-server":"6.1.0"}}' > ~/.config/dotm/js-toolchains.json
GUEST
    done
    diff <(head -1 "$out/a-version.stdout") <(head -1 "$out/b-version.stdout")
    on_a 'mkdir hosts'
}

stage_install() {
    write_host <<'RUBY'
default_user "runner"
use_module "dev/js"
RUBY
    record 0 initial-build on_a 'dotm build --host lab'
    for role in a b; do
        record 0 "$role-plan" run_dotm "$role" plan
        jq -e '((.hosts[0].packages.official // []) - ["nodejs","npm","gcc","make","python"]) == []' "$out/$role-plan.stdout" >/dev/null
    done
    # The stock system prefix is read-only for runner. Retry the same manifest after
    # the account selects its own writable prefix.
    record 1 b-system run_dotm b apply
    grep -qF EACCES "$out"/b-system.{stdout,stderr}
    record 0 b-system-prefix remote b 'bash -s' <<'GUEST'
set -euo pipefail
npm prefix -g
test ! -w "$(npm prefix -g)"
test ! -e ~/.local/lib/node_modules
test "$(cat ~/.local/bin/tsc)" = retained
test "$(cat ~/.npmrc)" = fund=false
GUEST
    for role in a b; do
        remote "$role" 'echo "prefix=$HOME/npm-tools" >> ~/.npmrc'
    done
    record 0 a-install run_dotm a apply &
    local first=$! failed=0
    record 0 b-install run_dotm b apply </dev/null || failed=1
    wait "$first" || failed=1
    (( failed == 0 ))
    jq -es --arg sha "$(jq -er .sha256 "$out/initial-build.stdout")" \
        'all(.[]; .hosts[0].bundle_sha256 == $sha)' "$out"/{a,b}-{plan,install}.stdout >/dev/null
}

stage_verify() {
    for role in a b; do
        record 0 "$role-develop" remote "$role" 'bash -s' <<'GUEST'
set -euo pipefail
pacman -Q nodejs npm gcc make python
node -v
npm -v
prefix=$(npm prefix -g)
test "$prefix" = "$HOME/npm-tools"
test "$(npm root -g)" = "$prefix/lib/node_modules"
npm ls -g --depth=0
test -f "$(npm root -g)/typescript/package.json"
test ! -e ~/.local/lib/node_modules
test "$(cat ~/.local/bin/tsc)" = retained
export PATH="$prefix/bin:$PATH"
test "$(stat -c '%a:%U' ~/.config/dotm/js-toolchains.json)" = 600:runner
for cmd in tsc typescript-language-server biome pnpm node-gyp; do
    test "$(command -v "$cmd")" = "$prefix/bin/$cmd"
    "$cmd" --version
done
test ! -e "$prefix/bin/bun"
test "$(pnpm --version)" = 12.29.0
cd "$(mktemp -d)"
printf 'const x: number = 42;\nconsole.log(x);\n' > probe.ts
tsc --target es2022 probe.ts
test "$(node probe.js)" = 42
biome check probe.ts
timeout 30 python - <<'PY'
import json, subprocess
with subprocess.Popen(["typescript-language-server", "--stdio"], stdin=subprocess.PIPE, stdout=subprocess.PIPE) as server:
    def request(method, params, number):
        body = json.dumps(dict(jsonrpc="2.0", id=number, method=method, params=params)).encode()
        server.stdin.write(f"Content-Length: {len(body)}\r\n\r\n".encode() + body)
        server.stdin.flush()
        while True:
            headers = {}
            while (line := server.stdout.readline()) != b"\r\n":
                key, value = line.decode().split(":", 1)
                headers[key.lower()] = value
            reply = json.loads(server.stdout.read(int(headers["content-length"])))
            if reply.get("id") == number:
                return reply["result"]
    response = request("initialize", dict(processId=None, rootUri=None, capabilities={}), 1)
    assert response["capabilities"]["hoverProvider"]
    request("shutdown", None, 2)
    server.terminate()
PY
echo '{"targets":[{"target_name":"hello","sources":["hello.c"]}]}' > binding.gyp
cat > hello.c <<'C'
#include <node_api.h>
NAPI_MODULE_INIT() {
    napi_value result;
    napi_create_int32(env, 42, &result);
    return result;
}
C
node-gyp rebuild --nodedir=/usr
node -e 'if (require("./build/Release/hello.node") !== 42) process.exit(1)'
GUEST
        record 0 "$role-repeat" run_dotm "$role" apply
        jq -e '.hosts[0].actions == []' "$out/$role-repeat.stdout" >/dev/null
    done
}

stage_failure() {
    # Exercise validation after host arbitration, before replacing the original file.
    local check='sha256sum ~/.config/dotm/js-toolchains.json*'
    record 0 b-before remote b "$check"
    write_host <<'RUBY'
default_user "runner"
use_module "dev/js"
file "~/.config/dotm/js-toolchains.json", content: force("{}")
RUBY
    record 1 b-invalid run_dotm b apply
    grep -qF 'JS toolchain manifest differs' "$out"/b-invalid.{stdout,stderr}
    record 0 b-after remote b "$check"
    cmp "$out/b-before.stdout" "$out/b-after.stdout"

    write_host <<'RUBY'
default_user "runner"
use_module "dev/js", package: nil, bun: true, extra_config: {"fetch-retries" => 0}
RUBY
    # Use a closed loopback port, then restore the original registry for the same bundle.
    (
        trap 'remote b "mv ~/.npmrc.original ~/.npmrc"' EXIT
        remote b 'cp ~/.npmrc ~/.npmrc.original && echo registry=http://127.0.0.1:1/ >> ~/.npmrc'
        record 1 b-offline run_dotm b apply
    )
    record 0 b-retry-plan run_dotm b plan
    jq -e '.hosts[0].actions[] | select(.name == "install-js-toolchains" and .status == "failed")' \
        "$out/b-retry-plan.stdout" >/dev/null
    # With lifecycle scripts disabled, npm can succeed but leave a placeholder for Bun.
    (
        trap 'remote b "mv ~/.npmrc.original ~/.npmrc"' EXIT
        remote b 'cp ~/.npmrc ~/.npmrc.original && echo ignore-scripts=true >> ~/.npmrc'
        record 1 b-placeholder run_dotm b apply
        grep -qF 'incomplete global installation of bun' "$out"/b-placeholder.{stdout,stderr}
    )
    record 0 b-retry run_dotm b apply
    jq -e '.hosts[0].actions[] | select(.name == "install-js-toolchains" and .status == "succeeded")' \
        "$out/b-retry.stdout" >/dev/null
    record 0 b-bun remote b 'bash -s' <<'GUEST'
set -euo pipefail
prefix=$(npm prefix -g)
export PATH="$prefix/bin:$PATH"
test "$(command -v bun)" = "$prefix/bin/bun"
test "$(command -v bunx)" = "$prefix/bin/bunx"
test "$(bun -e 'console.log(42)')" = 42
bun --version
bunx --version
GUEST
    write_host <<'RUBY'
default_user "runner"
use_module "dev/js", package: nil, pnpm: false
for_user "alice" do
  use_module "dev/js", package: nil, native_build: false, language_server: false, biome: false
end
RUBY
    record 0 b-alice-config remote admin-b 'cd / && sudo -n runuser -u alice -- bash -s' <<'GUEST'
set -euo pipefail
npm config set prefix "$HOME/other-tools"
GUEST
    record 0 b-multi run_dotm b apply
    record 0 b-retained remote b 'test -x ~/npm-tools/bin/bun && test -x ~/npm-tools/bin/pnpm'
    record 0 b-alice remote admin-b 'cd / && sudo -n runuser -u alice -- bash -s' <<'GUEST'
set -euo pipefail
test "$HOME" = /srv/home/alice
prefix=$(npm prefix -g)
test "$prefix" = "$HOME/other-tools"
export PATH="$prefix/bin:$PATH"
test "$(command -v pnpm)" = "$prefix/bin/pnpm"
test ! -e "$prefix/bin/bun"
test ! -e "$prefix/bin/biome"
tsc --version
pnpm --version
GUEST
}

stage_withdraw() {
    write_host <<'RUBY'
default_user "runner"
RUBY
    record 0 withdraw-build on_a 'dotm build --host lab'
    local bundle
    bundle=$(jq -er .path "$out/withdraw-build.stdout")
    on_a "cat -- $(printf '%q' "$bundle")" > "$out/withdraw.bundle"
    for role in a b; do
        record 0 "$role-withdraw-plan" run_dotm "$role" plan
        python3 - "$out/withdraw.bundle" "$out/$role-withdraw-plan.stdout" "$role" > "$out/$role.frame" <<'PY'
from pathlib import Path
import hashlib, json, sys

bundle = Path(sys.argv[1]).read_bytes()
host, = json.loads(Path(sys.argv[2]).read_text())["hosts"]
digest = hashlib.sha256(bundle).hexdigest()
assert digest == host["bundle_sha256"]
items = host["delete_candidates"]
expected = {"/home/runner/.config/dotm/js-toolchains.json"}
if sys.argv[3] == "b":
    expected.add("/srv/home/alice/.config/dotm/js-toolchains.json")
assert {i["path"] for i in items} == expected, items

decisions = [dict(path=i["path"], fingerprint=i["fingerprint"], action="delete") for i in items]
header = dict(frame_version=1, expect_sha256=digest, bundle_size=len(bundle), delete_decisions=decisions)
sys.stdout.buffer.write(json.dumps(header).encode() + b"\n" + bundle)
PY
        record 0 "$role-withdraw" remote "admin-$role" 'sudo -n dotm apply --bundle - --json' < "$out/$role.frame"
        record 0 "$role-restore" remote "$role" 'bash -s' <<'GUEST'
set -euo pipefail
test ! -e ~/.config/dotm/js-toolchains.json
test -x ~/npm-tools/bin/tsc
test -x ~/npm-tools/bin/pnpm
test -d ~/.npm
diff -u <(printf 'fund=false\nprefix=%s/npm-tools\n' "$HOME") ~/.npmrc
test "$(cat ~/.local/bin/tsc)" = retained
pacman -Q nodejs npm
GUEST
    done
    record 0 b-target-after target_only
}

if [[ ${2-all} != setup && ${2-all} != all ]]; then
    read -r workspace < "$out/workspace"
    [[ $workspace =~ ^/var/tmp/dotm-js\.[[:alnum:]]+$ ]]
fi
case ${2-all} in
    all) stage_setup; stage_install; stage_verify; stage_failure; stage_withdraw ;;
    setup|install|verify|failure|withdraw) "stage_$2" ;;
    *) exit 2 ;;
esac
printf 'JS module acceptance (%s) passed.\n' "${2-all}"
