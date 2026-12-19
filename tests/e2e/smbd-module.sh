#!/usr/bin/env bash
set -euo pipefail
umask 077

[[ $# == 1 && -f $1/current/ssh_config ]] || {
    echo 'Usage: smbd-module.sh /data/dotm/runs/<fresh-dual-run>' >&2
    exit 2
}
config=$1/current/ssh_config
out=$(mktemp -d "$1/smbd-module.XXXXXXXX")
printf 'Evidence directory %s\n' "$out"

remote() { timeout 5m ssh -T -F "$config" "$@"; }
root_b() { remote admin-b "sudo -n $*"; }
workspace=$(remote a 'mktemp -d /var/tmp/dotm-smbd.XXXXXXXX')
on_a() { remote a "cd '$workspace' && $1"; }
cleanup_host_alias=false
cleanup_fixed_addresses=false
cleanup() {
    on_a 'for credential in auth-*; do if [[ -f $credential ]]; then unlink "$credential"; fi; done' || true
    if $cleanup_host_alias; then
        root_b 'bash -c "if [[ -f /srv/dotm-smbd/original.hosts ]]; then cp -p /srv/dotm-smbd/original.hosts /etc/hosts; fi"' || true
        root_b 'ip link delete 127.0.0.1' 2>/dev/null || true
    fi
    if $cleanup_fixed_addresses; then
        root_b "ip link delete '$target'" || true
        root_b "ip -6 addr del '$fixed_ipv6/64' dev '$lan'" || true
        remote admin-a "sudo -n ip -6 addr del '$source_ipv6/64' dev '$client_lan'" || true
    fi
}
trap cleanup EXIT
record() {
    local expected=$1 label=$2 actual=0
    shift 2
    "$@" > "$out/$label.stdout" 2> "$out/$label.stderr" || actual=$?
    printf '%s\t%s\t%s\n' "$label" "$expected" "$actual" | tee -a "$out/status"
    if [[ $actual != "$expected" ]]; then
        cat "$out/$label.stdout" "$out/$label.stderr" >&2
        return 1
    fi
}

target_only='! command -v ruby && ! command -v git && ! findmnt -rn -t 9p,virtiofs'
record 0 a-version remote a 'sha256sum /usr/bin/dotm && pacman -Q dotm && ruby --disable-gems -rerb -e "puts RUBY_VERSION"'
record 0 b-version remote b "$target_only && sha256sum /usr/bin/dotm && pacman -Q dotm"
diff <(head -n 1 "$out/a-version.stdout") <(head -n 1 "$out/b-version.stdout")
record 0 a-client-tools remote admin-a 'sudo -n pacman -S --needed --noconfirm smbclient wsdd'
record 0 b-clean-baseline root_b 'bash -s' <<'GUEST'
set -euo pipefail
if pacman -Q samba 2>/dev/null || pacman -Q wsdd 2>/dev/null; then exit 1; fi
[[ ! -e /etc/samba/smb.conf && ! -e /srv/dotm-smbd ]]
GUEST

target=$(remote a 'ssh -T -G lab 2>/dev/null | awk '"'"'$1=="hostname" {print $2}'"'"'')
source=$(remote a "ip -4 route get '$target' | sed -n 's/.* src \([0-9.]*\).*/\1/p'")
lan=$(remote b "ip -4 route get '$source' | sed -n 's/.* dev \([^ ]*\).*/\1/p'")
client_lan=$(remote a "ip -4 route get '$target' | sed -n 's/.* dev \([^ ]*\).*/\1/p'")
wan=$(remote b 'ip -4 route show default | awk '"'"'{print $5; exit}'"'"'')
wan_address=$(remote b "ip -4 -o addr show dev '$wan' scope global | awk 'NR==1 { sub(/\\/.*/, \"\", \$4); print \$4 }'")
expected_name=$(remote b "cut -d. -f1 /proc/sys/kernel/hostname | tr '[:lower:]' '[:upper:]'")
[[ $source =~ ^[0-9.]+$ && $target =~ ^[0-9.]+$ && $wan_address =~ ^[0-9.]+$ ]]
[[ $target != "$wan_address" && $lan != "$wan" && $lan =~ ^[a-zA-Z][a-zA-Z0-9_.-]*$ ]]
[[ $expected_name =~ ^[A-Z0-9-]{1,15}$ ]]

record 0 b-fixture root_b 'bash -s' <<'GUEST'
set -euo pipefail
install -d -m 0755 /etc/samba /srv/dotm-smbd /srv/dotm-smbd/legacy
groupadd dotm-smbd-allowed
usermod -a -G dotm-smbd-allowed alice
install -d -m 2775 -g dotm-smbd-allowed /srv/dotm-smbd/team
install -d -m 0755 -o nobody -g "$(id -gn nobody)" /srv/dotm-smbd/{public,incoming}
printf '%s\n' 'fixture download' > /srv/dotm-smbd/public/readme
cat > /etc/samba/smb.conf <<'CONF'
[global]
server role = standalone server
server string = Legacy acceptance fixture

[legacy]
path = /srv/dotm-smbd/legacy
CONF
cp -p /etc/samba/smb.conf /srv/dotm-smbd/original.conf
dotm config set host lab
GUEST

on_a 'mkdir hosts features; cat > features/shares.rb' <<'RUBY'
use_module "network/smbd", shares: {
  team: {path: "/srv/dotm-smbd/team", groups: "dotm-smbd-allowed", writable: true},
  public: {path: "/srv/dotm-smbd/public", access: :guest},
  incoming: {path: "/srv/dotm-smbd/incoming", access: :guest, writable: true}
}
RUBY

write_host() {
    on_a 'cat > hosts/lab.rb' <<RUBY
use_feature "shares"
use_module "network/smbd", $1
RUBY
}

write_host 'discovery: [:wsd, :netbios], extra_config: "max log size = invalid"'
record 0 bad-build on_a 'dotm build --host lab'
record 0 bad-plan on_a 'dotm plan --host lab --sudo --json'
record 1 bad-apply on_a 'dotm apply --host lab --sudo --json'
python3 - "$out/bad-apply.stdout" <<'PYTHON'
import json
import sys

host, = json.load(open(sys.argv[1]))["hosts"]
assert any(error.get("path") == "/etc/samba/smb.conf" and
           "file validation failed" in error["message"] for error in host["errors"]), host
PYTHON
record 0 b-original-preserved root_b 'bash -s' <<'GUEST'
set -euo pipefail
testparm -s /etc/samba/smb.conf
cmp /etc/samba/smb.conf /srv/dotm-smbd/original.conf
[[ -z $(find /etc/samba -maxdepth 1 \( -name '.dotm-*' -o -name 'smb.conf.bak*' \) -print) ]]
GUEST

default_options='discovery: [:wsd, :netbios], extra_config: "server string = dotm acceptance fixture"'
write_host "$default_options"
record 0 default-build on_a 'dotm build --host lab'
record 0 default-plan on_a 'dotm plan --host lab --sudo --json'
record 0 default-apply on_a 'dotm apply --host lab --sudo --json'
python3 - "$out/default-build.stdout" "$out/default-plan.stdout" "$out/default-apply.stdout" <<'PYTHON'
import json
import sys

built, plan, applied = (json.load(open(path)) for path in sys.argv[1:])
assert all(report["hosts"][0]["bundle_sha256"] == built["sha256"] for report in (plan, applied))
PYTHON

record 0 b-default-state root_b "bash -s -- '$expected_name' '$target' '$wan_address'" <<'GUEST'
set -euo pipefail
pacman -Q samba wsdd
stat -c '%a %U:%G' /etc/samba/smb.conf /etc/systemd/system/wsdd.service.d/50-dotm-config.conf |
    diff - <(printf '644 root:root\n644 root:root\n')
cmp /etc/samba/smb.conf.bak /srv/dotm-smbd/original.conf
testparm -s --parameter-name='netbios name' /etc/samba/smb.conf | tr '[:lower:]' '[:upper:]' | grep -Fx "$1"
testparm -s --parameter-name='server string' /etc/samba/smb.conf | grep -Fx 'dotm acceptance fixture'
for service in smb nmb wsdd; do
    systemctl is-enabled "$service.service"
    systemctl is-active "$service.service"
done
for port in 445 139; do
    ss -Hltn "sport = :$port" | awk '{print $4}' | grep -Fx "0.0.0.0:$port"
done
addresses=$(ss -Hltn 'sport = :5357' | awk '{print $4}')
grep -Fx "$2:5357" <<< "$addresses"
grep -Fx "$3:5357" <<< "$addresses"
GUEST

# Create Samba credentials outside the workspace declarations and transfer them over stdin.
for user in alice runner; do
    password=$(remote a 'openssl rand -hex 24')
    printf '%s\n%s\n' "$password" "$password" |
        record 0 "b-register-$user" root_b "smbpasswd -s -a '$user'"
    printf 'username = %s\npassword = %s\n' "$user" "$password" |
        on_a "umask 077; cat > auth-$user"
    unset password
done
printf 'username = alice\npassword = %s\n' "$(remote a 'openssl rand -hex 24')" |
    on_a 'umask 077; cat > auth-bad'

on_a "printf '%s\n' 'fixture upload' > upload"
smb() {
    local share=$1 auth=$2 command=$3
    local authentication='-N -U %'
    [[ $auth == guest ]] || authentication="-A auth-$auth"
    on_a "smbclient -s /dev/null -t 5 '//$target/$share' -I '$target' $authentication -c $(printf '%q' "$command")"
}

record 0 auth-write-read smb team alice 'put upload from-alice; get from-alice auth.download'
on_a 'cmp upload auth.download'
record 1 auth-unlisted-account smb team runner 'ls'
grep -F 'NT_STATUS_ACCESS_DENIED' "$out/auth-unlisted-account.stdout"
record 1 auth-wrong-password smb team bad 'ls'
grep -F 'NT_STATUS_LOGON_FAILURE' "$out/auth-wrong-password.stdout"
record 1 auth-no-password smb team guest 'ls'
grep -F 'NT_STATUS_ACCESS_DENIED' "$out/auth-no-password.stdout"
record 0 guest-read smb public guest 'get readme guest.download'
on_a "grep -Fx 'fixture download' guest.download"
# smbclient can return success after rejecting an individual file command.
smb public guest 'put upload rejected' > "$out/guest-read-only.stdout" 2> "$out/guest-read-only.stderr" || true
grep -F 'NT_STATUS_ACCESS_DENIED' "$out/guest-read-only.stdout"
record 0 guest-write-read smb incoming guest 'put upload from-guest; get from-guest incoming.download'
on_a 'cmp upload incoming.download'

record 0 b-content-and-owners root_b 'bash -s' <<'GUEST'
set -euo pipefail
[[ ! -e /srv/dotm-smbd/public/rejected ]]
grep -Fx 'fixture upload' /srv/dotm-smbd/team/from-alice /srv/dotm-smbd/incoming/from-guest
stat -c '%U' /srv/dotm-smbd/team/from-alice /srv/dotm-smbd/incoming/from-guest |
    diff - <(printf 'alice\nnobody\n')
GUEST

on_a 'cat > ws-probe.py' <<'PYTHON'
import json
import re
import socket
import subprocess
import sys
import tempfile
import time
from pathlib import Path

interface, address, name, workgroup = sys.argv[1:]
with tempfile.TemporaryDirectory(dir=".") as private:
    endpoint = Path(private) / "api.sock"
    client = subprocess.Popen(
        ["wsdd", "--discovery", "--no-host", "--ipv4only", "--interface", interface,
         "--listen", str(endpoint)],
    )
    try:
        deadline = time.monotonic() + 15
        last_probe = 0
        while time.monotonic() < deadline and client.poll() is None:
            try:
                with socket.socket(socket.AF_UNIX) as connection:
                    connection.settimeout(1)
                    connection.connect(str(endpoint))
                    if time.monotonic() - last_probe >= 2:
                        connection.sendall(b"probe\n")
                        last_probe = time.monotonic()
                    connection.sendall(b"list\n")
                    with connection.makefile("r", encoding="utf-8") as reply:
                        for line in reply:
                            if line == ".\n":
                                break
                            _, advertised, group, _, addresses, _ = line.rstrip("\n").split("\t")
                            observed = re.findall(r"(?<![\d.])\d+(?:\.\d+){3}(?![\d.])", addresses)
                            if (advertised.casefold() == name.casefold()
                                    and group.casefold().split(":")[-1] == workgroup.casefold()
                                    and address in observed):
                                print(json.dumps(dict(name=advertised, group=group, addresses=addresses)))
                                sys.exit(0)
            except (FileNotFoundError, ConnectionRefusedError, TimeoutError):
                pass
            time.sleep(0.25)
        sys.exit(f"WSD did not advertise {name} at {address} in {workgroup}")
    finally:
        client.terminate()
        client.wait(timeout=5)
PYTHON
wsd() { on_a "python ws-probe.py '$client_lan' '$target' '$1' '$2'"; }
netbios() {
    on_a "for attempt in {1..5}; do nmblookup -s /dev/null -U '$target' '$1#20' && exit 0; sleep 1; done; exit 1" |
        grep -Fi "$target $1<20>"
}
record 0 wsd-hostname wsd "$expected_name" WORKGROUP
record 0 netbios-hostname netbios "$expected_name"

snapshot='stat -c "%i %Y" /etc/samba/smb.conf /etc/systemd/system/{smb,nmb,wsdd}.service.d/50-dotm-config.conf && systemctl show -p MainPID smb.service nmb.service wsdd.service'
record 0 b-before-idempotent root_b "$snapshot"
record 0 idempotent-apply on_a 'dotm apply --host lab --sudo --json'
record 0 b-after-idempotent root_b "$snapshot"
cmp "$out/b-before-idempotent.stdout" "$out/b-after-idempotent.stdout"
python3 - "$out/idempotent-apply.stdout" <<'PYTHON'
import json
import sys

host, = json.load(open(sys.argv[1]))["hosts"]
assert all(entry["change"] == "unchanged" for entry in host["changes"]), host
assert not host["actions"], host
PYTHON

write_host "$default_options, interfaces: \"$lan\", server_name: \"DOTM-FILES\", workgroup: \"DOTM-LAB\", shares: {public: nil}"
record 0 explicit-apply on_a 'dotm apply --host lab --sudo --json'
record 0 wsd-explicit-name wsd DOTM-FILES DOTM-LAB
record 0 netbios-explicit-name netbios DOTM-FILES
record 0 b-listen-restricted root_b "bash -s -- '$target' '$wan_address'" <<'GUEST'
set -euo pipefail
for port in 445 5357; do
    bindings=$(ss -Hltn "sport = :$port" | awk '{ print $4 }')
    printf '%s\n' "$bindings"
    grep -Fx "$1:$port" <<< "$bindings"
    if grep -Fx -e "0.0.0.0:$port" -e "*:$port" -e "$2:$port" <<< "$bindings"; then exit 1; fi
done
GUEST
record 1 guest-share-revoked smb public guest 'ls'
grep -F 'NT_STATUS_BAD_NETWORK_NAME' "$out/guest-share-revoked.stdout"
record 0 b-share-data-preserved root_b "grep -Fx 'fixture download' /srv/dotm-smbd/public/readme"

fixed_ipv6=2001:db8:104::11
source_ipv6=2001:db8:104::10
decoy_address=192.0.2.53
cleanup_fixed_addresses=true
record 0 a-fixed-ipv6-fixture remote admin-a "sudo -n ip -6 addr add '$source_ipv6/64' dev '$client_lan' nodad"
record 0 b-fixed-address-fixture root_b "bash -s -- '$target' '$lan' '$fixed_ipv6' '$decoy_address'" <<'GUEST'
set -euo pipefail
ip -6 addr add "$3/64" dev "$2" nodad
# A device can have an IPv4-looking name. Its address is outside the declaration.
ip link add name "$1" type dummy
ip addr add "$4/32" dev "$1"
ip link set dev "$1" up
GUEST
assert_fixed_bindings() {
    root_b "bash -s -- '$target' '$fixed_ipv6'" <<'GUEST'
set -euo pipefail
grep -Fx "interfaces = 127.0.0.1/32 ::1 $1/32 $2" /etc/samba/smb.conf
systemctl show -p ExecStart --value smb.service | grep -F 'path=/usr/bin/smbd'
for service in nmb wsdd; do
    if systemctl is-enabled "$service.service" || systemctl is-active "$service.service"; then exit 1; fi
done
ss -Hltn 'sport = :445' | awk '{print $4}' | sort -u |
    diff - <(printf '%s\n' "$1:445" "[$2]:445" '127.0.0.1:445' '[::1]:445' | sort -u)
GUEST
}
write_host "listen_addresses: [\"$target\", \"$fixed_ipv6\"]"
record 0 fixed-address-apply on_a 'dotm apply --host lab --sudo --json'
record 0 b-fixed-bindings assert_fixed_bindings
record 0 b-fixed-restart root_b 'systemctl restart smb.service'
record 0 b-fixed-bindings-after-restart assert_fixed_bindings
record 0 smb-fixed-ipv4 smb public guest 'get readme fixed-ipv4.download'
record 0 smb-fixed-ipv6 on_a "smbclient -s /dev/null -t 5 '//$target/public' -I '$fixed_ipv6' -N -U % -c 'get readme fixed-ipv6.download'"
on_a "cmp fixed-ipv4.download fixed-ipv6.download && grep -Fx 'fixture download' fixed-ipv4.download"
record 0 b-fixed-fixtures-remove root_b "bash -ec 'ip link delete $target && ip -6 addr del $fixed_ipv6/64 dev $lan'"
record 0 a-fixed-fixture-remove remote admin-a "sudo -n ip -6 addr del '$source_ipv6/64' dev '$client_lan'"
cleanup_fixed_addresses=false

# Samba can resolve an absent interface name through the host database or
# interpret an unmasked address as a device name.
cleanup_host_alias=true
record 0 b-host-alias root_b "bash -s -- '$target' '$decoy_address'" <<'GUEST'
set -euo pipefail
if getent hosts testmissing108; then exit 1; fi
cp -p /etc/hosts /srv/dotm-smbd/original.hosts
printf '%s %s\n' "$1" testmissing108 >> /etc/hosts
getent ahostsv4 testmissing108 | awk '{ print $1 }' | sort -u | grep -Fx "$1"
ip link add name 127.0.0.1 type dummy
ip addr add "$2/32" dev 127.0.0.1
ip link set dev 127.0.0.1 up
GUEST
write_host 'discovery: nil, interfaces: "testmissing108"'
record 0 missing-interface-apply on_a 'dotm apply --host lab --sudo --json'
record 0 b-missing-interface-loopback root_b 'bash -s' <<'GUEST'
set -euo pipefail
bindings=$(ss -Hltn 'sport = :445' | awk '{print $4}')
grep -Fx '127.0.0.1:445' <<< "$bindings"
if grep -vFx -e '127.0.0.1:445' -e '[::1]:445' <<< "$bindings"; then exit 1; fi
cp -p /srv/dotm-smbd/original.hosts /etc/hosts
ip link delete 127.0.0.1
GUEST
cleanup_host_alias=false

write_host 'discovery: nil'
record 0 discovery-off on_a 'dotm apply --host lab --sudo --json'
record 0 b-discovery-off root_b 'bash -s' <<'GUEST'
set -euo pipefail
for service in nmb wsdd; do
    if systemctl is-enabled "$service.service" || systemctl is-active "$service.service"; then exit 1; fi
done
[[ -z $(ss -Hltn 'sport = :139 or sport = :5357') ]]
ss -Hltn 'sport = :445' | awk '{print $4}' | grep -Fx '0.0.0.0:445'
GUEST
write_host "$default_options"
record 0 discovery-restored on_a 'dotm apply --host lab --sudo --json'
record 0 wsd-default-restored wsd "$expected_name" WORKGROUP
record 0 netbios-default-restored netbios "$expected_name"
record 0 guest-restored smb public guest 'get readme guest.download'

on_a 'cat > hosts/lab.rb' <<'RUBY'
systemd.disable "smb.service", "nmb.service", "wsdd.service", scope: :system
RUBY
record 0 withdrawal-preview on_a 'dotm plan --host lab --sudo --json'
record 0 withdrawal-build on_a 'dotm build --host lab'
archive=$(python3 -c 'import json, sys; print(json.load(sys.stdin)["path"])' < "$out/withdrawal-build.stdout")
on_a "cat -- $(printf '%q' "$archive")" > "$out/withdrawal.bundle"
python3 - "$out/withdrawal-preview.stdout" "$out/withdrawal.bundle" > "$out/withdrawal.frame" <<'PYTHON'
import hashlib
import json
import sys
from pathlib import Path

host, = json.load(open(sys.argv[1]))["hosts"]
blob = Path(sys.argv[2]).read_bytes()
digest = hashlib.sha256(blob).hexdigest()
assert digest == host["bundle_sha256"]
candidates = host["delete_candidates"]
managed = {"/etc/samba/smb.conf", "/etc/samba/dotm-smbd-interfaces.sh"}
managed.update(f"/etc/systemd/system/{name}.service.d/50-dotm-config.conf" for name in ("smb", "nmb", "wsdd"))
assert {candidate["path"] for candidate in candidates} == managed, candidates
decisions = [dict(path=candidate["path"], action="delete", fingerprint=candidate["fingerprint"])
             for candidate in candidates]
header = dict(frame_version=1, expect_sha256=digest, bundle_size=len(blob), delete_decisions=decisions)
sys.stdout.buffer.write(json.dumps(header).encode() + b"\n" + blob)
PYTHON
record 0 withdrawal-apply root_b '/usr/bin/dotm apply --bundle - --json' < "$out/withdrawal.frame"
record 0 b-restore-backup root_b 'bash -s' <<'GUEST'
set -euo pipefail
[[ ! -e /etc/samba/smb.conf && ! -e /etc/samba/dotm-smbd-interfaces.sh ]]
for service in smb nmb wsdd; do
    [[ ! -e /etc/systemd/system/$service.service.d/50-dotm-config.conf ]]
    if systemctl is-enabled "$service.service" || systemctl is-active "$service.service"; then exit 1; fi
done
cmp /etc/samba/smb.conf.bak /srv/dotm-smbd/original.conf
install -m 0644 /etc/samba/smb.conf.bak /etc/samba/smb.conf
testparm -s --section-name=legacy --parameter-name=path /etc/samba/smb.conf |
    grep -Fx /srv/dotm-smbd/legacy
systemctl start smb.service
systemctl is-active smb.service
systemctl stop smb.service
grep -Fx 'fixture upload' /srv/dotm-smbd/team/from-alice /srv/dotm-smbd/incoming/from-guest
pdbedit -L | cut -d: -f1 | sort | diff - <(printf 'alice\nrunner\n')
GUEST

record 0 b-target-only remote b "$target_only"
printf 'Samba module acceptance passed. Evidence directory %s\n' "$out"
