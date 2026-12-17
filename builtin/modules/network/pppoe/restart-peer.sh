unit=$1
shift
# dotm starts stopped services before running watched actions. A service that
# just started has already read the published configuration.
started=$(LC_ALL=C TZ=UTC0 /usr/bin/systemctl --timestamp=us show -P ExecMainStartTimestamp -- "$unit")
[ -n "$started" ] || exit 0
for path do
    [ -f "$path" ] || continue
    if [ -n "$(/usr/bin/find "$path" -maxdepth 0 -newermt "$started" -printf x)" ]; then
        exec /usr/bin/systemctl try-restart -- "$unit"
    fi
done
