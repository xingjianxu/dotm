# Run in private mount and network namespaces. The installer may supply only
# a minimal /dev, and pppd writes to syslog even in dryrun mode.
exec >/dev/null 2>&1
/usr/bin/mount -t tmpfs -o mode=0755,nosuid,noexec tmpfs /dev
/usr/bin/mount -t tmpfs -o mode=0755,nosuid,nodev,noexec tmpfs /run
/usr/bin/mknod -m 666 /dev/null c 1 3
/usr/bin/mknod -m 666 /dev/urandom c 1 9
/usr/bin/mknod -m 600 /dev/ppp c 108 0
/usr/bin/ip link add name "$2" type dummy
/usr/bin/ip link set dev "$2" up
exec /usr/bin/pppd file "$1" dryrun nodetach nolog
