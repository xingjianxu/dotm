#!/usr/bin/env bash
set -euo pipefail
source "$(dirname "$0")/original-fixture.sh"
umask 077

[[ $# -ge 1 && $# -le 2 && -f $1/current/ssh_config ]] || {
    printf '%s\n' 'Usage: caddy-module.sh /data/dotm/runs/<dual-run> [official|cloudflare|both]' >&2
    exit 2
}
config=$1/current/ssh_config
case ${2:-both} in
    official) roles=(b) ;;
    cloudflare) roles=(a) ;;
    both) roles=(b a) ;;
    *) exit 2 ;;
esac
out=$(mktemp -d "$1/caddy-module.XXXXXXXX")
printf 'Evidence directory %s\n' "$out"

remote() { timeout 20m ssh -T -o BatchMode=yes -o ConnectTimeout=5 -F "$config" "$@"; }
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
workspace=$(remote a 'mktemp -d /var/tmp/dotm-caddy.XXXXXXXX')
on_a() { remote a "cd '$workspace' && $1"; }
config_file=/etc/caddy/Caddyfile
vendor_unit=/usr/lib/systemd/system/caddy.service
bad_token=dotm-caddy-malformed-test-token

record 0 a-version remote admin-a 'sha256sum /usr/bin/dotm && pacman -Q dotm systemd && ruby --disable-gems -rerb -e "puts RUBY_VERSION"'
if [[ " ${roles[*]} " == *' a '* ]]; then
    record 0 paru-version remote admin-a 'paru --version'
fi
record 0 b-version remote admin-b 'sha256sum /usr/bin/dotm && pacman -Q dotm systemd && ! command -v git && ! findmnt -rn -t 9p,virtiofs'
diff <(head -1 "$out/a-version.stdout") <(head -1 "$out/b-version.stdout")

for role in "${roles[@]}"; do
    logical=lab
    [[ $role == b ]] || logical=control
    record 0 "$role-clean-target" root_guest "$role" "bash -s -- '$logical'" <<'GUEST'
set -euo pipefail
! pacman -Q caddy
! pacman -Q caddy-cloudflare
[[ ! -e /etc/caddy/Caddyfile ]]
/usr/bin/dotm config set host "$1"
if [[ $1 == control ]]; then /usr/bin/dotm config set aur_user labadmin; fi
GUEST
done
record 0 install-workspace on_a 'bash -s' <<'WORKSPACE'
mkdir hosts features
printf '%s\n' 'aur_packages "caddy-cloudflare"' > hosts/control.rb
printf '%s\n' 'packages "caddy"' > hosts/lab.rb
WORKSPACE
for role in "${roles[@]}"; do
    if [[ $role == b ]]; then
        record 0 official-install on_a 'dotm apply --host lab --json'
        record 0 official-installed remote admin-b 'pacman -Q caddy'
    else
        record 0 aur-preview on_a 'dotm plan --json'
        grep -Fq caddy-cloudflare "$out/aur-preview.stdout"
        record 0 aur-install on_a 'dotm apply --json'
        record 0 cloudflare-installed remote admin-a 'pacman -Q caddy-cloudflare && caddy list-modules | grep -Fx dns.providers.cloudflare'
    fi
done

for role in "${roles[@]}"; do
    record 0 "$role-vendor-before" root_guest "$role" "sha256sum '$config_file' '$vendor_unit'; systemctl cat caddy.service"
    record 0 "$role-fixture" root_guest "$role" 'bash -s' <<'GUEST'
set -euo pipefail
install -d -m 0755 /srv/dotm-caddy
printf '%s\n' static-site > /srv/dotm-caddy/index.html
install -d -m 0755 /etc/caddy/conf.d
cat > /etc/caddy/conf.d/dotm-e2e.caddy <<'CADDY'
http://127.0.0.1:18083 {
    respond "imported-site"
}
CADDY
GUEST
done
if [[ " ${roles[*]} " == *' a '* ]]; then
    record 0 bad-token-input root_guest a "bash -s -- '$bad_token'" <<'GUEST'
set -euo pipefail
umask 077
printf 'CF_API_TOKEN=%s\n' "$1" > /var/lib/caddy/envfile
GUEST
fi
record 0 workspace on_a 'bash -s' <<'WORKSPACE'
set -euo pipefail
cat > features/proxy.rb <<'RUBY'
caddy.host "http://127.0.0.1:18081", reverse_proxy: "127.0.0.1:18082"
RUBY
cat > features/content.rb <<'RUBY'
caddy.host "http://127.0.0.1:18084", file_server: "/srv/dotm-caddy"
caddy.host "http://127.0.0.1:18082", body: 'respond "upstream-v1"'
caddy.host "https://127.0.0.1:18443", body: "tls internal\nroot * /srv/dotm-caddy\nfile_server"
RUBY
cat > hosts/lab.rb <<'RUBY'
use_module "network/caddy", extra_config: "import /etc/caddy/conf.d/*.caddy"
use_feature "proxy"
use_feature "content"
RUBY
cat > hosts/control.rb <<'RUBY'
use_module "network/caddy", package: "caddy-cloudflare", extra_config: "import /etc/caddy/conf.d/*.caddy"
use_feature "proxy"
use_feature "content"
RUBY
WORKSPACE

check_response() {
    remote "admin-$1" "test \"\$(curl -fsS http://127.0.0.1:18081)\" = '$2' &&
        test \"\$(curl -kfsS https://127.0.0.1:18443)\" = static-site &&
        test \"\$(curl -fsS http://127.0.0.1:18084)\" = static-site &&
        test \"\$(curl -fsS http://127.0.0.1:18083)\" = imported-site"
}
for role in "${roles[@]}"; do
    args='--host lab'
    [[ $role == b ]] || args=''
    record 0 "$role-takeover" on_a "dotm apply $args --json"
    record 0 "$role-response" check_response "$role" upstream-v1
    payload=$(fixture_original_payload "$out/$role-takeover.stdout" "$config_file")
    record 0 "$role-backup" root_guest "$role" "sha256sum '$payload'; stat -c '%U %G %a' '$config_file'"
    test "$(awk 'NR==1 {print $1}' "$out/$role-vendor-before.stdout")" = "$(awk 'NR==1 {print $1}' "$out/$role-backup.stdout")"
    grep -Fx 'root root 644' "$out/$role-backup.stdout"
    record 0 "$role-vendor-after" root_guest "$role" "sha256sum '$vendor_unit'; systemctl cat caddy.service"
    diff -u <(tail -n +2 "$out/$role-vendor-before.stdout") "$out/$role-vendor-after.stdout"
    record 0 "$role-active-before" remote "admin-$role" 'systemctl show caddy.service --property=MainPID --value'
done

if [[ " ${roles[*]} " == *' b '* ]]; then
    record 0 change on_a 'sed -i s/upstream-v1/upstream-v2/ features/content.rb'
    record 0 reload on_a 'dotm apply --host lab --json'
    record 0 b-response-v2 check_response b upstream-v2
    record 0 pid-after remote admin-b 'systemctl show caddy.service --property=MainPID --value'
    diff -u "$out/b-active-before.stdout" "$out/pid-after.stdout"
    record 0 idem on_a 'dotm apply --host lab --json'
    python3 - "$out/idem.stdout" <<'PY'
import json
import sys
report = json.load(open(sys.argv[1]))["hosts"][0]
assert all(change["change"] == "unchanged" for change in report["changes"]), report
assert not report["actions"], report
PY

    record 0 b-before-invalid root_guest b "sha256sum '$config_file'"
    record 0 duplicate on_a 'cp hosts/lab.rb hosts/lab-good.rb &&
        printf "%s\n" "use_module \"network/caddy\", caddyfile: \"http://127.0.0.1:18081 {\\nrespond duplicate\\n}\"" >> hosts/lab.rb'
    record 1 duplicate-rejected on_a 'dotm apply --host lab --json'
    grep -Fq 'Caddy could not validate' "$out/duplicate-rejected.stdout" "$out/duplicate-rejected.stderr"
    record 0 b-after-invalid root_guest b "sha256sum '$config_file'"
    diff -u "$out/b-before-invalid.stdout" "$out/b-after-invalid.stdout"
    record 0 b-still-serving check_response b upstream-v2
    record 0 b-no-extra-backup root_guest b 'test ! -e /etc/caddy/Caddyfile.bak.1'
    record 0 restore-declaration on_a 'mv hosts/lab-good.rb hosts/lab.rb'

    record 0 fixture-certificate root_guest b 'sha256sum /var/lib/caddy/pki/authorities/local/root.crt'
    record 0 home-certificate root_guest b 'bash -s' <<'GUEST'
set -euo pipefail
install -o caddy -g caddy -m 0700 -d /home/dotm-caddy
for ext in crt key; do
    install -o caddy -g caddy -m 0600 "/var/lib/caddy/certificates/local/127.0.0.1/127.0.0.1.$ext" "/home/dotm-caddy/site.$ext"
done
GUEST
    record 0 sandbox-config on_a 'bash -s' <<'WORKSPACE'
cat >> hosts/lab.rb <<'RUBY'
caddy.host "https://127.0.0.1:18444", body: <<~CADDY
  tls /home/dotm-caddy/site.crt /home/dotm-caddy/site.key
  respond "home certificate fixture"
CADDY
RUBY
WORKSPACE
    record 1 home-cert-rejected on_a 'dotm apply --host lab --json'
    grep -Fq 'Caddy could not validate' "$out/home-cert-rejected.stdout" "$out/home-cert-rejected.stderr"
    record 0 b-after-home-cert root_guest b "sha256sum '$config_file'"
    diff -u "$out/b-before-invalid.stdout" "$out/b-after-home-cert.stdout"

    record 0 withdraw-preview on_a 'truncate -s 0 hosts/lab.rb && dotm plan --host lab --json'
    record 0 withdraw-build on_a 'dotm build --json --host lab'
    archive=$(python3 -c 'import json, sys; print(json.load(sys.stdin)["hosts"][0]["path"])' < "$out/withdraw-build.stdout")
    on_a "cat -- $(printf '%q' "$archive")" > "$out/withdraw.bundle"
    python3 - "$out/withdraw-preview.stdout" "$out/withdraw.bundle" > "$out/withdraw.frame" <<'PYTHON'
import hashlib
import json
import sys
from pathlib import Path

host, = json.load(open(sys.argv[1]))["hosts"]
blob = Path(sys.argv[2]).read_bytes()
digest = hashlib.sha256(blob).hexdigest()
assert digest == host["bundle_sha256"]
candidate, = host["delete_candidates"]
assert candidate["path"] == "/etc/caddy/Caddyfile"
decision = dict(path=candidate["path"], action="keep", fingerprint=candidate["fingerprint"])
header = dict(frame_version=1, expect_sha256=digest, bundle_size=len(blob), delete_decisions=[decision])
sys.stdout.buffer.write(json.dumps(header).encode() + b"\n" + blob)
PYTHON
    record 0 withdraw-keep root_guest b '/usr/bin/dotm __target --mode apply --json' < "$out/withdraw.frame"
    grep -Fq '"kept"' "$out/withdraw-keep.stdout"
    payload=$(fixture_original_payload "$out/b-takeover.stdout" "$config_file")
    record 0 restore root_guest b "bash -s -- '$payload'" <<'GUEST'
set -euo pipefail
install -m 0644 "$1" /etc/caddy/Caddyfile
systemctl reload caddy.service
curl -fsS http://127.0.0.1/ >/dev/null
GUEST
    record 0 cert-preserved root_guest b 'sha256sum /var/lib/caddy/pki/authorities/local/root.crt'
    diff -u "$out/fixture-certificate.stdout" "$out/cert-preserved.stdout"
fi

if [[ " ${roles[*]} " == *' a '* ]]; then
    record 0 marker root_guest a 'journalctl -n 0 --show-cursor | sed -n "s/^-- cursor: //p"'
    record 0 a-before-invalid root_guest a "sha256sum '$config_file'"
    record 0 cloudflare-config on_a 'bash -s' <<'WORKSPACE'
sed -i 's/package: "caddy-cloudflare",/package: "caddy-cloudflare", on_change: :restart,/' hosts/control.rb
cat >> hosts/control.rb <<'RUBY'
caddy.host "cloudflare.example.invalid", body: <<~CADDY
  tls {
    dns cloudflare {env.CF_API_TOKEN}
  }
  respond "challenge fixture"
CADDY
RUBY
WORKSPACE
    record 1 bad-token-rejected on_a 'dotm apply --json'
    grep -Fq 'Caddy could not validate' "$out/bad-token-rejected.stdout" "$out/bad-token-rejected.stderr"
    record 0 a-after-invalid root_guest a "sha256sum '$config_file'"
    diff -u "$out/a-before-invalid.stdout" "$out/a-after-invalid.stdout"
    record 0 valid-test-token root_guest a 'bash -s' <<'GUEST'
set -euo pipefail
umask 077
printf 'CF_API_TOKEN=%040d\n' 0 > /var/lib/caddy/envfile
fixture=$(mktemp /etc/caddy/.dotm-cloudflare-fixture.XXXXXXXX)
trap 'rm -f "$fixture"' EXIT
chmod 0644 "$fixture"
cat > "$fixture" <<'CADDY'
cloudflare.example.invalid {
    tls {
        dns cloudflare {env.CF_API_TOKEN}
    }
    respond "challenge fixture"
}
CADDY
systemd-run --expand-environment=no --wait --quiet --collect --pipe -p User=caddy -p Group=caddy \
    -p EnvironmentFile=/var/lib/caddy/envfile -E XDG_CONFIG_HOME=/etc -E XDG_DATA_HOME=/var/lib \
    /usr/bin/caddy validate --adapter caddyfile --config "$fixture" >/dev/null 2>&1
GUEST
    record 0 expect-restart on_a 'sed -i "s/on_change: :restart, //" hosts/control.rb'
    record 1 changed-credentials-rejected on_a 'dotm apply --json'
    grep -Fq 'Caddy credentials have changed' "$out/changed-credentials-rejected.stdout" "$out/changed-credentials-rejected.stderr"
    record 0 a-still-serving check_response a upstream-v1
    cursor=$(cat "$out/marker.stdout")
    [[ -n $cursor ]]
    record 0 validation-journal root_guest a "journalctl --no-pager --after-cursor '$cursor'"
    record 1 token-absent-state root_guest a "grep -aFq '$bad_token' /var/lib/dotm/state/state.db"
    if grep -F -- "$bad_token" "$out"/bad-token-rejected.* "$out"/changed-credentials-rejected.* "$out/validation-journal.stdout"; then
        exit 1
    fi
fi
