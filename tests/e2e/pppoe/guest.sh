#!/usr/bin/env bash
# Run as root in a disposable Arch VM. Simulated ISP and LAN use separate netns.
set -euo pipefail
umask 077
export LC_ALL=C

fixture=/run/dotm-pppoe-e2e
ppp=ppp@dotm_pppoe.service
ipv6=dotm-pppoe-ipv6.service
isp4=dotm-pppoe-e2e-isp4.service
isp6=dotm-pppoe-e2e-isp6.service
dns_watch=dotm-pppoe-e2e-dns-watch.service
dns_input=dotm-pppoe-dns-input.service
ppp_test_override="/run/systemd/system/$ppp.d/99-dotm-pppoe-e2e-bind-failure.conf"
local_ip_up=/etc/ppp/ip-up.d/99-dotm-pppoe-e2e-local.sh
mss=dotm-pppoe-mss.service
internet=dotm-pppoe-isp
lan=dotm-pppoe-lan
peer=/etc/ppp/peers/dotm_pppoe
dns_file=/run/pppoe-dns.conf
ppp_link=doe-ppp
veth=doe-wan
lan_link=doe-lan
snapshot_resolv() {
    stat -c '%F' /etc/resolv.conf
    sha256sum /etc/resolv.conf
}
nm_address() {
    ip -4 -o address show dev doe-nm | grep -F 'inet 198.18.26.1/24 '
}
management_nm() {
    nmcli -g GENERAL.STATE,GENERAL.CONNECTION device show doe-nm
    nm_address
    nmcli -t -f UUID,DEVICE connection show --active | grep -F ":doe-nm"
}
nm_ready() {
    local state
    state=$(nmcli -g GENERAL.STATE,GENERAL.CONNECTION device show doe-nm) || return 1
    [[ $state == $'100 (connected)\ndotm-pppoe-e2e' ]] && nm_address >/dev/null
}
wait_until() {
    local deadline=$((SECONDS + $1))
    shift
    until "$@"; do
        if (( SECONDS >= deadline )); then
            printf 'Timed out waiting for %q ' "$@" >&2
            echo >&2
            return 1
        fi
        sleep 0.25
    done
}
ppp_address() {
    ip -4 -o address show dev "$ppp_link" 2>/dev/null |
        grep -Eq 'inet 192\.0\.2\.2 peer 192\.0\.2\.1(/32)? '
}
lan_address() {
    ip -6 -o address show scope global dev "$lan_link" |
        grep -Ev ' (tentative|dadfailed|deprecated)( |$)' |
        grep -F "inet6 ${1}::1/64 "
}
old_address_absent() {
    ! ip -6 -o address show scope global dev "$lan_link" |
        grep -Fq "inet6 ${1}:"
}
wait_client_slaac() {
    ip -n "$lan" -6 -o address show scope global dev eth0 |
        grep -Ev ' (tentative|dadfailed|deprecated)( |$)' |
        grep -F "inet6 ${1}:"
}
isp_ppp_ready() {
    ip -n "$internet" -6 -o address show scope link dev doe-isp-ppp 2>/dev/null | grep -F 'inet6 fe80::1 peer '
}
setup() {
    test ! -e "$peer"
    test ! -e "$dns_file" && test ! -L "$dns_file"
    for ns in "$internet" "$lan"; do
        ip netns add "$ns"
        ip -n "$ns" link set lo up
    done
    ip link add "$veth" type veth peer name eth0 netns "$internet"
    ip link add "$lan_link" type veth peer name eth0 netns "$lan"
    ip link set "$veth" up
    ip link set "$lan_link" up
    ip -n "$internet" link set eth0 up
    ip -n "$lan" link set eth0 up
    ip -n "$internet" -6 address add 2001:db8:260::1/128 dev lo
    sysctl -n net.ipv6.conf.all.forwarding > "$fixture/ip6-forwarding.before"
    sysctl -q -w net.ipv6.conf.all.forwarding=1

    # Only the ISP's systemd service sees this private /etc/ppp.
    install -d "$fixture/isp"
    : > "$fixture/isp/options"
    : > "$fixture/prefix"
    install -D -m 0600 /dev/stdin "$fixture/prior-peer"
    install -D -o root -g root -m 0600 "$fixture/prior-peer" "$peer"
    cp -a -- /etc/resolv.conf "$fixture/original-resolv.conf"
    snapshot_resolv > "$fixture/resolv.before"
    # Keep the VM's networkd-managed SSH interface outside NetworkManager.
    if systemctl is-active --quiet NetworkManager.service; then
        echo 'The disposable VM must start with NetworkManager stopped' >&2
        return 1
    fi
    install -d /run/NetworkManager/conf.d
    cat > /run/NetworkManager/conf.d/95-dotm-pppoe-e2e.conf <<'NM'
[main]
dns=none
rc-manager=unmanaged
[keyfile]
unmanaged-devices=*,except:interface-name:doe-nm
NM
    systemctl start NetworkManager.service
    nmcli connection add type dummy ifname doe-nm con-name dotm-pppoe-e2e \
        connection.autoconnect no ipv4.method manual ipv4.addresses 198.18.26.1/24 \
        ipv4.never-default yes ipv6.method disabled
    nmcli --wait 10 connection up dotm-pppoe-e2e
    wait_until 10 nm_ready
    management_nm > "$fixture/nm.before"
    ip route show table main | grep -v "dev $ppp_link " > "$fixture/management.before"
}
start_isp() {
    local protocol=$1
    shift
    case "$protocol" in
        pap|chap) ;;
        *) return 2 ;;
    esac
    systemctl stop "$isp4" 2>/dev/null || true
    if ! systemctl is-active --quiet "$isp4"; then
        systemctl reset-failed "$isp4" 2>/dev/null || true
    fi
    python -c '
import sys
from pathlib import Path
password = sys.stdin.read().rstrip("\r\n")
escaped = password.replace("\\", "\\\\").replace(chr(34), "\\" + chr(34))
for protocol in ("pap", "chap"):
    path = Path(sys.argv[1], protocol + "-secrets")
    path.write_text(f"dotm-e2e dotm-isp {chr(34)}{escaped}{chr(34)} *\n")
' "$fixture/isp"
    cat > "$fixture/isp/pppoe-server-options" <<EOF
name dotm-isp
require-$protocol
mtu 1492
mru 1492
ipv6 ::1,::2
+ipv6
nodefaultroute
noproxyarp
ifname doe-isp-ppp
hide-password
EOF
    for dns in "$@"; do
        printf 'ms-dns %s\n' "$dns" >> "$fixture/isp/pppoe-server-options"
    done
    local plugin
    plugin=$(pacman -Qlq ppp | grep '/pppoe\.so$')
    systemd-run --quiet --collect --unit="$isp4" \
        -p "NetworkNamespacePath=/run/netns/$internet" \
        -p "BindPaths=$fixture/isp:/etc/ppp" \
        /usr/bin/pppoe-server -F -I eth0 -C dotm-isp -S dotm-lab -L 192.0.2.1 -R 192.0.2.2 \
        -N 1 -O /etc/ppp/pppoe-server-options -k -g "$plugin"
}

start_dns_watch() {
    systemd-run --quiet --collect --unit="$dns_watch" \
        -p "StandardOutput=file:$fixture/dns.events" \
        /usr/bin/python "$fixture/dns_events.py" "$fixture/dns.ready" \
        "$dns_file" /etc/ppp/resolv.conf /etc/resolv.conf "$(readlink -f /etc/resolv.conf)"
    wait_until 10 test -f "$fixture/dns.ready"
}

expect_dns() {
    local path=$1
    shift
    local prefix=${path##*/}
    for address in "$@"; do
        printf 'nameserver %s\n' "$address"
    done > "$fixture/$prefix.expected"
    if [[ $path == /etc/resolv.conf ]]; then
        system_nameservers() {
            grep '^nameserver ' "$path" | cmp -s "$fixture/$prefix.expected" -
        }
        wait_until 10 system_nameservers
        cat "$path"
    else
        wait_until 10 cmp -s "$fixture/$prefix.expected" "$path"
        stat -c '%U:%G:%a' "$path"
        cat "$path"
    fi
}

native_pppd() {
    local mode=$1 packaged pid
    packaged=$(sed -n 's/^ExecStart=//p' /usr/lib/systemd/system/ppp@.service)
    [[ -n $packaged ]]
    systemctl show "$ppp" -p ExecStart --value | grep -F "argv[]=${packaged//%I/dotm_pppoe} ;"
    systemctl show "$ppp" -p Type --value | grep -Fx exec
    pid=$(systemctl show "$ppp" -p MainPID --value)
    [[ $pid =~ ^[1-9][0-9]*$ ]]
    awk -v mode="$mode" '
        $5 == "/etc/ppp" { full_directory = 1 }
        $5 == "/etc/ppp/resolv.conf" { dns_input = 1; print }
        END { exit(full_directory || dns_input != (mode != "none")) }
    ' "/proc/$pid/mountinfo"
    if [[ $mode == none ]]; then
        [[ ! -e /etc/ppp/dotm-dns.sh && ! -e /run/dotm-pppoe-dns-private ]]
        [[ ! -e /var/lib/dotm-pppoe-dns ]]
    fi
}

setup_local_ip_up() {
    [[ ! -e $local_ip_up ]]
    install -m 0755 /dev/stdin "$local_ip_up" <<'HOOK'
#!/bin/sh
if [ "$1" = doe-ppp ]; then
    printf '%s\n' "$1" >> /run/dotm-pppoe-e2e/local-ip-up.calls
    exit 1
fi
HOOK
}

check_local_ip_up() {
    local pid group
    pid=$(systemctl show "$ppp" -p MainPID --value)
    group=$(systemctl show "$ppp" -p ControlGroup --value)
    ip_up_done() {
        [[ -s $fixture/local-ip-up.calls &&
           $(cat "/sys/fs/cgroup$group/cgroup.procs") == "$pid" ]]
    }
    wait_until 10 ip_up_done
    printf 'doe-ppp\n' | cmp "$fixture/local-ip-up.calls" -
    rm "$local_ip_up"
}

verify_bind_failure() {
    local ppp_resolv=/etc/ppp/resolv.conf
    local expected="$fixture/anchor.expected"
    systemctl stop "$ppp" "$dns_input"
    if [[ -f $ppp_resolv ]]; then
        cp -a "$ppp_resolv" "$fixture/anchor.before"
    fi
    printf 'nameserver 203.0.113.53\n' > "$expected"
    install -m 0644 "$expected" "$ppp_resolv"
    [[ ! -e $ppp_test_override ]]
    install -D -m 0644 /dev/stdin "$ppp_test_override" <<'UNIT'
[Service]
ExecStartPre=/usr/bin/rm /run/dotm-pppoe-dns-private/input
UNIT
    systemctl daemon-reload
    if systemctl start "$ppp"; then
        echo 'The original pppd start unexpectedly succeeded without the DNS bind source.' >&2
        return 1
    fi
    systemctl show "$ppp" -p ExecMainStatus --value | grep -Fx 226
    systemctl show "$ppp" -p MainPID --value | grep -Fx 0
    cmp "$expected" "$ppp_resolv"
    rm "$ppp_test_override"
    systemctl daemon-reload
    systemctl stop "$dns_input"
    systemctl reset-failed "$ppp"
    if [[ -f $fixture/anchor.before ]]; then
        cp -a "$fixture/anchor.before" "$ppp_resolv"
    else
        rm "$ppp_resolv"
    fi
    rm "$expected"
}

configure_openresolv() {
    cp -a /etc/resolvconf.conf "$fixture/resolvconf.before"
    cat > /etc/resolvconf.conf <<CONF
resolv_conf="$fixture/openresolv.conf"
state_dir="$fixture/openresolv"
CONF
}

expect_openresolv() {
    printf 'nameserver %s\n' "$@" > "$fixture/openresolv.expected"
    openresolv_nameservers() {
        resolvconf -l "$ppp_link" | grep '^nameserver ' | cmp -s "$fixture/openresolv.expected" -
    }
    wait_until 10 openresolv_nameservers
    resolvconf -l "$ppp_link"
    grep '^nameserver ' "$fixture/openresolv.conf" | cmp "$fixture/openresolv.expected" -
}

setup_mss_routes() {
    sysctl -n net.ipv4.ip_forward > "$fixture/ip4-forwarding.before"
    sysctl -q -w net.ipv4.ip_forward=1
    ip -4 address add 198.51.100.1/24 dev "$lan_link"
    ip -n "$lan" -4 address add 198.51.100.2/24 dev eth0
    ip -n "$lan" -4 route add 192.0.2.1/32 via 198.51.100.1
    ip -n "$lan" -4 route add 203.0.113.2/32 via 198.51.100.1
    ip link add doe-alt type veth peer name doe-isp-alt netns "$internet"
    ip link set doe-alt mtu 1400 up
    ip -n "$internet" link set doe-isp-alt up
    ip -4 address add 203.0.113.1/24 dev doe-alt
    ip -n "$internet" -4 address add 203.0.113.2/24 dev doe-isp-alt
    ip -6 address add 2001:db8:266:1::1/64 dev "$lan_link" nodad
    ip -n "$lan" -6 address add 2001:db8:266:1::2/64 dev eth0 nodad
    ip -6 route replace 2001:db8:260::1/128 dev "$ppp_link"
    ip -n "$lan" -6 route add 2001:db8:260::1/128 via 2001:db8:266:1::1
}

cleanup_mss_routes() {
    if [[ -f $fixture/ip4-forwarding.before ]]; then
        sysctl -q -w "net.ipv4.ip_forward=$(cat "$fixture/ip4-forwarding.before")"
        rm -f "$fixture/ip4-forwarding.before"
    fi
    ip -6 route delete 2001:db8:260::1/128 dev "$ppp_link" 2>/dev/null || true
    ip -6 address delete 2001:db8:266:1::1/64 dev "$lan_link" 2>/dev/null || true
    ip -4 address delete 198.51.100.1/24 dev "$lan_link" 2>/dev/null || true
    ip link delete doe-alt 2>/dev/null || true
}

probe_mss() {
    local scenario=$1 expected=$2 source destination interface sport flags display_flags
    local -a origin=(ip netns exec "$lan")
    source=198.51.100.2 destination=192.0.2.1 interface=doe-isp-ppp
    flags=syn display_flags=S sport=54620
    case "$scenario" in
        forwarded) ;;
        synack) flags=synack display_flags='S.' sport=54621 ;;
        local) source=192.0.2.2 origin=() sport=54622 ;;
        other) destination=203.0.113.2 interface=doe-isp-alt sport=54623 ;;
        ipv6) source=2001:db8:266:1::2 destination=2001:db8:260::1 sport=54624 ;;
        *) return 2 ;;
    esac
    ip netns exec "$internet" timeout 8 tcpdump -i "$interface" -l -nnvv -c 1 \
        "tcp src port $sport and dst port 54626" > "$fixture/mss.capture" 2> "$fixture/mss.stderr" &
    local capture=$!
    if ! wait_until 5 grep -Fq 'listening on' "$fixture/mss.stderr"; then
        cat "$fixture/mss.stderr" >&2
        wait "$capture" || true
        return 1
    fi
    "${origin[@]}" python "$fixture/tcp_probe.py" "$source" "$destination" "$sport" "$flags"
    local status=0
    wait "$capture" || status=$?
    cat "$fixture/mss.stderr" >&2
    cat "$fixture/mss.capture"
    [[ $status == 0 ]]
    grep -Fq "Flags [$display_flags]" "$fixture/mss.capture"
    grep -Fq "options [mss $expected]" "$fixture/mss.capture"
}

diagnostics() {
    for ns in "$internet" "$lan"; do
        ip -n "$ns" -br address || true
        ip -n "$ns" route show || true
        ip -n "$ns" -6 route show || true
    done
    ip -br address
    ip route show
    ip -6 route show
    # Only simulated passwords appear in this disposable fixture.
    journalctl --no-pager -n 250 -u "$ppp" -u "$ipv6" -u "$isp4" -u "$isp6" \
        -u "$mss" -u "$dns_watch" -u dnsmasq.service
}
cleanup() {
    rm -f -- "$ppp_test_override" "$local_ip_up"
    for unit in "$ppp" "$ipv6" "$isp4" "$isp6" "$mss" "$dns_watch" dnsmasq.service; do
        systemctl stop "$unit" 2>/dev/null || true
    done
    if [[ -f $fixture/anchor.expected ]]; then
        if [[ -f $fixture/anchor.before ]]; then
            cp -a "$fixture/anchor.before" /etc/ppp/resolv.conf
        else
            rm -f /etc/ppp/resolv.conf
        fi
        systemctl daemon-reload
    fi
    if [[ -f /run/NetworkManager/conf.d/95-dotm-pppoe-e2e.conf ]]; then
        nmcli connection delete dotm-pppoe-e2e 2>/dev/null || true
        systemctl stop NetworkManager.service
        ip link delete doe-nm 2>/dev/null || true
        rm -f /run/NetworkManager/conf.d/95-dotm-pppoe-e2e.conf
    fi
    if [[ -f $fixture/ip6-forwarding.before ]]; then
        sysctl -q -w "net.ipv6.conf.all.forwarding=$(cat "$fixture/ip6-forwarding.before")"
    fi
    cleanup_mss_routes
    if [[ -f $fixture/resolv.before ]] && ! snapshot_resolv | cmp -s "$fixture/resolv.before" -; then
        cp -a --remove-destination -- "$fixture/original-resolv.conf" /etc/resolv.conf
    fi
    if [[ -f $fixture/resolvconf.before ]]; then
        cp -a "$fixture/resolvconf.before" /etc/resolvconf.conf
    fi
    ip link delete "$veth" 2>/dev/null || true
    ip link delete "$lan_link" 2>/dev/null || true
    for ns in "$internet" "$lan"; do
        ip netns delete "$ns" 2>/dev/null || true
    done
    rm -rf -- "$fixture"
}

case "$1" in
    setup) setup ;;
    isp) shift; start_isp "$@" ;;
    isp6)
        systemd-run --quiet --collect --unit="$isp6" -p "NetworkNamespacePath=/run/netns/$internet" \
            /usr/bin/python "$fixture/isp6.py" doe-isp-ppp "$fixture/prefix"
        ;;
    prefix)
        printf '%s\n' "${2:-}" > "$fixture/.prefix"
        mv -f "$fixture/.prefix" "$fixture/prefix"
        ;;
    uplink)
        wait_until 45 ppp_address
        wait_until 10 ping -I "$ppp_link" -w 3 -c 2 192.0.2.1
        ;;
    ipv6)
        wait_until 15 isp_ppp_ready
        for attempt in $(seq 1 40); do
            if ip -6 -o address show dev "$ppp_link" |
                grep -Fq 'inet6 2001:db8:260:1::2/128 '; then
                break
            fi
            sleep 1
        done
        ip -6 -o address show dev "$ppp_link" | grep -F 'inet6 2001:db8:260:1::2/128 '
        ip -6 route show default dev "$ppp_link" | grep -F 'via fe80::1'
        ;;
    lan)
        wait_until 45 lan_address "$2"
        ip -n "$internet" -6 route replace "$2::/64" dev doe-isp-ppp
        wait_until 60 wait_client_slaac "$2"
        client_route() {
            ip -n "$lan" -6 route show default dev eth0 | grep -F 'via fe80:'
        }
        wait_until 20 client_route
        wait_until 20 ip netns exec "$lan" ping -6 -W 1 -w 3 -c 2 2001:db8:260::1
        ;;
    renew)
        renewals() { journalctl -b --no-pager -u "$isp6" | grep -c 'DHCPv6 type=5' || true; }
        before=$(renewals)
        renewed() { (( $(renewals) > before )); }
        wait_until 20 renewed
        ;;
    down)
        link_down() { ! ppp_address; }
        wait_until 15 link_down
        ;;
    failed)
        failed() { systemctl is-failed --quiet "$ppp"; }
        wait_until 30 failed
        systemctl show "$ppp" -p Result -p ExecMainStatus
        test "$(systemctl show "$ppp" --value -p ExecMainStatus)" -ne 0
        ;;
    ipv6-down)
        ipv6_down() { ! systemctl is-active --quiet "$ipv6"; }
        wait_until 15 ipv6_down
        test ! -e /etc/ppp/dotm-ipv6.conf
        test ! -e /etc/systemd/system/dotm-pppoe-ipv6.service
        ;;
    no-prefix)
        wait_until 35 old_address_absent "$2"
        ;;
    snapshot)
        stat -c '%i %y %a' "$peer"
        systemctl show "$ppp" -p InvocationID -p MainPID
        ;;
    routes)
        ip -4 route show default
        ;;
    management)
        snapshot_resolv | cmp "$fixture/resolv.before" -
        management_nm | cmp "$fixture/nm.before" -
        ip route show table main | grep -v "dev $ppp_link " | cmp "$fixture/management.before" -
        ;;
    management-wait)
        management_resolver() { snapshot_resolv | cmp -s "$fixture/resolv.before" -; }
        wait_until 10 management_resolver
        ;;
    dns-native-files)
        if command -v resolvconf; then
            echo 'This fixture exercises Arch PPP with the native resolv.conf fallback' >&2
            exit 1
        fi
        sha256sum /etc/ppp/ip-{up,down} /etc/ppp/ip-{up,down}.d/00-dns.sh
        ;;
    dns-system) shift; expect_dns /etc/resolv.conf "$@" ;;
    native-pppd) native_pppd "$2" ;;
    local-ip-up-setup) setup_local_ip_up ;;
    local-ip-up-once) check_local_ip_up ;;
    bind-failure) verify_bind_failure ;;
    openresolv-setup) configure_openresolv ;;
    openresolv-dns) shift; expect_openresolv "$@" ;;
    openresolv-absent)
        openresolv_unregistered() { [[ -z $(resolvconf -i "$ppp_link" 2>/dev/null) ]]; }
        wait_until 10 openresolv_unregistered
        ;;
    dns-file) shift; expect_dns "$dns_file" "$@" ;;
    dns-absent) wait_until 10 test ! -e "$dns_file" ;;
    dns-external)
        printf 'nameserver 203.0.113.53\n' > "$fixture/foreign-dns.conf"
        mv -f "$fixture/foreign-dns.conf" "$dns_file"
        ;;
    dns-external-cleanup)
        cmp -s "$fixture/pppoe-dns.conf.expected" "$dns_file"
        rm "$dns_file"
        ;;
    dns-watch-start) start_dns_watch ;;
    dns-watch-report)
        systemctl is-active --quiet "$dns_watch"
        cat "$fixture/dns.events"
        ;;
    mss-routes) setup_mss_routes ;;
    mss-routes-cleanup) cleanup_mss_routes ;;
    mss-probe) probe_mss "$2" "$3" ;;
    mss-snapshot)
        nft -j -a list table ip dotm_pppoe_mss
        systemctl show "$mss" -p InvocationID -p UnitFileState -p ActiveState
        ;;
    mss-off)
        test ! -L "/etc/systemd/system/multi-user.target.wants/$mss" &&
        ! systemctl is-active --quiet "$mss" &&
        ! systemctl is-enabled --quiet "$mss" &&
        ! nft list table ip dotm_pppoe_mss
        ;;
    diagnostics) diagnostics ;;
    cleanup) cleanup ;;
    *) exit 2 ;;
esac
