#!/usr/bin/env bash
set -euo pipefail

if [[ ${1:-} != --isolated ]]; then
    [[ $# == 1 && $EUID == 0 ]] || { echo 'Run as root in an Arch VM-A with a dotm binary path' >&2; exit 2; }
    exec unshare --mount --uts --propagation private -- "$0" --isolated "$(realpath "$1")"
fi

binary=$2
base=$(mktemp -d /var/tmp/dotm-local-apply.XXXXXXXX)
chmod 755 "$base"

# The role baseline supplies alice, dotm_member and dotm_outside. Mount isolated
# homes and status directories over the guest paths before using the actual CLI.
cp -a /etc "$base/etc"
mount --bind "$base/etc" /etc
mkdir "$base/state" "$base/run"
mount --bind "$base/state" /var/lib
mount --bind "$base/run" /run
for user in alice dotm_member dotm_outside; do
    home=$(getent passwd "$user" | cut -d: -f6)
    install -d -o "$user" -g "$(id -gn "$user")" -m 0700 "$base/$user"
    mount --bind "$base/$user" "$home"
done
install -m 0755 "$binary" "$base/dotm"
dotm=$base/dotm
workspace=$base/workspace
mkdir -p "$workspace/hosts"
cd "$workspace"
export XDG_CONFIG_HOME=$base/config XDG_CACHE_HOME=$base/cache
printf '%s\n' lab > /proc/sys/kernel/hostname
db=/var/lib/dotm/state/state.db
manifest=hosts/lab.rb

reject() {
    local expected=$1 name=$2 code=0
    shift 2
    "$@" > "$base/$name.json" 2> "$base/$name.err" || code=$?
    if [[ $code != "$expected" ]]; then
        cat "$base/$name.json" "$base/$name.err" >&2
        printf 'Expected exit %s, got %s for %s\n' "$expected" "$code" "$name" >&2
        return 1
    fi
}

stamp() { stat -c '%i %y' -- "$1"; }
sql() { sqlite3 -readonly -batch "$db" "$1"; }
json() { ruby --disable-gems -rjson -e "x=JSON.parse(STDIN.read).fetch('hosts').fetch(0); $1"; }

printf '%s\n' "Records at $base"
outside=$base/outside
mkdir "$outside"
printf 'outside-sentinel' > "$outside/file"
ln -s "$outside" /home/alice/trap
cat > "$manifest" <<'RUBY'
default_user "alice", nopasswd: false
file "~/a-valid", content: "do not write"
file "~/trap/file", content: "replacement", owner: "alice"
directory "~/trap/subdir"
symlink "~/trap/link", to: "."
file "~/forced", content: force("first")
file "~/forced", content: force("second")
RUBY
reject 4 ancestor "$dotm" apply --json
if grep -q 'outside-sentinel' "$base/ancestor.json" "$base/ancestor.err"; then
    echo 'Unsafe preview exposed the sentinel' >&2
    exit 1
fi
grep -q 'ancestor is not a directory or is a symbolic link' "$base/ancestor.err"
[[ $(cat "$outside/file") == outside-sentinel && $(stat -c %u "$outside/file") == 0 ]]
[[ ! -e $outside/subdir && ! -L $outside/link && ! -e /home/alice/a-valid && ! -e $db ]]

mkdir "$base/nonempty"
printf 'keep' > "$base/nonempty/child"
printf 'file %s, content: "replacement"\n' "\"$base/nonempty\"" > "$manifest"
reject 4 nonempty "$dotm" apply --json
[[ $(cat "$base/nonempty/child") == keep && ! -e $db ]]
printf '%s\n' 'Symlink and unsafe type preflights preserved existing objects before binding'

install -d -o alice -g alice -m 0700 /home/alice/.config/demo
printf 'same' > "$base/matching"
install -o alice -g alice -m 0600 "$base/matching" /home/alice/.config/demo/matching
matching=/home/alice/.config/demo/matching
new=/home/alice/.config/demo/new
matching_before=$(stamp "$matching")
cat > "$manifest" <<'RUBY'
default_user "alice", nopasswd: false
directory "~/.config/demo", mode: 0o700
file "~/.config/demo/matching", content: "same", mode: 0o600
file "~/.config/demo/new", content: "new", mode: 0o600
symlink "~/.config/demo/current", to: "./new"
RUBY
"$dotm" apply | tee "$base/initial.txt"
grep -q 'take over without modifying' "$base/initial.txt"
[[ $(stamp "$matching") == "$matching_before" && $(cat "$new") == new ]]
[[ $(readlink /home/alice/.config/demo/current) == ./new ]]
[[ $(stat -c '%U %a' "$new") == 'alice 600' ]]
[[ $(sql 'SELECT host FROM host_binding') == lab ]]
[[ $(sql 'PRAGMA journal_mode') == delete ]]
[[ $(stat -c '%U:%G %a' "$db") == 'root:dotm 664' ]]
new_before=$(stamp "$new")
"$dotm" apply --json > "$base/repeated.json"
json 'abort unless x.fetch("changes").all? { |r| r.fetch("change") == "unchanged" }' < "$base/repeated.json"
chmod 0644 "$new"
printf '%s\n' renamed > /proc/sys/kernel/hostname
"$dotm" apply --json > "$base/renamed.json"
json 'abort unless x.fetch("host") == "lab" && x.fetch("entry") == "hosts/lab.rb"' < "$base/renamed.json"
[[ $(stamp "$new") == "$new_before" && $(stat -c %a "$new") == 600 ]]
reject 4 rebind "$dotm" config set host renamed
printf '%s\n' 'First apply adopted the matching inode, repeat made no file changes, and mode repair after rename used the binding'
[[ ! -e $matching.bak && ! -e $new.bak ]]

app=/home/alice/.config/demo/app.conf
race=/home/alice/.config/demo/race.conf
printf 'binary\000\377\n' > "$base/original"
install -o alice -g alice -m 0440 "$base/original" "$app"
printf 'previous backup' > "$app.bak"
mkdir "$app.bak.1"
printf 'race original' > "$race"
cat > "$manifest" <<'RUBY'
default_user "alice", nopasswd: false
file "~/.config/demo/app.conf", content: "new app", mode: 0o644
file "~/.config/demo/race.conf", content: "new race"
file "~/.config/demo/race.conf.bak.1", content: "declared"
RUBY
app_before=$(stamp "$app")
"$dotm" plan --json > "$base/backup-plan.json"
json 'abort unless x.fetch("changes").map { |r| r.fetch("backup_path")&.split("/")&.last } == ["app.conf.bak.2", "race.conf.bak", nil]' < "$base/backup-plan.json"
[[ $(stamp "$app") == "$app_before" && ! -e $app.bak.2 && ! -e $race.bak ]]
[[ $(sql "SELECT count(*) FROM managed_resources WHERE path IN ('$app', '$race')") == 0 ]]
ln -s "$outside/absent" "$race.bak"
"$dotm" apply --json > "$base/backup-apply.json"
json 'abort unless x.fetch("changes").map { |r| r["actual_backup_path"]&.split("/")&.last } == ["app.conf.bak.2", "race.conf.bak.2", nil]' < "$base/backup-apply.json"
cmp "$base/original" "$app.bak.2"
[[ $(stat -c '%U %a' "$app.bak.2") == 'alice 400' ]]
[[ $(cat "$app") == 'new app' && $(cat "$app.bak") == 'previous backup' && -d $app.bak.1 ]]
[[ $(readlink "$race.bak") == "$outside/absent" && ! -e $outside/absent ]]
[[ $(cat "$race.bak.1") == declared && $(cat "$race.bak.2") == 'race original' ]]
[[ $(sql "SELECT count(*) FROM managed_resources WHERE path IN ('$app.bak.2', '$race.bak.2')") == 0 ]]
sed -i 's/new app/newer app/' "$manifest"
"$dotm" apply --json > "$base/backup-repeat.json"
json 'abort if x.fetch("changes").any? { |r| r.key?("actual_backup_path") }' < "$base/backup-repeat.json"
[[ $(cat "$app") == 'newer app' && ! -e $app.bak.3 && ! -e $race.bak.3 ]]
printf '%s\n' 'Read-only plan predicted names. Apply preserved old entries, binary bytes, original owner and declared paths. Repeat made no backup.'

mkdir "$base/backup-disk"
mount -t tmpfs -o size=64k,mode=0755 tmpfs "$base/backup-disk"
full_backup=$base/backup-disk/file
dd if=/dev/zero of="$full_backup" bs=4096 count=10 status=none
dd if=/dev/zero of="$base/backup-disk/filler" bs=4096 count=3 status=none
backup_inode=$(stamp "$full_backup")
backup_hash=$(sha256sum "$full_backup")
before_backup_failure=$(sql 'SELECT bundle_sha256 FROM last_success')
printf 'file "%s", content: "small replacement"\n' "$full_backup" > "$manifest"
reject 1 backup-full "$dotm" apply --json
grep -q 'cannot save backup.*No space left on device' "$base/backup-full.err"
[[ $(stamp "$full_backup") == "$backup_inode" && $(sha256sum "$full_backup") == "$backup_hash" ]]
[[ $(stat -c %a "$full_backup.bak") == 0 ]]
[[ $(find "$base/backup-disk" -mindepth 1 -maxdepth 1 -type f | wc -l) == 3 ]]
[[ $(sql "SELECT count(*) FROM managed_resources WHERE path='$full_backup'") == 0 ]]
[[ $(sql 'SELECT bundle_sha256 FROM last_success') == "$before_backup_failure" ]]
json 'abort if x.fetch("changes").first.key?("actual_backup_path")' < "$base/backup-full.json"
mount -o remount,size=1m "$base/backup-disk"
"$dotm" apply | tee "$base/backup-recovered.txt"
grep -Fq "backed up to $full_backup.bak.1" "$base/backup-recovered.txt"
[[ $(cat "$full_backup") == 'small replacement' ]]
[[ $(sha256sum "$full_backup.bak.1" | cut -d' ' -f1) == "${backup_hash%% *}" ]]
[[ $(sql "SELECT count(*) FROM managed_resources WHERE path='$full_backup'") == 1 ]]
printf '%s\n' 'Real ENOSPC while copying a backup preserved the original inode and success record. Retry saved the full backup and applied.'

mkdir "$base/disk"
mount -t tmpfs -o size=64k,mode=0755 tmpfs "$base/disk"
a=$base/a-first
b=$base/disk/b-second
z=$base/z-last
printf 'file "%s", content: "a-old"\nfile "%s", content: "b-old"\n' "$a" "$b" > "$manifest"
"$dotm" apply --json > "$base/recovery-seed.json"
old=$(sql 'SELECT bundle_sha256 FROM last_success')
b_before=$(stamp "$b")
printf 'file "%s", content: "a-new"\nfile "%s", content: ("z" * 131072)\nfile "%s", content: "last"\n' "$a" "$b" "$z" > "$manifest"
reject 1 full "$dotm" apply --json
grep -q 'No space left on device' "$base/full.err"
failed=$(json 'puts x.fetch("bundle_sha256")' < "$base/full.json")
[[ $failed != "$old" && $(sql 'SELECT bundle_sha256 FROM last_success') == "$old" ]]
[[ $(cat "$a") == a-new && $(cat "$b") == b-old && $(stamp "$b") == "$b_before" && ! -e $z ]]
[[ $(find "$base/disk" -mindepth 1 -maxdepth 1 -printf '%f\n') == b-second ]]
[[ $(sql "SELECT status FROM apply_run_resources WHERE run_id=(SELECT max(id) FROM apply_runs) AND path='$a'") == completed ]]
[[ $(sql "SELECT status FROM apply_run_resources WHERE run_id=(SELECT max(id) FROM apply_runs) AND path='$b'") == failed ]]
[[ $(sql "SELECT count(*) FROM managed_resources WHERE path='$z'") == 0 ]]
a_after_failure=$(stamp "$a")
mount -o remount,size=1m "$base/disk"
"$dotm" apply --json > "$base/resumed.json"
[[ $(sql 'SELECT bundle_sha256 FROM last_success') == "$failed" ]]
[[ $(stamp "$a") == "$a_after_failure" && $(stat -c %s "$b") == 131072 && $(cat "$z") == last ]]
json 'abort unless x.fetch("changes").map { |r| r.fetch("change") } == %w[unchanged update add]' < "$base/resumed.json"
printf 'ENOSPC preserved the second inode and success SHA %s, then retry finished package %s\n' "$old" "$failed"

printf 'file "%s", content: "serial"\n' "$base/lock-result" > "$manifest"
exec {hold}>>/run/dotm/apply.lock
flock -x "$hold"
( exec {hold}>&-; exec "$dotm" apply --json > "$base/lock1.json" ) &
first=$!
( exec {hold}>&-; exec "$dotm" apply --json > "$base/lock2.json" ) &
second=$!
# Wait until both applications reach the same kernel lock, bounding a broken test.
both_waiting() {
    awk -v first="$first" -v second="$second" '
        $2 == "->" && $3 == "FLOCK" {
            if ($6 == first) a = 1
            if ($6 == second) b = 1
        }
        END { exit !(a && b) }
    ' /proc/locks
}
for _ in {1..100}; do
    if both_waiting; then break; fi
    kill -0 "$first" "$second"
    sleep 0.1
done
both_waiting
[[ ! -e $base/lock-result ]]
flock -u "$hold"
exec {hold}>&-
wait "$first"
wait "$second"
for index in 1 2; do json 'puts x.fetch("changes").first.fetch("change")' < "$base/lock$index.json"; done | sort > "$base/lock-changes"
printf 'add\nunchanged\n' | diff - "$base/lock-changes"
printf '%s\n' 'Both CLI processes waited on the same flock and only one saw an addition'

# The permission case starts with installer-initialized state. Its group member
# should only need access to its own declaration, independent of earlier root runs.
mkdir "$base/permissions-state" "$base/permissions-run"
mount --bind "$base/permissions-state" /var/lib
mount --bind "$base/permissions-run" /run
install -d -o root -g dotm -m 2775 /var/lib/dotm
sqlite3 -batch /var/lib/dotm/state.db <<'SQL'
CREATE TABLE host_binding(singleton INTEGER PRIMARY KEY CHECK (singleton = 1), host TEXT NOT NULL);
INSERT INTO host_binding VALUES (1, 'lab');
SQL
chown root:dotm /var/lib/dotm/state.db
chmod 0664 /var/lib/dotm/state.db
install -d -o root -g root -m 0700 /var/lib/dotm-disk
printf '%s\n' 'legacy Snapper ownership' >/var/lib/dotm-disk/config.root
"$dotm" __initialize-state
"$dotm" __initialize-state
[[ ! -e /var/lib/dotm/state.db && ! -e /var/lib/dotm-disk ]]
[[ $(sql 'SELECT host FROM host_binding') == lab ]]
[[ $(stat -c '%U:%G %a' /var/lib/dotm) == 'root:root 755' ]]
[[ $(stat -c '%U:%G %a' /var/lib/dotm/state) == 'root:dotm 2775' ]]
[[ $(stat -c '%U:%G %a' "$db") == 'root:dotm 664' ]]
[[ $(stat -c '%U:%G %a' /var/lib/dotm/snapper) == 'root:root 700' ]]
grep -Fxq 'legacy Snapper ownership' /var/lib/dotm/snapper/config.root
printf '%s\n' lab > /proc/sys/kernel/hostname
install -d -o dotm_member -g dotm_member -m 0500 /home/dotm_member/reopen
cat > "$manifest" <<'RUBY'
default_user "dotm_member", nopasswd: false
directory "~/reopen", mode: 0o700
file "~/reopen/demo", content: "member", mode: 0o600
RUBY
as_user() {
    local user=$1
    shift
    setpriv --reuid="$(id -u "$user")" --regid="$(id -g "$user")" --init-groups \
        env HOME="/home/$user" XDG_CONFIG_HOME="/home/$user/.config" XDG_CACHE_HOME="/home/$user/.cache" "$@"
}
as_user dotm_member test ! -w /var/lib/dotm
as_user dotm_member test -w /var/lib/dotm/state
as_user dotm_member "$dotm" apply --json > "$base/member.json"
[[ $(cat /home/dotm_member/reopen/demo) == member ]]
[[ $(stat -c '%U %a' /home/dotm_member/reopen/demo) == 'dotm_member 600' ]]
[[ $(sql "SELECT kind FROM managed_resources WHERE path='/home/dotm_member/reopen/demo'") == file ]]
install -d /etc/sudoers.d
printf '%s\n' 'dotm_outside ALL=(root) !/usr/bin/dotm' > /etc/sudoers.d/zz-dotm-local-apply
chmod 0440 /etc/sudoers.d/zz-dotm-local-apply
reject 1 outside as_user dotm_outside "$dotm" apply --json </dev/null
grep -q '本机应用需要 sudo' "$base/outside.err"
printf '%s\n' 'Non-root dotm group member wrote and recorded its own file. Sudo denied the outside account.'
