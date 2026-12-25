#!/usr/bin/env bash
set -Eeuo pipefail
export LC_ALL=C

# Boot a separate copy of the test image after masking its directory service in
# the image root. This leaves the first-boot task queued and lets us prepare a
# conflict on the actual deferred partition before the service can run.
[[ $EUID == 0 && -f /etc/arch-release && $(systemd-detect-virt --vm) == kvm &&
   $(</proc/sys/kernel/hostname) == dotm511install && ! -e /run/archiso ]]
unit=dotm-disk-directories.service
[[ $(systemctl is-enabled "$unit" 2>/dev/null || :) == masked ]]
[[ $(findmnt -n -M /archive -o FSTYPE) == ext4 ]]
[[ ! -e /archive/jobs ]]
status() {
    dotm status --no-workspace --verbose --json
}
status | jq -e '.hosts[0].pending.disk_directories == 1'
printf 'fixture must survive\n' >/archive/jobs
systemctl unmask "$unit"
systemctl start --no-block "$unit"

# The service may be in auto-restart state during the first two delays.
for ((i = 0; i < 90; i++)); do
    if [[ $(systemctl show -p ActiveState --value "$unit") == failed ]]; then
        break
    fi
    sleep 1
done
systemctl is-active --quiet multi-user.target
[[ $(systemctl show -p ActiveState --value "$unit") == failed ]]
[[ $(systemctl show -p NRestarts --value "$unit") == 3 ]]
journalctl -b -u "$unit" --no-pager
status | tee /var/tmp/dotm511-failed-status.json | jq -e '
  .hosts[0].pending |
  .disk_directories == 1 and
  any(.disk_directory_details[]; .path == "/archive" and (.error | length) > 0)
'
[[ $(</archive/jobs) == 'fixture must survive' ]]
unlink /archive/jobs
systemctl reset-failed "$unit"
systemctl start "$unit"
status | jq -e '.hosts[0].pending.disk_directories == 0'
"$(dirname -- "$0")/verify.sh"
