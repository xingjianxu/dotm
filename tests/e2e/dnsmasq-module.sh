#!/usr/bin/env bash
set -euo pipefail
umask 077

[[ $# == 1 && -f $1/current/ssh_config ]] || {
    echo 'Usage: dnsmasq-module.sh /data/dotm/runs/<fresh-dual-run>' >&2
    exit 2
}
config=$1/current/ssh_config
out=$(mktemp -d "$1/dnsmasq-module.XXXXXXXX")
printf 'Evidence directory %s\n' "$out"
remote() { timeout 120 ssh -T -o BatchMode=yes -F "$config" "$@"; }
root_b() {
    local command
    printf -v command '%q' "$1"
    remote admin-b "sudo -n bash -euo pipefail -c $command"
}
on_a() { remote a "cd '$workspace' && $1"; }
write_host() { on_a 'cat > hosts/lab.rb'; }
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
apply() { record 0 "$1" on_a 'dotm apply --host lab --sudo --json'; }
query() {
    local label=$1 ns=$2 server=$3 name=$4 type=$5 expected=$6
    record 0 "$label" root_b "ip netns exec dm-$ns drill -Q @$server $name $type"
    grep -Fx "$expected" "$out/$label.stdout"
}
lease() {
    local expected=$1 label=$2 ns=$3 client=$4
    shift 4
    record "$expected" "$label" root_b "ip netns exec dm-$ns busybox $client -i eth0 -f -q -n -t 4 -T 1 -s '$fixture/lease.sh' $*"
}
ra() {
    local label=$1 ns=$2 prefix=$3 managed=$4 other=$5 autonomous=$6
    record 0 "$label" root_b "LC_ALL=C ip netns exec dm-$ns rdisc6 -1 -r 10 -w 750 eth0"
    grep -F "$prefix/64" "$out/$label.stdout"
    grep -Eq "Stateful address conf\..*: +$managed$" "$out/$label.stdout"
    grep -Eq "Stateful other conf\..*: +$other$" "$out/$label.stdout"
    grep -Eq "Autonomous address conf\..*: +$autonomous$" "$out/$label.stdout"
}
state='sha256sum /etc/dnsmasq.conf && systemctl show dnsmasq.service -p InvocationID -p ActiveState'
target_only='! command -v ruby && ! command -v git && ! findmnt -rn -t 9p,virtiofs'
record 0 a-version remote a 'sha256sum /usr/bin/dotm && pacman -Q dotm && ruby --disable-gems -rerb -e "puts RUBY_VERSION"'
record 0 b-version remote b "sha256sum /usr/bin/dotm && pacman -Q dotm systemd && $target_only"
diff <(head -1 "$out/a-version.stdout") <(head -1 "$out/b-version.stdout")
record 0 tooling root_b 'pacman -S --noconfirm --needed busybox ndisc6 ldns'
workspace=$(remote a 'mktemp -d /var/tmp/dotm-dnsmasq.XXXXXXXX')
fixture=$(root_b 'mktemp -d /var/tmp/dotm-dnsmasq-clients.XXXXXXXX')
on_a 'mkdir hosts'
root_b 'dotm config set host lab'
record 0 clean-target root_b '! pacman -Q dnsmasq && test ! -e /etc/dnsmasq.conf && test ! -e /etc/dnsmasq.conf.bak'
write_host <<'RUBY'
use_module "network/dnsmasq", upstreams: "10.143.3.2",
  forward_zones: { "split.example.test" => "10.143.3.3" },
  hosts: { "nas.home.arpa" => ["192.0.2.40", "2001:db8::40"] },
  extra_config: "local-ttl=90"
RUBY
record 0 dns-build on_a 'dotm build --host lab'
record 0 initial-plan on_a 'dotm plan --host lab --sudo --json'
# pacman creates an ordinary config after the first plan. dotm stops before
# overwriting it, so the next plan can explicitly show the required backup.
record 1 first-install on_a 'dotm apply --host lab --sudo --json'
grep -Fq 'an unplanned ordinary file would require a backup' "$out/first-install.stdout"
record 0 package-config-intact root_b 'test ! -e /etc/dnsmasq.conf.bak && ! systemctl is-active dnsmasq && pacman -Qkk dnsmasq'
lifecycle='systemctl show dnsmasq -p ActiveState -p UnitFileState'
record 0 before-takeover root_b "$lifecycle"
grep -Fx 'ActiveState=inactive' "$out/before-takeover.stdout"
grep -Fx 'UnitFileState=disabled' "$out/before-takeover.stdout"
record 0 versions root_b 'pacman -Q dnsmasq busybox ndisc6 ldns && uname -r'
tar -C "$(dirname "$0")/dnsmasq" -cf - . | root_b "tar -xf - -C '$fixture'"
record 0 isolate-lan root_b "bash '$fixture/lan.sh'"
record 0 dns-plan on_a 'dotm plan --host lab --sudo --json'
apply dns-apply
record 0 service root_b "systemctl is-active dnsmasq && systemctl is-enabled dnsmasq && cmp '$fixture/prior.conf' /etc/dnsmasq.conf.bak"
query host-a router 127.0.0.1 nas.home.arpa A 192.0.2.40
query host-aaaa router 127.0.0.1 nas.home.arpa AAAA 2001:db8::40
query default-upstream router 127.0.0.1 public.example.test A 192.0.2.2
query split-upstream router 127.0.0.1 www.split.example.test A 192.0.2.3
record 0 local-ttl root_b 'ip netns exec dm-router drill @127.0.0.1 nas.home.arpa A | grep -E "nas\.home\.arpa\.[[:space:]]+90[[:space:]]+IN"'
record 0 loopback-only root_b 'ip netns exec dm-router ss -Hln "sport = :53"'
if grep -Eq '10.143.|0\.0\.0\.0:53|\*:53' "$out/loopback-only.stdout"; then exit 1; fi
record 0 before-repeat root_b "$state"
apply repeat
record 0 after-repeat root_b "$state"
cmp "$out/before-repeat.stdout" "$out/after-repeat.stdout"
python3 - "$out/repeat.stdout" <<'PY'
import json, sys
host, = json.load(open(sys.argv[1]))["hosts"]
assert not host["actions"] and all(c["change"] == "unchanged" for c in host["changes"]), host
PY
record 0 bad-input on_a "sed -i 's/local-ttl=90/local-ttl=invalid/' hosts/lab.rb"
record 1 native-rejection on_a 'dotm apply --host lab --sudo --json'
grep -Fq 'file validation failed' "$out/native-rejection.stdout"
record 0 after-rejection root_b "$state"
cmp "$out/before-repeat.stdout" "$out/after-rejection.stdout"
query serving-after-rejection router 127.0.0.1 nas.home.arpa A 192.0.2.40

write_host <<'RUBY'
use_module "network/dnsmasq", role: :router, package: nil,
  hosts: { "router.home.arpa" => "10.143.1.1" },
  pools: {
    left: { ipv4: { subnet: "10.143.1.0/24", start: "10.143.1.20", end: "10.143.1.29",
                    reservations: { "02:00:00:00:14:31" => "10.143.1.25" } },
            ipv6: { prefix: "fd00:143:1::/64", mode: :ra_only } },
    right: { ipv4: { subnet: "10.143.2.0/24", start: "10.143.2.20", end: "10.143.2.29" } }
  }
RUBY
record 0 router-plan on_a 'dotm plan --host lab --sudo --json'
apply router
query direct-wildcard left 10.143.1.1 router.home.arpa A 10.143.1.1
query direct-wan upstream 10.143.3.1 router.home.arpa A 10.143.1.1
record 0 outside-wildcard root_b 'status=0; ip netns exec dm-right timeout 4 drill -I 198.51.100.12 @10.143.2.1 router.home.arpa A || status=$?; [[ $status == 0 || $status == 124 ]]'
if grep -Eq '[[:space:]]IN[[:space:]]+A[[:space:]]+10\.143\.1\.1' "$out/outside-wildcard.stdout"; then exit 1; fi
lease 0 left-v4 left udhcpc
grep -Fx 'ip=10.143.1.25' "$out/left-v4.stdout"
lease 0 right-v4 right udhcpc
grep -Ex 'ip=10\.143\.2\.2[0-9]' "$out/right-v4.stdout"
ra fixed-ra left fd00:143:1:: No No Yes
record 0 omitted-interface root_b "$state"
on_a "sed -i 's/{ ipv4:/{ interface: :\"*\", ipv4:/g' hosts/lab.rb"
apply explicit-wildcard
record 0 explicit-interface root_b "$state"
cmp "$out/omitted-interface.stdout" "$out/explicit-interface.stdout"
lease 0 reserved-again left udhcpc
grep -Fx 'ip=10.143.1.25' "$out/reserved-again.stdout"

# The DHCP range's subnet still matches left. Binding it to right must
# prevent the left client from receiving even its reserved address.
write_host <<'RUBY'
use_module "network/dnsmasq", role: :router, pools: {
  left: { interface: "right", ipv4: {
    subnet: "10.143.1.0/24", start: "10.143.1.20", end: "10.143.1.29",
    reservations: { "02:00:00:00:14:31" => "10.143.1.25" }
  } },
  right: { ipv4: { subnet: "10.143.2.0/24", start: "10.143.2.20", end: "10.143.2.29" } }
}
RUBY
apply scoped
lease 1 outside-scope left udhcpc
grep -Fq 'no lease' "$out/outside-scope.stderr"
lease 0 scoped-control right udhcpc
grep -Ex 'ip=10\.143\.2\.2[0-9]' "$out/scoped-control.stdout"

write_host <<'RUBY'
use_module "network/dnsmasq", role: :router, pools: {
  all_lans: { ipv6: { prefix: :interface, mode: :ra_only } }
}
RUBY
apply wildcard-constructor
ra wildcard-left left fd00:143:1:: No No Yes
ra wildcard-right right fd00:143:2:: No No Yes
write_host <<'RUBY'
use_module "network/dnsmasq", role: :router, pools: {
  lan: { interface: "right", ipv6: { prefix: :interface, mode: :stateless } }
}
RUBY
apply stateless
record 2 other-interface-ra root_b 'ip netns exec dm-left rdisc6 -1 -r 3 -w 600 eth0'
ra stateless-ra right fd00:143:2:: No Yes Yes
lease 0 stateless-options right udhcpc6 -l -O 23
grep -Eq '^dns=.+$' "$out/stateless-options.stdout"
grep -Fx 'ipv6=' "$out/stateless-options.stdout"
record 0 before-renumber root_b "$state"
record 0 renumber-link root_b 'ip -n dm-router addr del fd00:143:2::1/64 dev right && ip -n dm-router addr add fd00:143:3::1/64 dev right nodad'
ra changed-prefix right fd00:143:3:: No Yes Yes
record 0 after-renumber root_b "$state"
cmp "$out/before-renumber.stdout" "$out/after-renumber.stdout"

write_host <<'RUBY'
use_module "network/dnsmasq", role: :router, pools: {
  lan: { interface: "right", ipv6: { prefix: "fd00:143:3::/64", mode: :stateful,
                                     start: "fd00:143:3::100", end: "fd00:143:3::109" } }
}
RUBY
apply stateful
ra stateful-ra right fd00:143:3:: Yes Yes No
lease 0 stateful-address right udhcpc6
python3 - "$out/stateful-address.stdout" <<'PY'
import ipaddress, sys
options = dict(line.rstrip('\n').split('=', 1) for line in open(sys.argv[1]))
address = ipaddress.IPv6Address(options['ipv6'])
assert ipaddress.IPv6Address("fd00:143:3::100") <= address <= ipaddress.IPv6Address("fd00:143:3::109"), address
PY

# A named fixed prefix needs a global interface filter for RA. Exercise
# every RA mode with each combination that would widen the listening scope.
record 0 before-unsafe-pools root_b "$state"
for mode in ra_only stateless stateful; do
    range=
    if [[ $mode == stateful ]]; then
        range=', start: "fd00:143:3::100", end: "fd00:143:3::109"'
    fi
    for scope in wildcard other; do
        other_interface=':"*"'
        [[ $scope != other ]] || other_interface='"left"'
        write_host <<RUBY
use_module "network/dnsmasq", role: :router, pools: {
  lan: { interface: "right", ipv6: { prefix: "fd00:143:3::/64", mode: :$mode$range } },
  clients: { interface: $other_interface, ipv4: {
    subnet: "10.143.1.0/24", start: "10.143.1.20", end: "10.143.1.29"
  } }
}
RUBY
        label="rejected-$scope-$mode"
        record 2 "$label" on_a 'dotm build --host lab'
        grep -Fq 'fixed IPv6 prefix' "$out/$label.stderr" "$out/$label.stdout"
    done
done
record 2 rejected-apply on_a 'dotm apply --host lab --sudo --json'
grep -Fq 'fixed IPv6 prefix' "$out/rejected-apply.stderr" "$out/rejected-apply.stdout"
record 0 after-unsafe-pools root_b "$state"
cmp "$out/before-unsafe-pools.stdout" "$out/after-unsafe-pools.stdout"
ra previous-stateful-ra right fd00:143:3:: Yes Yes No

# Only left has this fixed /64. The single-interface configuration must not
# advertise it there. Moving the address to right makes the same pool usable.
write_host <<'RUBY'
use_module "network/dnsmasq", role: :router, pools: {
  lan: { interface: "right", ipv6: { prefix: "fd00:143:1::/64", mode: :ra_only } },
  clients: { interface: "right", ipv4: {
    subnet: "10.143.2.0/24", start: "10.143.2.20", end: "10.143.2.29"
  } }
}
RUBY
apply named-fixed
record 2 mismatched-fixed-ra root_b 'ip netns exec dm-left rdisc6 -1 -r 3 -w 600 eth0'
record 0 move-fixed-prefix root_b 'ip -n dm-router addr del fd00:143:1::1/64 dev left && ip -n dm-router addr add fd00:143:1::1/64 dev right nodad'
ra named-fixed-on-right right fd00:143:1:: No No Yes

write_host </dev/null
record 0 withdrawal-plan on_a 'dotm plan --host lab --sudo --json'
record 0 withdrawal-build on_a 'dotm build --host lab'
archive=$(python3 -c 'import json, sys; print(json.load(sys.stdin)["path"])' < "$out/withdrawal-build.stdout")
on_a "cat -- $(printf '%q' "$archive")" > "$out/withdrawal.bundle"
python3 - "$out/withdrawal-plan.stdout" "$out/withdrawal.bundle" > "$out/withdrawal.frame" <<'PY'
import hashlib, json, sys
from pathlib import Path
host, = json.load(open(sys.argv[1]))["hosts"]
blob = Path(sys.argv[2]).read_bytes()
digest = hashlib.sha256(blob).hexdigest()
assert digest == host["bundle_sha256"]
candidate, = host["delete_candidates"]
assert candidate["path"] == "/etc/dnsmasq.conf", candidate
decision = dict(path=candidate["path"], action="keep", fingerprint=candidate["fingerprint"])
header = dict(frame_version=1, expect_sha256=digest, bundle_size=len(blob), delete_decisions=[decision])
sys.stdout.buffer.write(json.dumps(header).encode() + b"\n" + blob)
PY
record 0 withdrawal root_b '/usr/bin/dotm apply --bundle - --json' < "$out/withdrawal.frame"
grep -Fq '"kept"' "$out/withdrawal.stdout"
record 0 restored root_b "cmp '$fixture/prior.conf' /etc/dnsmasq.conf.bak && install -m 0644 /etc/dnsmasq.conf.bak /etc/dnsmasq.conf && dnsmasq --test && systemctl restart dnsmasq && systemctl is-active dnsmasq && cmp '$fixture/prior.conf' /etc/dnsmasq.conf && systemctl disable --now dnsmasq"
record 0 after-restore root_b "$lifecycle"
cmp "$out/before-takeover.stdout" "$out/after-restore.stdout"
record 0 remove-lan root_b 'bash -s' <<'GUEST'
set -euo pipefail
systemctl stop dotm-dnsmasq-upstream-{2,3}
rm /run/systemd/system/dnsmasq.service.d/143-lab.conf
systemctl daemon-reload
for namespace in left right upstream router; do
    ip netns del "dm-$namespace"
done
GUEST
record 0 target-only remote b "$target_only"
printf 'dnsmasq acceptance passed. Evidence directory %s\n' "$out"
