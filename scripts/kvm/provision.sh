#!/usr/bin/env bash
set -euo pipefail

role=$1
archive_server=$2
packages=(openssh sudo)
if [[ $role == a ]]; then
    packages+=(base-devel git ruby ruby-erb)
fi

printf 'Server = %s\n' "$archive_server" > /etc/pacman.d/mirrorlist
pacman -Syu --needed --noconfirm "${packages[@]}"
systemctl enable sshd.service

if [[ $role == a ]]; then
    ruby --disable-gems -rerb -e 'abort "Ruby 3.2+ required" if (RUBY_VERSION.split(".").first(2).map(&:to_i) <=> [3,2]) < 0; puts ERB.new("<%= RUBY_VERSION %>").result'
elif command -v ruby; then
    exit 1
fi

pacman -Q > /etc/dotm-lab-packages
pacman -Scc --noconfirm
rm -f /root/.ssh/authorized_keys /etc/ssh/ssh_host_*
cloud-init clean --logs --machine-id --seed
sync
printf '%s\n' 'dotm lab provisioning complete'
systemctl poweroff
