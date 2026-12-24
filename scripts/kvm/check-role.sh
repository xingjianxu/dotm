#!/usr/bin/env bash
set -euo pipefail
role=$1
alice_home=$2
address=$3
expected_mirror=$4

[[ $(id -un) == runner ]]
id -Gn | tr ' ' '\n' | grep -Fx dotm
[[ $(getent passwd alice | cut -d: -f6) == "$alice_home" ]]
[[ -d $alice_home ]]
ip -o -4 addr show | grep -F " $address/24 "
if findmnt -rn -o FSTYPE | grep -Ex '9p|virtiofs'; then
    echo "unexpected host filesystem mount" >&2
    exit 1
fi
grep -Fx "Server = $expected_mirror" /etc/pacman.d/mirrorlist
printf 'hostname=%s runner=%s alice_home=%s\n' "$(cat /proc/sys/kernel/hostname)" "$(id -un)" "$alice_home"
pacman -Q openssh sudo cloud-init
ssh-keygen -lf /etc/ssh/ssh_host_ed25519_key.pub
if [[ $role == a ]]; then
    id dotm_member
    id dotm_outside
    id -Gn dotm_member | tr ' ' '\n' | grep -Fx dotm
    if id -Gn dotm_outside | tr ' ' '\n' | grep -Fx dotm; then
        echo "dotm_outside belongs to dotm" >&2
        exit 1
    fi
    pacman -Q git base-devel ruby ruby-erb
    ruby --disable-gems -rerb -e 'abort "Tests require Ruby 3.4.x, found #{RUBY_VERSION}" unless RUBY_VERSION.start_with?("3.4."); puts ERB.new("ruby_erb=<%= RUBY_VERSION %>").result'
elif pacman -Qq dotm >/dev/null 2>&1; then
    pacman -Q jq ruby ruby-erb
else
    if command -v ruby; then
        echo "Ruby found on target" >&2
        exit 1
    fi
    printf 'ruby=absent\n'
fi
