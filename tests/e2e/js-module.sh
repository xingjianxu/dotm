#!/usr/bin/env bash
# Use fresh VM-A/B overlays with the same dotm package. Run one stage to resume a run.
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
    on_a "dotm $2 $target --json"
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
test ! -e ~/.local/bin/tsc
echo "prefix=$HOME/npm-tools" > ~/.npmrc
mkdir -p ~/.local/bin
echo retained > ~/.local/bin/tsc
GUEST
    done
    diff <(head -1 "$out/a-version.stdout") <(head -1 "$out/b-version.stdout")
    on_a 'mkdir hosts'
}

stage_install() {
    write_host <<'RUBY'
use_module "dev/js"
RUBY
    record 0 initial-build on_a 'dotm build --json --host lab'
    for role in a b; do
        record 0 "$role-plan" run_dotm "$role" plan
        jq -e '.hosts[0] | (.packages.official | contains(["nodejs","npm","typescript",
            "typescript-language-server","biome","pnpm","node-gyp"])) and
            (.packages.official | index("bun") == null) and (.actions == [])' "$out/$role-plan.stdout" >/dev/null
    done
    # A local executable must block the pacman transaction until its owner resolves it.
    record 0 b-conflict remote admin-b 'sudo -n bash -s' <<'GUEST'
set -euo pipefail
test ! -e /usr/bin/tsc && test ! -L /usr/bin/tsc || exit 1
echo local-tool > /usr/bin/tsc
GUEST
    record 1 b-blocked run_dotm b apply
    grep -qF '/usr/bin/tsc' "$out"/b-blocked.{stdout,stderr}
    record 0 b-resolve remote admin-b 'sudo -n bash -s' <<'GUEST'
set -euo pipefail
test "$(cat /usr/bin/tsc)" = local-tool
rm /usr/bin/tsc
GUEST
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
        record 0 "$role-develop" remote "$role" 'bash -s' <<'GUEST'
set -euo pipefail
pacman -Q nodejs npm typescript typescript-language-server biome pnpm node-gyp gcc make python
pacman -Qkk node-gyp typescript typescript-language-server biome pnpm
test ! -e ~/.config/dotm/js-toolchains.json
test ! -e ~/npm-tools
test "$(npm prefix -g)" = "$HOME/npm-tools"
test "$(cat ~/.local/bin/tsc)" = retained
for cmd in node npm tsc typescript-language-server biome pnpm node-gyp; do
    test "$(command -v "$cmd")" = "/usr/bin/$cmd"
    owner=$cmd
    case "$cmd" in node) owner=nodejs ;; tsc) owner=typescript ;; esac
    test "$(pacman -Qqo "/usr/bin/$cmd")" = "$owner"
    "$cmd" --version
done
test ! -e /usr/bin/bun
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
    write_host <<'RUBY'
use_module "dev/js", extra_config: {"fetch-retries" => 0}
RUBY
    record 2 b-obsolete on_a 'dotm build --host lab'
    grep -qF 'remove extra_config' "$out"/b-obsolete.{stdout,stderr}
    write_host <<'RUBY'
use_module "dev/js", package: nil, bun: true
RUBY
    record 0 b-skip run_dotm b apply
    record 0 b-absent remote b 'test ! -e /usr/bin/bun'
    write_host <<'RUBY'
default_user "runner"
use_module "dev/js", bun: true, pnpm: false
RUBY
    record 0 b-optional run_dotm b apply
    record 0 b-shared remote admin-b 'cd / && sudo -n runuser -u alice -- bash -s' <<'GUEST'
set -euo pipefail
test "$HOME" = /srv/home/alice
test ! -e ~/.config/dotm/js-toolchains.json
test "$(pacman -Qqo /usr/bin/bun)" = bun
test "$(command -v tsc)" = /usr/bin/tsc
test "$(command -v pnpm)" = /usr/bin/pnpm
tsc --version
pnpm --version
test "$(bun -e 'console.log(42)')" = 42
bun --version
bunx --version
GUEST
}

stage_withdraw() {
    write_host <<'RUBY'
default_user "runner"
RUBY
    for role in a b; do
        record 0 "$role-withdraw-plan" run_dotm "$role" plan
        jq -e '.hosts[0] | .delete_candidates == [] and .actions == []' "$out/$role-withdraw-plan.stdout" >/dev/null
        record 0 "$role-withdraw" run_dotm "$role" apply
        record 0 "$role-restore" remote "$role" 'bash -s' <<'GUEST'
set -euo pipefail
test ! -e ~/.config/dotm/js-toolchains.json
test "$(cat ~/.npmrc)" = "prefix=$HOME/npm-tools"
test "$(cat ~/.local/bin/tsc)" = retained
pacman -Q nodejs npm node-gyp typescript typescript-language-server biome pnpm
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
