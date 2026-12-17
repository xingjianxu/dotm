# Managed by dotm (builtin/network/pppoe)
set -eu

check_dhcpcd_unit() {
  state=$(/usr/bin/systemctl show --property=ActiveState --value -- "$1")
  case "$state" in
    active|activating|reloading|refreshing)
      printf 'dotm PPPoE IPv6 cannot start while %s is active\n' "$1" >&2
      exit 1
      ;;
  esac
}

check_dhcpcd_unit dhcpcd.service
for interface do
  unit=$(/usr/bin/systemd-escape --template=dhcpcd@.service -- "$interface")
  check_dhcpcd_unit "$unit"
done
