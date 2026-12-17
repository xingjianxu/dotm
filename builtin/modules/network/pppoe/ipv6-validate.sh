# Managed by dotm (builtin/network/pppoe)
# --variables reads the configuration without opening an interface or
# requesting a lease. The parser can diagnose errors without exiting nonzero.
config=$1
shift
for interface do
  if errors=$(/usr/bin/dhcpcd -6 --variables -f "$config" -- "$interface" 2>&1 >/dev/null) &&
      [ -z "$errors" ]; then
    continue
  fi
  printf 'Cannot parse dhcpcd configuration for %s\n' "$interface" >&2
  if [ -n "$errors" ]; then
    printf '%s\n' "$errors" >&2
  fi
  exit 1
done
