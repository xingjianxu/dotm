#!/usr/bin/env bash
set -Eeuo pipefail
umask 077
[[ $# == 1 && -f $1/current/ssh_config ]] || {
    echo 'Usage: codex-module.sh /data/dotm/runs/<dual-run>' >&2
    exit 2
}
config=$1/current/ssh_config
out=$(mktemp -d "$1/codex-module.XXXXXXXX")
fixture=$(dirname "$0")/codex/probe.py
printf 'Evidence directory %s\n' "$out"
trap 'echo "Stopped at line $LINENO. Evidence in $out" >&2' ERR
remote() { timeout 150 ssh -T -F "$config" "$@"; }
source "$(dirname "$0")/age-fixture.sh"
source "$(dirname "$0")/original-fixture.sh"
record() {
    local expected=$1 label=$2 status=0
    shift 2
    "$@" > "$out/$label.stdout" 2> "$out/$label.stderr" || status=$?
    printf '%s\t%s\t%s\n' "$label" "$expected" "$status" | tee -a "$out/status"
    [[ $status == "$expected" ]]
}
as_user() {
    local name=$1 command
    shift
    printf -v command '%q ' "$@"
    remote admin-b "cd /tmp && sudo -n runuser -u $name -- $command"
}

workspace=$(remote a 'mktemp -d /var/tmp/dotm-codex.XXXXXXXX')
on_a() { remote a "cd '$workspace' && $1"; }
probe_path=$(remote admin-b 'mktemp /var/tmp/codex-probe.XXXXXXXX.py')
remote admin-b "cat > '$probe_path' && chmod 644 '$probe_path'" < "$fixture"
suffix=${workspace##*.}
first=codexa${suffix,,}
second=codexb${suffix,,}
record 0 versions-a remote a 'sha256sum /usr/bin/dotm && pacman -Q dotm ruby'
record 0 versions-b remote b 'sha256sum /usr/bin/dotm && pacman -Q dotm && uname -r && ! findmnt -rn -t 9p,virtiofs'
diff <(head -1 "$out/versions-a.stdout") <(head -1 "$out/versions-b.stdout")
record 0 setup-target remote admin-b "sudo bash -s -- '$first' '$second'" <<'GUEST'
set -euo pipefail
dotm config set host lab
for name; do
    useradd -m -U "$name"
    runuser -u "$name" -- mkdir -m 0700 "/home/$name/.codex"
done
GUEST
on_a 'mkdir -p hosts'
record 0 age-fixture seed_age_fixture "$workspace" b
api_secret() { printf '%s\n' "$2" | on_a "dotm secret encrypt 'secrets/$1.age'"; }
chat_secret() {
    python3 "$fixture" seed "$2" | on_a "dotm secret encrypt secrets/chat-login-$1.age"
}
record 0 secrets-api api_secret api-key fixture-codex-api-one
record 0 secrets-chat chat_secret "$first" one
record 0 secrets-existing chat_secret "$second" unused
record 0 prior-first as_user "$first" bash -s <<'GUEST'
set -eu
umask 077
mkdir -m 700 ~/.codex/{dotm,agents}
echo 'Previous guidance' > ~/.codex/AGENTS.md
echo 'name = "old-worker"' > ~/.codex/agents/worker.toml
echo '# user file' > ~/.codex/agents/saved.txt
echo 'model = "previous"' > ~/.codex/config.toml
echo fixture-codex-retired > ~/.codex/dotm/api-key
GUEST
record 0 prior-second as_user "$second" bash -s -- "$probe_path" <<'GUEST'
set -eu
umask 077
python "$1" seed existing > ~/.codex/auth.json
sha256sum ~/.codex/auth.json
GUEST

write_host() {
    # The second account has an existing active ChatGPT login.
    on_a 'cat > hosts/lab.rb' <<RUBY
for_user("$first") do
  use_module "ai/codex", $1
end
for_user("$second") do
  use_module "ai/codex", chatgpt_auth_secret: "@/secrets/chat-login-$second.age", access: :read_only, package: nil
end
RUBY
}
both="api_key_secret: \"@/secrets/api-key.age\", chatgpt_auth_secret: \"@/secrets/chat-login-$first.age\""
apply() { on_a 'dotm apply --host lab --json'; }
plan() { on_a 'dotm plan --host lab --json'; }
nothing_changed() {
    jq -e '.hosts[0] | .status == "succeeded" and
      (.changes | length > 0 and all(.change == "unchanged")) and
      (.packages.official // [] | length == 0)' "$1" > /dev/null
}
offline() {
    local account=$1
    shift
    as_user root unshare --net -- bash -s -- "$account" "$probe_path" "$@" <<'GUEST'
set -eu
ip link set lo up
exec runuser -u "$1" -- python "$2" "${@:3}"
GUEST
}
request() { offline "$1" request "${@:2}"; }
check_settings() { offline "$1" settings "${@:2}"; }

# A malformed existing login must be rejected before taking over config.toml.
on_a 'cat > hosts/lab.rb' <<RUBY
for_user("$second") { use_module "ai/codex", chatgpt_auth_secret: "@/secrets/chat-login-$second.age" }
RUBY
as_user "$second" bash -s <<'GUEST'
set -eu
cd ~/.codex
cp -p auth.json valid-login
python - <<'PYCODE'
import json
from pathlib import Path
file = Path("auth.json")
login = json.loads(file.read_bytes())
login["tokens"]["id_token"] = "fixture-codex-invalid-jwt"
file.write_text(json.dumps(login))
PYCODE
echo 'model = "existing"' > config.toml
GUEST
bad_login_state() {
    as_user "$second" bash -c 'cd ~/.codex && sha256sum auth.json config.toml && stat -c "%a %U %i" auth.json config.toml && test ! -e config.toml.bak && test ! -e dotm/chatgpt-auth.initialized'
}
record 0 bad-login-before bad_login_state
record 1 reject-existing-login apply
record 0 bad-login-after bad_login_state
cmp "$out/bad-login-before.stdout" "$out/bad-login-after.stdout"
as_user "$second" bash -c 'cd ~/.codex && mv valid-login auth.json'

write_host "$both, extra_config: 'model_reasoning_effort = \"low\"'"
record 0 build on_a 'dotm build --json --host lab'
bundle=$(jq -er '.hosts[0].path' "$out/build.stdout")
on_a "zstd -dc -- '$bundle'" > "$out/build.tar"
record 0 initial-plan plan
jq -e --arg file "/home/$first/.codex/dotm/api-key" '.hosts[0].changes[] |
  select(.path == $file) | .encrypted_backup and
  any(.diff[]; .attribute == "content" and .before == "redacted" and .after == "redacted")' \
    "$out/initial-plan.stdout" > /dev/null
record 0 initial-apply apply
codex_dir=/home/$first/.codex
instructions_original=$(fixture_original_payload "$out/initial-apply.stdout" "$codex_dir/AGENTS.md")
worker_original=$(fixture_original_payload "$out/initial-apply.stdout" "$codex_dir/agents/worker.toml")
config_original=$(fixture_original_payload "$out/initial-apply.stdout" "$codex_dir/config.toml")
api_original=$(fixture_original_payload "$out/initial-apply.stdout" "$codex_dir/dotm/api-key")
record 0 instruction-original remote admin-b "sudo -n cmp '$instructions_original' -" < <(echo 'Previous guidance')
record 0 worker-original remote admin-b "sudo -n cmp '$worker_original' -" < <(echo 'name = "old-worker"')
record 0 config-original remote admin-b "sudo -n cmp '$config_original' -" < <(echo 'model = "previous"')
record 0 api-original remote admin-b "sudo -n stat -c '%a:%U' '$api_original'"
grep -Fxq '600:root' "$out/api-original.stdout"
jq -e '.hosts[0].bundle_sha256 == $build' --arg build "$(jq -er '.hosts[0].sha256' "$out/build.stdout")" "$out/initial-apply.stdout" > /dev/null
record 0 codex-package remote b 'pacman -Q openai-codex python && codex --version'
record 0 full-access check_settings "$first" danger-full-access never dotm-api
record 0 read-only check_settings "$second" read-only on-request openai
record 0 existing-unchanged as_user "$second" bash -c 'sha256sum ~/.codex/auth.json'
cmp "$out/prior-second.stdout" "$out/existing-unchanged.stdout"
record 0 initial-files as_user "$first" bash -s <<'GUEST'
set -euo pipefail
cd ~/.codex
for file in config.toml dotm-{api,chatgpt}.config.toml dotm/{api-key,chatgpt-auth.seed,chatgpt-auth.initialized} auth.json \
            AGENTS.md agents/{worker,tester,explorer,reviewer}.toml; do
    [[ $(stat -c %a:%U "$file") == 600:"$(id -un)" ]]
done
[[ $(stat -c %a:%U dotm) == 700:"$(id -un)" ]]
[[ $(stat -c %a:%U agents) == 700:"$(id -un)" ]]
[[ ! dotm/chatgpt-auth.seed -ef auth.json ]]
cmp dotm/chatgpt-auth.seed auth.json
grep -Fq 'model_reasoning_effort = "low"' config.toml
GUEST
record 0 distinct-user as_user "$second" bash -c "test ! -e ~/.codex/dotm/api-key && ! test -r /home/$first/.codex/auth.json"
record 0 default-api request "$first" default api one
record 0 chat-profile request "$first" dotm-chatgpt chatgpt one
record 0 existing-chat-default request "$second" default chatgpt existing
record 0 repeat apply
nothing_changed "$out/repeat.stdout"

# Override just the content so that the module's real pre-write validator runs.
role_state() {
    as_user "$first" bash -c 'cd ~/.codex/agents && sha256sum worker.toml && stat -c "%i" worker.toml'
    remote admin-b "sudo -n sha256sum '$worker_original'"
}
record 0 before-reject-role role_state
on_a 'cat >> hosts/lab.rb' <<RUBY
for_user("$first") do
  file "~/.codex/agents/worker.toml", content: 'name = "worker"'
end
RUBY
record 1 reject-incomplete-role apply
grep -Fq 'Invalid Codex agent definition' "$out/reject-incomplete-role.stdout"
record 0 after-reject-role role_state
cmp "$out/before-reject-role.stdout" "$out/after-reject-role.stdout"

record 0 rotated-secret api_secret api-key fixture-codex-api-two
write_host "$both, default_auth: :chatgpt, access: :workspace"
record 0 switch-default apply
record 0 workspace-access check_settings "$first" workspace-write on-request openai
record 0 chat-default request "$first" default chatgpt one
record 0 rotated-api-profile request "$first" dotm-api api two
record 0 agent-models request "$first" dotm-api api two --agents
record 0 unavailable-model request "$first" dotm-api api two --unavailable main
record 0 unavailable-explorer request "$first" dotm-api api two --unavailable explorer
record 0 shared-sessions as_user "$first" python - <<'PYCODE'
import json
from pathlib import Path
providers = set()
for session in (Path.home() / ".codex/sessions").rglob("*.jsonl"):
    with session.open() as stream:
        header = json.loads(stream.readline())
    if header["type"] == "session_meta":
        providers.add(header["payload"]["model_provider"])
assert {"openai", "dotm-api"} <= providers
PYCODE

record 0 refresh request "$first" default chatgpt two --refresh
record 0 refreshed-auth as_user "$first" bash -c 'sha256sum ~/.codex/auth.json'
record 0 new-seed chat_secret "$first" replacement
record 0 keep-refresh apply
record 0 after-refresh as_user "$first" bash -c 'sha256sum ~/.codex/auth.json'
cmp "$out/refreshed-auth.stdout" "$out/after-refresh.stdout"
record 0 refreshed-default request "$first" default chatgpt two

snapshot() {
    as_user "$first" bash -c 'cd ~/.codex && sha256sum auth.json config.toml dotm/api-key dotm/chatgpt-auth.seed'
    remote admin-b "sudo -n sha256sum '$config_original' '$api_original'"
}
record 0 private-before snapshot
printf 'fixture-codex-invalid api\n' | on_a "dotm secret encrypt secrets/api-key.age"
record 1 reject-invalid-api apply
record 0 private-after-api snapshot
cmp "$out/private-before.stdout" "$out/private-after-api.stdout"
record 0 restore-api api_secret api-key fixture-codex-api-two
printf '%s' '{"tokens":"fixture-codex-invalid-json"}' | on_a "dotm secret encrypt secrets/chat-login-$first.age"
record 1 reject-invalid-seed apply
record 0 private-after-seed snapshot
cmp "$out/private-before.stdout" "$out/private-after-seed.stdout"
for variant in missing-timestamp ambiguous-login; do
    case $variant in
        missing-timestamp) change='del(.last_refresh)' ;;
        ambiguous-login) change='del(.auth_mode) | .OPENAI_API_KEY = ""' ;;
    esac
    python3 "$fixture" seed unusable | jq -c "$change" |
        on_a "dotm secret encrypt secrets/chat-login-$first.age"
    record 1 "reject-$variant" apply
    record 0 "after-$variant" snapshot
    cmp "$out/private-before.stdout" "$out/after-$variant.stdout"
done
record 0 restore-seed chat_secret "$first" replacement
record 0 file-store-sentinel as_user "$first" bash -c 'cp ~/.codex/config.toml ~/.codex/before-store; sed -i "s/^cli_auth_credentials_store = .*/cli_auth_credentials_store = \"keyring\"/" ~/.codex/config.toml'
record 0 store-before snapshot
record 1 reject-store apply
record 0 store-after snapshot
cmp "$out/store-before.stdout" "$out/store-after.stdout"
record 0 restore-store as_user "$first" bash -c 'mv ~/.codex/before-store ~/.codex/config.toml'

record 0 logout as_user root unshare --net -- runuser -u "$first" -- env CODEX_REVOKE_TOKEN_URL_OVERRIDE=http://127.0.0.1:1 codex logout
record 0 reapply-logout apply
record 0 stays-logged-out as_user "$first" bash -c 'test ! -e ~/.codex/auth.json && test -f ~/.codex/dotm/chatgpt-auth.initialized'
record 0 after-logout-api request "$first" dotm-api api two
write_host 'package: nil'
record 0 no-credentials apply
record 0 no-credentials-settings check_settings "$first" danger-full-access never openai
write_host 'api_key_secret: "@/secrets/api-key.age", package: nil'
record 0 api-only apply
record 0 api-only-request request "$first" default api two
write_host 'package: nil, default_auth: :chatgpt'
record 2 missing-chat on_a 'dotm build --host lab'
write_host 'api_key_secret: "@/secrets/api-key.age", extra_config: '\''approval_policy = "never"'\'''
record 2 reserved-extra on_a 'dotm build --host lab'
write_host "$both, default_auth: :chatgpt"
record 0 restore-policy apply
write_host "$both, default_auth: :chatgpt, multi_agent: false"
record 0 disable-agents-plan plan
jq -e --arg dir "/home/$first/.codex/" '
  [.hosts[0].delete_candidates[].path | select(startswith($dir)) | ltrimstr($dir)] | sort ==
  ["AGENTS.md","agents/explorer.toml","agents/reviewer.toml","agents/tester.toml","agents/worker.toml"]
' "$out/disable-agents-plan.stdout" > /dev/null

on_a 'echo "# Codex withdrawn" > hosts/lab.rb'
record 0 withdrawn-plan plan
record 0 withdrawn-build on_a 'dotm build --json --host lab'
bundle=$(jq -er '.hosts[0].path' "$out/withdrawn-build.stdout")
on_a "cat -- '$bundle'" > "$out/withdrawn.bundle"
python3 - "$out" "$first" "$second" > "$out/withdrawn.frame" <<'PY'
import hashlib, json, sys
from pathlib import Path
out = Path(sys.argv[1])
payload = (out / "withdrawn.bundle").read_bytes()
host, = json.loads((out / "withdrawn-plan.stdout").read_bytes())["hosts"]
digest = hashlib.sha256(payload).hexdigest()
assert digest == host["bundle_sha256"]
roots = tuple(f"/home/{user}/.codex/" for user in sys.argv[2:])
items = [i for i in host["delete_candidates"] if i["path"].startswith(roots)]
common = {"config.toml", "dotm-chatgpt.config.toml", "dotm/chatgpt-auth.seed", "AGENTS.md",
          "agents/worker.toml", "agents/tester.toml", "agents/reviewer.toml", "agents/explorer.toml"}
expected = {f"/home/{user}/.codex/{path}" for user in sys.argv[2:] for path in common}
expected.update(f"/home/{sys.argv[2]}/.codex/{path}" for path in ("dotm-api.config.toml", "dotm/api-key"))
assert {i["path"] for i in items} == expected
decisions = [dict(path=i["path"], fingerprint=i["fingerprint"], action="delete") for i in items]
header = dict(frame_version=1, expect_sha256=digest, bundle_size=len(payload), delete_decisions=decisions)
sys.stdout.buffer.write(json.dumps(header).encode() + b"\n" + payload)
PY
record 0 withdraw remote admin-b 'sudo dotm __target --mode apply --json' < "$out/withdrawn.frame"
record 0 restore-backups as_user "$first" bash -s <<'GUEST'
set -euo pipefail
cd ~/.codex
for f in config.toml dotm-api.config.toml dotm-chatgpt.config.toml dotm/api-key dotm/chatgpt-auth.seed auth.json; do [[ ! -e $f ]]; done
test -f dotm/chatgpt-auth.initialized
test ! -e AGENTS.md
for role in worker tester explorer reviewer; do test ! -e "agents/$role.toml"; done
cmp agents/saved.txt <(echo '# user file')
GUEST
record 0 restore-plain-originals remote admin-b "sudo -n bash -s -- '$first' '$codex_dir' '$instructions_original' '$worker_original' '$config_original'" <<'GUEST'
set -euo pipefail
install -o "$1" -g "$1" -m 0600 "$3" "$2/AGENTS.md"
install -o "$1" -g "$1" -m 0600 "$4" "$2/agents/worker.toml"
install -o "$1" -g "$1" -m 0600 "$5" "$2/config.toml"
GUEST
record 0 decrypt-backup restore_age_fixture b "$first" .codex/dotm/api-key
record 0 verify-backup as_user "$first" bash -s <<'GUEST'
set -euo pipefail
cd ~/.codex
[[ $(stat -c %a dotm/api-key) == 600 ]]
cmp dotm/api-key <(echo fixture-codex-retired)
GUEST
record 0 keep-existing as_user "$second" bash -c 'test -f ~/.codex/dotm/chatgpt-auth.initialized && sha256sum ~/.codex/auth.json'
cmp "$out/prior-second.stdout" "$out/keep-existing.stdout"
record 0 clean-target remote b "pacman -Q openai-codex && test ! -e '$workspace' && ! findmnt -rn -t 9p,virtiofs"
if rg -aq 'fixture-codex-(access|api|refresh|retired|invalid)|eyJhbGciOiAibm9uZSJ9\.' "$out"; then
    echo 'A credential fixture reached the evidence output.' >&2
    exit 1
fi
printf 'Codex module acceptance passed on Arch Linux.\n'
