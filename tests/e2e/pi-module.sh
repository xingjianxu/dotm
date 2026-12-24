#!/usr/bin/env bash
# VM-A builds the bundle. VM-B needs paru as labadmin or an installed pi-coding-agent-bin.
set -Eeuo pipefail
umask 077
[[ $# == 1 && -f $1/current/ssh_config ]] || {
    echo 'Usage: pi-module.sh /data/dotm/runs/<dual-run>' >&2
    exit 2
}
config=$1/current/ssh_config
out=$(mktemp -d "$1/pi-module.XXXXXXXX")
printf 'Evidence directory %s\n' "$out"
trap 'echo "Stopped at line $LINENO. Evidence in $out" >&2' ERR

remote() { timeout 15m ssh -T -F "$config" "$@"; }
source "$(dirname "$0")/age-fixture.sh"
record() {
    local expected=$1 label=$2 status=0
    shift 2
    "$@" > "$out/$label.stdout" 2> "$out/$label.stderr" || status=$?
    printf '%s\t%s\t%s\n' "$label" "$expected" "$status" | tee -a "$out/status"
    [[ $status == "$expected" ]]
}
workspace=$(remote a 'mktemp -d /var/tmp/dotm-pi.XXXXXXXX')
suffix=${workspace##*.}
account=pi${suffix,,}
on_a() { remote a "cd '$workspace' && $1"; }
as_user() { remote admin-b "cd /tmp && sudo -n runuser -u $account -- $1"; }
plan() { on_a 'dotm plan --host lab --json'; }
apply() { on_a 'dotm apply --host lab --json'; }
secret() { printf '%s\n' "$2" | on_a "dotm secret encrypt secrets/$1.age"; }
probe() {
    remote admin-b "sudo -n unshare --net bash -c 'set -e; ip link set lo up
        cd /home/$account; exec runuser -u $account -- timeout 90 python - $1'" \
        < "$(dirname "$0")/pi/probe.py"
}
target_only() { remote b "test ! -e '$workspace' && ! findmnt -rn -t 9p,virtiofs"; }

record 0 versions-a remote a 'sha256sum /usr/bin/dotm && pacman -Q dotm ruby'
record 0 versions-b remote b 'sha256sum /usr/bin/dotm && pacman -Q dotm && uname -r'
diff <(head -1 "$out/versions-a.stdout") <(head -1 "$out/versions-b.stdout")
record 0 target-before target_only
record 0 setup remote admin-b "sudo -n bash -s -- '$account'" <<'GUEST'
set -eu
dotm config set host lab
dotm config set aur_user labadmin
useradd -m -U "$1"
GUEST
record 0 prior as_user 'bash -s' <<'GUEST'
set -eu
umask 077
mkdir -p ~/.pi/agent
cd ~/.pi/agent
echo '{"providers":{"openai":{"apiKey":"fixture-pi-retired"}}}' > models.json
echo '{"theme":"light"}' > settings.json
echo '{"groq":{"type":"api_key","key":"fixture-pi-login"}}' > auth.json
sha256sum auth.json
GUEST
on_a 'mkdir -p hosts'
record 0 age-fixture seed_age_fixture "$workspace" b
for name in openai anthropic company; do
    record 0 "seed-$name" secret "$name.key" "fixture-pi-$name-one"
done
write_host() {
    on_a 'cat > hosts/lab.rb' <<RUBY
for_user "$account" do
  use_module "ai/pi", $1
    providers: {
      openai: { api_key_secret: "@/secrets/openai.key.age" },
      $2
      company: {
        api_key_secret: "@/secrets/company.key.age", baseUrl: "http://127.0.0.1:18324/v1",
        api: "openai-completions",
        models: [{ id: "dotm-test", reasoning: true, contextWindow: 128000, maxTokens: 4096 }]
      }
    },
    extra_config: { defaultProvider: "company", defaultModel: "dotm-test", defaultThinkingLevel: "high" }
end
RUBY
}

write_host '' 'anthropic: { api_key_secret: "@/secrets/anthropic.key.age" },'
record 0 build on_a 'dotm build --json --host lab'
bundle=$(jq -er '.hosts[0].path' "$out/build.stdout")
on_a "zstd -dc -- '$bundle'" > "$out/build.tar"
record 0 preview plan
jq -e '.hosts[0].changes[] | select(.path | endswith("/models.json")) |
    .encrypted_backup and any(.diff[];
      .attribute == "content" and .before == "redacted" and .after == "redacted")' \
    "$out/preview.stdout" > /dev/null
record 0 initial apply
settings=$(fixture_original_payload "$out/initial.stdout" "/home/$account/.pi/agent/settings.json")
models=$(fixture_original_payload "$out/initial.stdout" "/home/$account/.pi/agent/models.json")
record 0 original-settings remote admin-b "sudo -n cmp '$settings' -" < <(echo '{"theme":"light"}')
record 0 original-models remote admin-b "sudo -n stat -c '%a:%U' '$models'"
grep -Fxq '600:root' "$out/original-models.stdout"
jq -e --arg sha "$(jq -er '.hosts[0].sha256' "$out/build.stdout")" \
    '.hosts[0].bundle_sha256 == $sha' "$out/initial.stdout" > /dev/null
record 0 installed remote b 'pacman -Q pi-coding-agent-bin python && pi --version'
record 0 files as_user 'bash -s' <<'GUEST'
set -euo pipefail
source "$(dirname "$0")/original-fixture.sh"
cd ~/.pi/agent
[[ $(stat -c %a:%U .) == 700:"$(id -un)" ]]
for file in models.json settings.json; do
    [[ $(stat -c %a:%U "$file") == 600:"$(id -un)" ]]
done
GUEST
record 0 probe-initial probe initial
record 0 repeat apply
jq -e '.hosts[0] | .status == "succeeded" and
    (.changes | length > 0 and all(.change == "unchanged")) and
    (.packages.official // [] | length == 0) and (.packages.aur // [] | length == 0)' \
    "$out/repeat.stdout" > /dev/null

record 0 rotate secret company.key fixture-pi-company-two
record 0 apply-rotation apply
record 0 probe-rotation probe rotated
snapshot() { as_user 'bash -c "cd ~/.pi/agent && sha256sum auth.json models.json* settings.json* && stat -c %i models.json"'; }
record 0 before-invalid snapshot
record 0 bad-key secret company.key '!fixture-pi-command'
record 1 reject-invalid apply
grep -Fq 'output redacted for sensitive file' "$out/reject-invalid.stderr"
record 0 after-invalid snapshot
cmp "$out/before-invalid.stdout" "$out/after-invalid.stdout"
record 0 reset secret company.key fixture-pi-company-two
write_host 'package: nil,' ''
record 0 withdraw-one apply
record 0 probe-remaining probe withdraw-one

on_a 'echo "# Pi withdrawn" > hosts/lab.rb'
record 0 withdrawn-plan plan
record 0 withdrawn-build on_a 'dotm build --json --host lab'
bundle=$(jq -er '.hosts[0].path' "$out/withdrawn-build.stdout")
on_a "cat -- '$bundle'" > "$out/withdrawn.bundle"
python3 - "$out" "$account" > "$out/withdrawn.frame" <<'PY'
import hashlib, json, sys
from pathlib import Path
out = Path(sys.argv[1])
payload = (out / "withdrawn.bundle").read_bytes()
host, = json.loads((out / "withdrawn-plan.stdout").read_bytes())["hosts"]
digest = hashlib.sha256(payload).hexdigest()
assert digest == host["bundle_sha256"]
root = f"/home/{sys.argv[2]}/.pi/agent/"
items = [i for i in host["delete_candidates"] if i["path"].startswith(root)]
assert {i["path"] for i in items} == {root + "models.json", root + "settings.json"}
decisions = [dict(path=i["path"], fingerprint=i["fingerprint"], action="delete") for i in items]
header = dict(frame_version=1, expect_sha256=digest, bundle_size=len(payload), delete_decisions=decisions)
sys.stdout.buffer.write(json.dumps(header).encode() + b"\n" + payload)
PY
record 0 withdraw remote admin-b 'sudo -n dotm __target --mode apply --json' < "$out/withdrawn.frame"
record 0 decrypt-backup restore_age_fixture b "$account" .pi/agent/models.json
record 0 restore-settings remote admin-b "sudo -n bash -ec 'test ! -e /home/$account/.pi/agent/settings.json; install -o $account -g $account -m 0600 $settings /home/$account/.pi/agent/settings.json'"
record 0 restore as_user 'bash -s' <<'GUEST'
set -euo pipefail
cd ~/.pi/agent
[[ $(stat -c %a models.json) == 600 ]]
cmp models.json <(echo '{"providers":{"openai":{"apiKey":"fixture-pi-retired"}}}')
cmp settings.json <(echo '{"theme":"light"}')
sha256sum auth.json
GUEST
cmp "$out/prior.stdout" "$out/restore.stdout"
record 0 target-after target_only
record 0 state remote admin-b 'sudo -n python -' <<'PY'
from pathlib import Path
db = Path("/var/lib/dotm/state/state.db")
assert db.is_file()
for path in db.parent.glob("state.db*"):
    assert b"fixture-pi-" not in path.read_bytes()
PY
if grep -raFq 'fixture-pi-' "$out"; then
    echo 'A credential fixture reached the evidence output.' >&2
    exit 1
fi
echo 'Pi module acceptance passed on Arch Linux.'
