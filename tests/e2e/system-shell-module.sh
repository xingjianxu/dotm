#!/usr/bin/env bash
set -euo pipefail

# Run on an isolated Arch target after applying a host using system/shell.
while read -r command package; do
    test -x "/usr/bin/$command"
    test "$(pacman -Qqo "/usr/bin/$command")" = "$package"
    pacman -Q "$package"
done <<'PACKAGES'
telnet inetutils
nslookup bind
lsusb usbutils
btop btop
nmap nmap
wget wget
iperf3 iperf3
PACKAGES
