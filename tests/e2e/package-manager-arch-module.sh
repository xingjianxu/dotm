#!/usr/bin/env bash
set -euo pipefail
umask 077

[[ $# == 1 && -f $1/current/ssh_config ]] || {
    echo 'Usage: package-manager-arch-module.sh /data/dotm/runs/<fresh-dual-run>' >&2
    exit 2
}
run=$1
config=$run/current/ssh_config
out=$(mktemp -d "$run/package-manager-arch.XXXXXXXX")
printf 'Evidence directory %s\n' "$out"

remote() { timeout 2m ssh -T -o BatchMode=yes -o ConnectTimeout=5 -F "$config" "$@"; }
workspace=$(remote a 'mktemp -d /var/tmp/dotm-package-manager.XXXXXXXX')
on_a() { remote a "cd '$workspace' && $1"; }
root_guest() {
    local role=$1
    shift
    remote "admin-$role" "sudo -n $*"
}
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

validation_error() {
    local label=$1 path=$2 diagnostic=$3
    jq -e --arg path "$path" --arg diagnostic "$diagnostic" '
        any(.hosts[0].errors[]; .path == $path and
            (.message | contains("file validation failed") and contains($diagnostic)))
    ' "$out/$label.stdout" >/dev/null
}

target_only='! command -v ruby && ! findmnt -rn -t 9p,virtiofs'
record 0 a-version remote admin-a 'sha256sum /usr/bin/dotm; pacman -Q dotm pacman; paru --version; ruby -v; uname -r'
record 0 b-version remote admin-b "$target_only && sha256sum /usr/bin/dotm && pacman -Q dotm pacman && paru --version && uname -r"
diff <(head -n 1 "$out/a-version.stdout") <(head -n 1 "$out/b-version.stdout")
record 0 workspace on_a 'mkdir hosts'

snapshot() {
    root_guest "$1" 'bash -s' <<'GUEST'
set -euo pipefail
stat -c '%n %i %a %U:%G' /etc/{pacman,paru}.conf
find /etc -maxdepth 1 -name 'pacman.conf.bak*' -o -name 'paru.conf.bak*' |
    sort | xargs -r sha256sum
sha256sum /etc/{pacman,paru}.conf
GUEST
}
package_state() {
    root_guest "$1" 'bash -s' <<'GUEST'
set -euo pipefail
pacman -Q
sha256sum /var/log/pacman.log /etc/pacman.d/mirrorlist
find /var/lib/pacman/sync -maxdepth 1 -type f -print0 | sort -z | xargs -0 sha256sum
GUEST
}

for role in a b; do
    record 0 "$role-bind" root_guest "$role" 'dotm config set host lab'
    record 0 "$role-original" root_guest "$role" 'sha256sum /etc/{pacman,paru}.conf'
    record 0 "$role-original-attributes" root_guest "$role" 'stat -c "%n %a %U:%G" /etc/{pacman,paru}.conf'
    diff "$out/$role-original-attributes.stdout" <(printf '%s\n' '/etc/pacman.conf 644 root:root' '/etc/paru.conf 644 root:root')
    record 0 "$role-before-plan" snapshot "$role"
    record 0 "$role-package-state-before" package_state "$role"
done

on_a 'cat > hosts/lab.rb' <<'RUBY'
use_module "package-manager/arch"
RUBY
record 0 a-default-plan on_a 'dotm plan --sudo --json'
record 0 b-default-plan on_a 'dotm plan --host lab --sudo --json'
for role in a b; do
    record 0 "$role-after-plan" snapshot "$role"
    cmp "$out/$role-before-plan.stdout" "$out/$role-after-plan.stdout"
done
record 0 a-default-apply on_a 'dotm apply --sudo --json'
record 0 b-default-apply on_a 'dotm apply --host lab --sudo --json'

for role in a b; do
    record 0 "$role-default-effective" root_guest "$role" 'bash -s' <<'GUEST'
set -euo pipefail
for config in /etc/{pacman,paru}.conf; do
    [[ $(stat -c '%a:%U:%G' "$config") == 644:root:root ]]
    [[ $(head -n 1 "$config") == '# Managed by dotm (builtin/package-manager/arch)' ]]
done
diff <(pacman-conf --repo-list) <(printf '%s\n' core extra archlinuxcn)
grep -Fxq Color <(pacman-conf --verbose Color)
grep -Fxq 'SigLevel = PackageRequired' <(pacman-conf --verbose SigLevel)
grep -Fxq 'SigLevel = PackageTrustedOnly' <(pacman-conf --verbose SigLevel)
grep -Fxq 'https://mirrors.ustc.edu.cn/archlinuxcn/x86_64' <(pacman-conf -r archlinuxcn Server)
grep -Fxq '[evine]' /etc/paru.conf
if grep -Fqx SkipReview /etc/paru.conf; then exit 1; fi
runuser -u runner -- env PARU_CONF=/etc/paru.conf paru --version
GUEST
    record 0 "$role-backup" root_guest "$role" 'sha256sum /etc/{pacman,paru}.conf.bak | sed "s/\.bak$//"'
    cmp "$out/$role-original.stdout" "$out/$role-backup.stdout"
    record 0 "$role-default-state" snapshot "$role"
done
jq -e --slurp '.[0].hosts[0].bundle_sha256 == .[1].hosts[0].bundle_sha256' \
    "$out/a-default-apply.stdout" "$out/b-default-apply.stdout" >/dev/null

record 0 a-idempotent on_a 'dotm apply --sudo --json'
record 0 b-idempotent on_a 'dotm apply --host lab --sudo --json'
for role in a b; do
    jq -e '.hosts[0].changes | length == 2 and all(.change == "unchanged")' "$out/$role-idempotent.stdout" >/dev/null
    record 0 "$role-idempotent-state" snapshot "$role"
    cmp "$out/$role-default-state.stdout" "$out/$role-idempotent-state.stdout"
done

on_a 'cat > hosts/lab.rb' <<'RUBY'
use_module "package-manager/arch", multilib: true, extra_config: "VerbosePkgLists",
  paru_extra_config: ["NewsOnUpgrade", "CleanAfter"],
  pacman_repositories: { archlinuxcn: nil },
  paru_repositories: { evine: nil, fixture: "https://pkgbuild.example/tools.git" }
RUBY
record 0 a-custom-apply on_a 'dotm apply --sudo --json'
record 0 b-custom-apply on_a 'dotm apply --host lab --sudo --json'
for role in a b; do
    record 0 "$role-custom-effective" root_guest "$role" 'bash -s' <<'GUEST'
set -euo pipefail
diff <(pacman-conf --repo-list) <(printf '%s\n' core extra multilib)
grep -Fxq VerbosePkgLists <(pacman-conf --verbose VerbosePkgLists)
if grep -Fqx '[evine]' /etc/paru.conf; then exit 1; fi
grep -Fxq '[fixture]' /etc/paru.conf
grep -Fxq 'Url = https://pkgbuild.example/tools.git' /etc/paru.conf
grep -Fxq NewsOnUpgrade /etc/paru.conf
grep -Fxq CleanAfter /etc/paru.conf
runuser -u runner -- env PARU_CONF=/etc/paru.conf paru --version
GUEST
    record 0 "$role-custom-state" snapshot "$role"
done

# A repository policy can be injected by a pre-existing mirror list.
on_a 'cp hosts/lab.rb original-host.rb && printf "\nuse_module \"package-manager/arch\", color: false\n" >> hosts/lab.rb'
root_guest b 'bash -s' <<'GUEST'
set -euo pipefail
cp -p /etc/pacman.d/mirrorlist /etc/pacman.d/mirrorlist.issue129
printf '\nSigLevel = PackageOptional\n' >> /etc/pacman.d/mirrorlist
GUEST
mirror_rejection=0
record 1 b-mirror-signature-rejection on_a 'dotm apply --host lab --sudo --json' || mirror_rejection=$?
root_guest b 'mv -- /etc/pacman.d/mirrorlist.issue129 /etc/pacman.d/mirrorlist'
(( mirror_rejection == 0 ))
validation_error b-mirror-signature-rejection /etc/pacman.conf 'must require trusted package signatures'
record 0 b-mirror-signature-rejection-state snapshot b
cmp "$out/b-custom-state.stdout" "$out/b-mirror-signature-rejection-state.stdout"
on_a 'mv original-host.rb hosts/lab.rb'

record 0 module-validators on_a 'bash -s' <<'GUEST'
set -euo pipefail
bundle=$(dotm build | python3 -c 'import json,sys; print(json.load(sys.stdin)["path"])')
bsdtar -xOf "$bundle" manifest.json > original-manifest.json
GUEST
on_a 'cat > hosts/lab.rb' <<'RUBY'
use_module "package-manager/arch", extra_config: "SigLevel = Never", paru_extra_config: "SkipReview"
RUBY
record 2 invalid-extra on_a 'dotm build'

# Pass malformed staged data to the actual validation attributes emitted by the module.
for manager in pacman paru; do
    on_a "python3 - '$manager'" <<'PY'
import json
from pathlib import Path
import sys

path = f"/etc/{sys.argv[1]}.conf"
manifest = json.loads(Path("original-manifest.json").read_text())
entry, = (item for item in manifest["declarations"] if item["arguments"] == [path])
validator = entry["attributes"]["validate"]
candidate = "[options]\nDotmUnknownDirective\n"
Path("hosts/lab.rb").write_text(
    f'file "{path}", content: {json.dumps(candidate)}, validate: {json.dumps(validator)}\n'
)
PY
    record 1 "a-$manager-native-rejection" on_a 'dotm apply --sudo --json'
    record 1 "b-$manager-native-rejection" on_a 'dotm apply --host lab --sudo --json'
    for role in a b; do
        validation_error "$role-$manager-native-rejection" "/etc/$manager.conf" DotmUnknownDirective
        record 0 "$role-$manager-after-rejection" snapshot "$role"
        cmp "$out/$role-custom-state.stdout" "$out/$role-$manager-after-rejection.stdout"
    done
done

on_a 'echo "# Withdraw package-manager/arch" > hosts/lab.rb'
record 0 withdrawal-build on_a 'dotm build'
archive=$(jq -r .path "$out/withdrawal-build.stdout")
on_a "cat -- $(printf '%q' "$archive")" > "$out/withdrawal.bundle"

for role in a b; do
    if [[ $role == a ]]; then
        record 0 "$role-withdrawal-plan" on_a 'dotm plan --sudo --json'
    else
        record 0 "$role-withdrawal-plan" on_a 'dotm plan --host lab --sudo --json'
    fi
    python3 - "$out" "$role" > "$out/$role-withdrawal.frame" <<'PY'
import hashlib
import json
from pathlib import Path
import sys

evidence, role = Path(sys.argv[1]), sys.argv[2]
bundle = (evidence / "withdrawal.bundle").read_bytes()
plan, = json.loads((evidence / f"{role}-withdrawal-plan.stdout").read_text())["hosts"]
candidates = plan["delete_candidates"]
assert {c["path"] for c in candidates} == {"/etc/pacman.conf", "/etc/paru.conf"}
digest = hashlib.sha256(bundle).hexdigest()
assert plan["bundle_sha256"] == digest
decisions = [dict(path=c["path"], fingerprint=c["fingerprint"], action="keep") for c in candidates]
header = dict(frame_version=1, expect_sha256=digest, bundle_size=len(bundle), delete_decisions=decisions)
sys.stdout.buffer.write(json.dumps(header).encode() + b"\n" + bundle)
PY
    record 0 "$role-withdrawal-keep" root_guest "$role" 'dotm apply --bundle - --json' < "$out/$role-withdrawal.frame"
    if [[ $role == a ]]; then
        record 0 "$role-withdrawal-follow-up" on_a 'dotm plan --sudo --json'
    else
        record 0 "$role-withdrawal-follow-up" on_a 'dotm plan --host lab --sudo --json'
    fi
    jq -e '.hosts[0].delete_candidates == []' "$out/$role-withdrawal-follow-up.stdout" >/dev/null
    record 0 "$role-state-kept" snapshot "$role"
    cmp "$out/$role-custom-state.stdout" "$out/$role-state-kept.stdout"
    record 0 "$role-restored" root_guest "$role" 'bash -s' <<'GUEST'
set -euo pipefail
for config in /etc/{pacman,paru}.conf; do
    install -o root -g root -m 0644 "$config.bak" "$config"
done
diff <(pacman-conf --repo-list) <(printf '%s\n' core extra)
runuser -u runner -- env PARU_CONF=/etc/paru.conf paru --version >&2
sha256sum /etc/{pacman,paru}.conf
GUEST
    cmp "$out/$role-original.stdout" "$out/$role-restored.stdout"
    record 0 "$role-restored-attributes" root_guest "$role" 'stat -c "%n %a %U:%G" /etc/{pacman,paru}.conf'
    cmp "$out/$role-original-attributes.stdout" "$out/$role-restored-attributes.stdout"
    record 0 "$role-package-state-after" package_state "$role"
    cmp "$out/$role-package-state-before.stdout" "$out/$role-package-state-after.stdout"
done
record 0 b-target-only remote admin-b "$target_only"
