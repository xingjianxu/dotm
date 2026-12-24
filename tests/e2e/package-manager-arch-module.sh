#!/usr/bin/env bash
set -euo pipefail
source "$(dirname "$0")/original-fixture.sh"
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

target_only='! findmnt -rn -t 9p,virtiofs'
record 0 a-version remote admin-a 'sha256sum /usr/bin/dotm; pacman -Q dotm pacman; paru --version; ruby -v; uname -r'
record 0 b-version remote admin-b "$target_only && sha256sum /usr/bin/dotm && pacman -Q dotm pacman && paru --version && uname -r"
diff <(head -n 1 "$out/a-version.stdout") <(head -n 1 "$out/b-version.stdout")
grep -Eq '^ruby 3\.4\.' "$out/a-version.stdout"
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

mirrorlist_checksum() {
    root_guest "$1" 'sha256sum /etc/pacman.d/mirrorlist'
}

tuna_mirrors() {
    local role=$1
    shift
    root_guest "$role" "bash -s -- $*" <<'GUEST'
set -euo pipefail
for repo do
    servers=$(pacman-conf --repo "$repo" Server)
    diff <(printf '%s\n' "$servers") <(
        printf 'https://mirrors.tuna.tsinghua.edu.cn/archlinux/%s/os/x86_64\n' "$repo"
    )
    printf '[%s]\n%s\n' "$repo" "$servers"
done
GUEST
}

for role in a b; do
    record 0 "$role-bind" root_guest "$role" 'dotm config set host lab'
    record 0 "$role-original" root_guest "$role" 'sha256sum /etc/{pacman,paru}.conf'
    record 0 "$role-original-attributes" root_guest "$role" 'stat -c "%n %a %U:%G" /etc/{pacman,paru}.conf'
    diff "$out/$role-original-attributes.stdout" <(printf '%s\n' '/etc/pacman.conf 644 root:root' '/etc/paru.conf 644 root:root')
    record 0 "$role-before-plan" snapshot "$role"
    record 0 "$role-package-state-before" package_state "$role"
    record 0 "$role-mirrorlist-before" mirrorlist_checksum "$role"
done

on_a 'cat > hosts/lab.rb' <<'RUBY'
use_module "package-manager/arch", package: nil
RUBY
record 0 a-default-plan on_a 'dotm plan --json'
record 0 b-default-plan on_a 'dotm plan --host lab --json'
for role in a b; do
    record 0 "$role-after-plan" snapshot "$role"
    cmp "$out/$role-before-plan.stdout" "$out/$role-after-plan.stdout"
done
record 0 a-default-apply on_a 'dotm apply --json'
record 0 b-default-apply on_a 'dotm apply --host lab --json'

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
grep -Fxq 'https://mirrors.tuna.tsinghua.edu.cn/archlinuxcn/x86_64' <(pacman-conf -r archlinuxcn Server)
if grep -Fqx '[evine]' /etc/paru.conf; then exit 1; fi
if grep -Fqx SkipReview /etc/paru.conf; then exit 1; fi
runuser -u runner -- env PARU_CONF=/etc/paru.conf paru --version
GUEST
    record 0 "$role-default-official-mirrors" tuna_mirrors "$role" core extra
    pacman_original=$(fixture_original_payload "$out/$role-default-apply.stdout" /etc/pacman.conf)
    paru_original=$(fixture_original_payload "$out/$role-default-apply.stdout" /etc/paru.conf)
    record 0 "$role-backup" root_guest "$role" "sha256sum '$pacman_original' '$paru_original' |
        awk 'NR == 1 {print \$1, \" /etc/pacman.conf\"} NR == 2 {print \$1, \" /etc/paru.conf\"}'"
    cmp "$out/$role-original.stdout" "$out/$role-backup.stdout"
    record 0 "$role-default-state" snapshot "$role"
done
jq -e --slurp '.[0].hosts[0].bundle_sha256 == .[1].hosts[0].bundle_sha256' \
    "$out/a-default-apply.stdout" "$out/b-default-apply.stdout" >/dev/null

record 0 a-idempotent on_a 'dotm apply --json'
record 0 b-idempotent on_a 'dotm apply --host lab --json'
for role in a b; do
    jq -e '.hosts[0].changes | length == 2 and all(.change == "unchanged")' "$out/$role-idempotent.stdout" >/dev/null
    record 0 "$role-idempotent-state" snapshot "$role"
    cmp "$out/$role-default-state.stdout" "$out/$role-idempotent-state.stdout"
done

on_a 'cat > hosts/lab.rb' <<'RUBY'
use_module "package-manager/arch", package: nil,
  official_mirrors: "https://single.example/$repo/os/$arch"
RUBY
record 0 a-single-mirror-apply on_a 'dotm apply --json'
record 0 b-single-mirror-apply on_a 'dotm apply --host lab --json'
for role in a b; do
    record 0 "$role-single-mirror-effective" root_guest "$role" 'bash -s' <<'GUEST'
set -euo pipefail
repos=$(pacman-conf --repo-list)
diff <(printf '%s\n' "$repos") <(printf '%s\n' core extra archlinuxcn)
for repo in core extra; do
    servers=$(pacman-conf --repo "$repo" Server)
    diff <(printf '%s\n' "$servers") <(printf 'https://single.example/%s/os/x86_64\n' "$repo")
    printf '[%s]\n%s\n' "$repo" "$servers"
done
GUEST
    record 0 "$role-mirrorlist-after-single" mirrorlist_checksum "$role"
    cmp "$out/$role-mirrorlist-before.stdout" "$out/$role-mirrorlist-after-single.stdout"
done

on_a 'cat > hosts/lab.rb' <<'RUBY'
use_module "package-manager/arch", package: nil, multilib: true, extra_config: "VerbosePkgLists",
  paru_extra_config: ["NewsOnUpgrade", "CleanAfter"],
  official_mirrors: ["https://z.example/$repo/os/$arch", "https://a.example/$repo/$arch", "https://z.example/$repo/os/$arch"],
  pacman_repositories: { archlinuxcn: nil, fixture: "https://third-party.example/$repo/$arch" },
  paru_repositories: { evine: "https://gitee.com/evine/wechat-bin", fixture: "https://pkgbuild.example/tools.git" }
RUBY
record 0 a-custom-apply on_a 'dotm apply --json'
record 0 b-custom-apply on_a 'dotm apply --host lab --json'
for role in a b; do
    record 0 "$role-custom-effective" root_guest "$role" 'bash -s' <<'GUEST'
set -euo pipefail
repos=$(pacman-conf --repo-list)
diff <(printf '%s\n' "$repos") <(printf '%s\n' core extra multilib fixture)
for repo in core extra multilib; do
    servers=$(pacman-conf --repo "$repo" Server)
    diff <(printf '%s\n' "$servers") <(
        printf 'https://z.example/%s/os/x86_64\nhttps://a.example/%s/x86_64\n' "$repo" "$repo"
    )
    printf '[%s]\n%s\n' "$repo" "$servers"
done
servers=$(pacman-conf --repo fixture Server)
diff <(printf '%s\n' "$servers") <(printf '%s\n' 'https://third-party.example/fixture/x86_64')
printf '[fixture]\n%s\n' "$servers"
global_policy=$(pacman-conf --verbose SigLevel)
for repo in core extra multilib fixture; do
    policy=$(pacman-conf --repo "$repo" --verbose SigLevel)
    policy=${policy:-$global_policy}
    grep -Fxq 'SigLevel = PackageRequired' <<<"$policy"
    grep -Fxq 'SigLevel = PackageTrustedOnly' <<<"$policy"
    printf '[%s]\n%s\n' "$repo" "$policy"
done
grep -Fxq VerbosePkgLists <(pacman-conf --verbose VerbosePkgLists)
grep -Fxq '[evine]' /etc/paru.conf
grep -Fxq 'Url = https://gitee.com/evine/wechat-bin' /etc/paru.conf
grep -Fxq '[fixture]' /etc/paru.conf
grep -Fxq 'Url = https://pkgbuild.example/tools.git' /etc/paru.conf
grep -Fxq NewsOnUpgrade /etc/paru.conf
grep -Fxq CleanAfter /etc/paru.conf
runuser -u runner -- env PARU_CONF=/etc/paru.conf paru --version
GUEST
    record 0 "$role-mirrorlist-after-custom" mirrorlist_checksum "$role"
    cmp "$out/$role-mirrorlist-before.stdout" "$out/$role-mirrorlist-after-custom.stdout"
done

on_a 'sed -i "/^[[:space:]]*official_mirrors:/d" hosts/lab.rb'
record 0 a-default-mirrors-restored on_a 'dotm apply --json'
record 0 b-default-mirrors-restored on_a 'dotm apply --host lab --json'
for role in a b; do
    record 0 "$role-default-mirrors-restored-effective" tuna_mirrors "$role" core extra multilib
done

on_a 'cat >> hosts/lab.rb' <<'RUBY'
use_module "package-manager/arch", official_mirrors: nil
RUBY
record 0 a-mirrorlist-fallback-apply on_a 'dotm apply --json'
record 0 b-mirrorlist-fallback-apply on_a 'dotm apply --host lab --json'
for role in a b; do
    record 0 "$role-mirrorlist-fallback-effective" root_guest "$role" 'bash -s' <<'GUEST'
set -euo pipefail
expected_config=$(mktemp)
trap 'rm -f "$expected_config"' EXIT
{
    printf '%s\n' '[options]' 'Architecture = auto'
    for repo in core extra multilib; do
        printf '[%s]\nInclude = /etc/pacman.d/mirrorlist\n' "$repo"
    done
} > "$expected_config"
for repo in core extra multilib; do
    expected=$(pacman-conf --config "$expected_config" --repo "$repo" Server)
    servers=$(pacman-conf --repo "$repo" Server)
    [[ -n $expected ]]
    diff <(printf '%s\n' "$servers") <(printf '%s\n' "$expected")
    printf '[%s]\n%s\n' "$repo" "$servers"
done
GUEST
    record 0 "$role-mirrorlist-after-fallback" mirrorlist_checksum "$role"
    cmp "$out/$role-mirrorlist-before.stdout" "$out/$role-mirrorlist-after-fallback.stdout"
    record 0 "$role-fallback-state" snapshot "$role"
done

# A repository policy can be injected by a pre-existing mirror list.
on_a 'cp hosts/lab.rb original-host.rb && printf "\nuse_module \"package-manager/arch\", color: false\n" >> hosts/lab.rb'
root_guest b 'bash -s' <<'GUEST'
set -euo pipefail
cp -p /etc/pacman.d/mirrorlist /etc/pacman.d/mirrorlist.issue129
printf '\nSigLevel = PackageOptional\n' >> /etc/pacman.d/mirrorlist
GUEST
mirror_rejection=0
record 1 b-mirror-signature-rejection on_a 'dotm apply --host lab --json' || mirror_rejection=$?
root_guest b 'mv -- /etc/pacman.d/mirrorlist.issue129 /etc/pacman.d/mirrorlist'
(( mirror_rejection == 0 ))
validation_error b-mirror-signature-rejection /etc/pacman.conf 'must require trusted package signatures'
record 0 b-mirror-signature-rejection-state snapshot b
cmp "$out/b-fallback-state.stdout" "$out/b-mirror-signature-rejection-state.stdout"
on_a 'mv original-host.rb hosts/lab.rb'

record 0 module-validators on_a 'bash -s' <<'GUEST'
set -euo pipefail
bundle=$(dotm build --json | python3 -c 'import json,sys; print(json.load(sys.stdin)["hosts"][0]["path"])')
bsdtar -xOf "$bundle" manifest.json > original-manifest.json
GUEST
on_a 'cat > hosts/lab.rb' <<'RUBY'
use_module "package-manager/arch", extra_config: "SigLevel = Never", paru_extra_config: "SkipReview"
RUBY
record 2 invalid-extra on_a 'dotm build --json'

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
    record 1 "a-$manager-native-rejection" on_a 'dotm apply --json'
    record 1 "b-$manager-native-rejection" on_a 'dotm apply --host lab --json'
    for role in a b; do
        validation_error "$role-$manager-native-rejection" "/etc/$manager.conf" DotmUnknownDirective
        record 0 "$role-$manager-after-rejection" snapshot "$role"
        cmp "$out/$role-fallback-state.stdout" "$out/$role-$manager-after-rejection.stdout"
    done
done

on_a 'echo "# Withdraw package-manager/arch" > hosts/lab.rb'
record 0 withdrawal-build on_a 'dotm build --json'
archive=$(jq -r '.hosts[0].path' "$out/withdrawal-build.stdout")
on_a "cat -- $(printf '%q' "$archive")" > "$out/withdrawal.bundle"

for role in a b; do
    if [[ $role == a ]]; then
        record 0 "$role-withdrawal-plan" on_a 'dotm plan --json'
    else
        record 0 "$role-withdrawal-plan" on_a 'dotm plan --host lab --json'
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
    record 0 "$role-withdrawal-keep" root_guest "$role" 'dotm __target --mode apply --json' < "$out/$role-withdrawal.frame"
    if [[ $role == a ]]; then
        record 0 "$role-withdrawal-follow-up" on_a 'dotm plan --json'
    else
        record 0 "$role-withdrawal-follow-up" on_a 'dotm plan --host lab --json'
    fi
    jq -e '.hosts[0].delete_candidates == []' "$out/$role-withdrawal-follow-up.stdout" >/dev/null
    record 0 "$role-state-kept" snapshot "$role"
    cmp "$out/$role-fallback-state.stdout" "$out/$role-state-kept.stdout"
    pacman_original=$(fixture_original_payload "$out/$role-default-apply.stdout" /etc/pacman.conf)
    paru_original=$(fixture_original_payload "$out/$role-default-apply.stdout" /etc/paru.conf)
    record 0 "$role-restored" root_guest "$role" "bash -s -- '$pacman_original' '$paru_original'" <<'GUEST'
set -euo pipefail
install -o root -g root -m 0644 "$1" /etc/pacman.conf
install -o root -g root -m 0644 "$2" /etc/paru.conf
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
