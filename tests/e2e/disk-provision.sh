#!/usr/bin/env bash
set -Eeuo pipefail
umask 077
export LC_ALL=C.UTF-8

# Run with root to seed fixtures on a fresh, disposable Arch VM-A. All dotm
# calls except the explicit direct-root cases run as the specified guest user.
if [[ $# != 2 || $EUID != 0 || ! -f /etc/arch-release ||
      $(systemd-detect-virt --vm) != kvm || $(< /proc/sys/kernel/hostname) != dotm-control ]]; then
    echo 'Usage in a disposable Arch VM-A: disk-provision.sh DATA_DISK WITNESS_DISK' >&2
    exit 2
fi

data=$(readlink -e -- "$1")
witness=$(readlink -e -- "$2")
binding=/var/lib/dotm/disk-binding.json
fstab=/etc/fstab
host=provisionlab
data_mount=/mnt/dotm-provision-data
witness_mount=/mnt/dotm-provision-hold
member=dotm_member
outside=dotm_outside
assert_blank_disk() {
    local device=$1 serial=$2
    [[ $device =~ ^/dev/vd[a-z]+$ && -b $device ]]
    [[ $(lsblk -bdn -o SIZE -- "$device") == 1073741824 ]]
    [[ $(lsblk -dn -o SERIAL -- "$device") == "$serial" ]]
    [[ $(lsblk -nr -o TYPE -- "$device") == disk ]]
    [[ -z $(lsblk -nr -o MOUNTPOINTS -- "$device") &&
       -z $(ls -A -- "/sys/class/block/${device##*/}/holders") &&
       -z $(wipefs -n --noheadings -- "$device") ]]
}
assert_blank_disk "$data" DOTM-PROVISION-DATA
assert_blank_disk "$witness" DOTM-PROVISION-HOLD
[[ $data != "$witness" && ! -e $binding && ! -L $binding &&
   ! -e $data_mount && ! -L $data_mount && ! -e $witness_mount && ! -L $witness_mount ]]

evidence=$(mktemp -d /var/tmp/dotm-provision.XXXXXXXX)
printf 'Evidence: %s\n' "$evidence"
trap 'printf "Failed at line %s. Evidence: %s\n" "$LINENO" "$evidence" >&2' ERR
top=$evidence/btrfs-top
binding_mount=0
binding_file_mount=0
cleanup() {
    if mountpoint -q "$top"; then umount -- "$top"; fi
    if ((binding_file_mount)) && findmnt -n -M "$binding" >/dev/null; then umount -- "$binding"; fi
    if ((binding_mount)); then umount -- /var/lib/dotm; fi
    systemctl start dotm.socket
}
trap cleanup EXIT

exec 3>"$evidence/scenarios.tsv"
record() {
    local name=$1 expect=$2 status=0
    shift 2
    "$@" >"$evidence/$name.out" 2>"$evidence/$name.err" || status=$?
    printf '%s\t%s\t%s\n' "$name" "$expect" "$status" >&3
    if [[ $status != "$expect" && ! ( $expect == fail && $status != 0 ) ]]; then
        cat -- "$evidence/$name.out" "$evidence/$name.err" >&2
        printf '%s: expected %s, got %s\n' "$name" "$expect" "$status" >&2
        return 1
    fi
}

as_member() { runuser -u "$member" -- "$@"; }
fs_id() { blkid -c /dev/null -s "$1" -o value -- "$2"; }
fingerprint() {
    local disk=$1 part
    sfdisk --dump -- "$disk"
    while read -r part; do
        blkid -c /dev/null -o export -- "$part"
    done < <(lsblk -lnpo PATH,TYPE -- "$disk" | awk '$2 == "part" { print $1 }')
}

with_terminal() {
    local user=$1 reply=$2
    shift 2
    python - "$user" "$reply" "$@" <<'PY'
import errno
import json
import os
import pty
import pwd
import select
import signal
import subprocess
import sys
import tempfile
import time

user, reply, *command = sys.argv[1:]
account = pwd.getpwnam(user)
pid, terminal = pty.fork()
if pid == 0:
    os.initgroups(user, account.pw_gid)
    os.setgid(account.pw_gid)
    os.setuid(account.pw_uid)
    os.environ.update(HOME=account.pw_dir, USER=user, LOGNAME=user, TERM="dumb")
    os.execvp(command[0], command)

deadline = time.monotonic() + 120
transcript = bytearray()
answered = detached = False
try:
    while time.monotonic() < deadline:
        if not select.select([terminal], [], [], 0.1)[0]:
            continue
        try:
            data = os.read(terminal, 16384)
        except OSError as error:
            if error.errno != errno.EIO:
                raise
            break
        if not data:
            break
        sys.stdout.buffer.write(data)
        sys.stdout.buffer.flush()
        transcript.extend(data)
        if not answered and b"[y/N]" in transcript:
            if reply == "disconnect-before":
                detached = True
                break
            if reply == "change-binding":
                path = "/var/lib/dotm/disk-binding.json"
                with open(path, encoding="utf-8") as stream:
                    document = json.load(stream)
                document["host"] += "-moved"
                with tempfile.NamedTemporaryFile(
                    mode="w", encoding="utf-8", dir=os.path.dirname(path), delete=False
                ) as stream:
                    json.dump(document, stream)
                os.replace(stream.name, path)
            if reply == "protect-binding-dir":
                subprocess.run(["mount", "-o", "remount,bind,ro", "--", "/var/lib/dotm"], check=True)
            if reply == "protect-binding-file":
                path = "/var/lib/dotm/disk-binding.json"
                subprocess.run(["mount", "--bind", "--", path, path], check=True)
            os.write(terminal, b"n\n" if reply == "n" else b"y\n")
            answered = True
        if reply == "disconnect-after" and answered and "正在清除".encode() in transcript:
            detached = True
            break
    else:
        raise RuntimeError("disk confirmation timed out")
finally:
    os.close(terminal)
    if detached:
        # Enforce a socket disconnect even if the caller ignores terminal SIGHUP.
        try:
            os.kill(pid, signal.SIGKILL)
        except ProcessLookupError:
            pass
    _, status = os.waitpid(pid, 0)

if reply.startswith("disconnect-"):
    sys.exit(0 if detached else 125)
if not answered:
    sys.exit(125)
sys.exit(os.waitstatus_to_exitcode(status))
PY
}

wait_binding_change() {
    local original=$1
    local -i tries
    for ((tries=0; tries<120; tries++)); do
        if ! cmp -s -- "$original" "$binding"; then return 0; fi
        sleep 0.25
    done
    echo 'No binding update after confirmed client disconnect' >&2
    return 1
}

write_layout() {
    local filesystem=$1 witness_device=$2
    cat >"hosts/$host/disks.rb" <<RUBY
warn "dotm-ruby-euid=#{Process.euid}"

disk :archive, device: :runtime do
  gpt do
    partition :page, size: "64MiB", type: :swap, label: "PROVISION-SWAP" do
      swap
    end
    partition :store, size: :remaining, label: "PROVISION-DATA" do
      filesystem :$filesystem, mountpoint: "$data_mount"
    end
  end
end

disk :witness, device: $witness_device do
  gpt do
    partition :store, size: :remaining, label: "PROVISION-HOLD" do
      filesystem :ext4, mountpoint: "$witness_mount"
    end
  end
end
RUBY
    chmod 0644 -- "hosts/$host/disks.rb"
}

exec > >(tee "$evidence/run.log") 2>&1
dotm --version
sha256sum -- /usr/bin/dotm
pacman -Q dotm systemd util-linux btrfs-progs
ruby --disable-gems -rerb -e 'abort "Ruby 3.4.x required" unless RUBY_VERSION.start_with?("3.4."); puts RUBY_VERSION'
id "$member"
id "$outside"
[[ " $(id -nG "$member") " == *' dotm '* && " $(id -nG "$outside") " != *' dotm '* ]]
chmod 0711 -- "$evidence"
mkdir -m 0755 -- "$evidence/workspace"
cd -- "$evidence/workspace"
mkdir -m 0755 -- hosts "hosts/$host"
touch -- "hosts/$host.rb"
chmod 0644 -- "hosts/$host.rb"
write_layout ext4 "\"$witness\""
dotm config set host "$host"
systemctl start dotm.socket
[[ $(systemctl show -p User --value dotm.service) == root ]]

record fixed-override fail as_member dotm disk provision witness -H "$host" --device "witness=$data" --dry-run
record root-fixed-plan 0 dotm disk provision witness --dry-run
record root-fixed-provision 0 with_terminal root y dotm disk provision witness -H "$host"
[[ ! -e $binding && $(fs_id TYPE "${witness}1") == ext4 && $(fs_id LABEL "${witness}1") == PROVISION-HOLD ]]

sfdisk --lock=yes -- "$data" >"$evidence/seed-data.out" <<'PARTITIONS'
label: gpt
size=64MiB, type=swap, name="PROVISION-SWAP"
type=linux, name="PROVISION-DATA"
PARTITIONS
udevadm settle
swap_part=${data}1
data_part=${data}2
witness_part=${witness}1
for part in "$swap_part" "$data_part" "$witness_part"; do
    [[ /dev/$(lsblk -dn -o PKNAME -- "$part") == "${part:0:-1}" ]]
done
mkswap -L PROVISION-SWAP -- "$swap_part" >"$evidence/seed-swap.out"
mkfs.ext4 -q -L PROVISION-DATA -- "$data_part"
udevadm settle
record label-only-plan 0 as_member dotm plan --json
[[ ! -e $binding ]]
python - "$binding" "$host" "$swap_part" "$data_part" "$witness_part" <<'PY'
import json
import subprocess
import sys

path, host, *devices = sys.argv[1:]
partitions = []
for disk, name, device in zip(("archive", "archive", "witness"), ("page", "store", "store"), devices):
    def read(field):
        return subprocess.check_output(["blkid", "-c", "/dev/null", "-s", field, "-o", "value", device],
                                       text=True).strip()
    partitions.append(dict(disk=disk, partition=name, fs=read("TYPE"), uuid=read("UUID"), partuuid=read("PARTUUID")))
with open(path, "x", encoding="utf-8") as stream:
    json.dump(dict(schema=1, host=host, partitions=partitions), stream)
PY
[[ $(stat -c '%u:%g %a' "$binding") == '0:0 600' ]]
record seed-apply 0 as_member dotm apply --json
printf 'Witness contents survive\n' >"$witness_mount/witness-marker"
cp -- "$fstab" "$evidence/original.fstab"
cp -- "$binding" "$evidence/original.binding.json"
fingerprint "$data" >"$evidence/original.data"
fingerprint "$witness" >"$evidence/original.witness"
old_uuid=$(fs_id UUID "$data_part")

write_layout btrfs :runtime
find . -type f -print | sort >"$evidence/workspace-before"
command=(dotm disk provision archive --host "$host" --device "archive=$data")
record unauthorized fail runuser -u "$outside" -- "${command[@]}" --dry-run
record occupied fail as_member "${command[@]}" --dry-run
umount -- "$data_mount" "$witness_mount"
swapoff -- "$swap_part"
record bound-to-other-disk fail as_member dotm disk provision archive --host "$host" --device "archive=$witness" --dry-run
record missing-device fail as_member dotm disk provision archive --host "$host" --dry-run
record wrong-logical-disk fail as_member dotm disk provision archive --host "$host" --device "witness=$data" --dry-run
record partition-instead-of-disk fail as_member dotm disk provision archive --host "$host" --device "archive=$data_part" --dry-run

systemctl stop dotm.socket dotm.service
record no-socket fail as_member "${command[@]}" --dry-run
systemctl start dotm.socket
record preview 0 as_member "${command[@]}" --dry-run
grep -F "dotm-ruby-euid=$(id -u "$member")" "$evidence/preview."{out,err}
grep -F '绑定更新' "$evidence/preview."{out,err}
grep -F 'btrfs' "$evidence/preview.out"
record piped-confirmation fail bash -c 'printf "y\n" | setsid --wait runuser -u "$@"' dotm-confirm "$member" -- "${command[@]}"
record denied fail with_terminal "$member" n "${command[@]}"
grep -F '[y/N]' "$evidence/denied.out"
record disconnected-before 0 with_terminal "$member" disconnect-before "${command[@]}"
flock -w 10 /run/dotm/apply.lock true
cmp -- "$binding" "$evidence/original.binding.json"
record binding-changed-before-write fail with_terminal "$member" change-binding "${command[@]}"
grep -F '[y/N]' "$evidence/binding-changed-before-write.out"
if grep -Fq '正在清除' "$evidence/binding-changed-before-write.out"; then exit 1; fi
install -m 0600 -- "$evidence/original.binding.json" "$binding.fixture"
mv -T -- "$binding.fixture" "$binding"
mount --bind -- /var/lib/dotm /var/lib/dotm
binding_mount=1
record binding-read-only-before-write fail with_terminal "$member" protect-binding-dir "${command[@]}"
grep -F '[y/N]' "$evidence/binding-read-only-before-write.out"
if grep -Fq '正在清除' "$evidence/binding-read-only-before-write.out"; then exit 1; fi
umount -- /var/lib/dotm
binding_mount=0
cmp -- "$binding" "$evidence/original.binding.json"
cmp -- "$fstab" "$evidence/original.fstab"
cmp -- "$evidence/original.data" <(fingerprint "$data")
cmp -- "$evidence/original.witness" <(fingerprint "$witness")

record provision 0 with_terminal "$member" y "${command[@]}"
find . -type f -print | sort >"$evidence/workspace-after"
cmp -- "$evidence/workspace-before" "$evidence/workspace-after"
[[ $(stat -c '%u:%g %a' "$binding") == '0:0 600' ]]
[[ $(fs_id TYPE "$swap_part") == swap && $(fs_id TYPE "$data_part") == btrfs ]]
[[ $(fs_id LABEL "$swap_part") == PROVISION-SWAP && $(fs_id LABEL "$data_part") == PROVISION-DATA ]]
new_uuid=$(fs_id UUID "$data_part")
[[ $new_uuid != "$old_uuid" ]]
cmp -- "$fstab" "$evidence/original.fstab"
cmp -- "$evidence/original.witness" <(fingerprint "$witness")
python - "$evidence/original.binding.json" "$binding" "$data" <<'PY'
import json
import subprocess
import sys

old, new, data = sys.argv[1:]
with open(old, encoding="utf-8") as source:
    old = json.load(source)
with open(new, encoding="utf-8") as source:
    new = json.load(source)
assert old["schema"] == new["schema"] and old["host"] == new["host"]
assert [p for p in old["partitions"] if p["disk"] == "witness"] == [p for p in new["partitions"] if p["disk"] == "witness"]
original = {p["partition"]: p for p in old["partitions"] if p["disk"] == "archive"}
current = {p["partition"]: p for p in new["partitions"] if p["disk"] == "archive"}
assert set(current) == {"page", "store"}
for index, label in enumerate(("page", "store"), 1):
    device = data + str(index)
    for field in ("UUID", "PARTUUID", "TYPE"):
        value = subprocess.check_output(["blkid", "-c", "/dev/null", "-s", field, "-o", "value", device],
                                        text=True).strip()
        assert value and value.lower() == current[label]["fs" if field == "TYPE" else field.lower()].lower()
        if field != "TYPE":
            assert value.lower() != original[label][field.lower()].lower()
layout = json.loads(subprocess.check_output(["sfdisk", "--json", data]))["partitiontable"]
first, second = layout["partitions"]
assert layout["label"] == "gpt"
assert first["start"] * layout["sectorsize"] == 1024**2
assert first["size"] * layout["sectorsize"] == 64 * 1024**2
assert second["start"] == first["start"] + first["size"]
assert second["start"] + second["size"] - 1 == layout["lastlba"]
PY

mkdir -- "$top"
mount -t btrfs -o ro,subvolid=5 -- "$data_part" "$top"
btrfs subvolume show -- "$top/@store" >"$evidence/subvolume.out"
umount -- "$top"
record follow-up-plan 0 as_member dotm plan --json
grep -F "$new_uuid" "$evidence/follow-up-plan.out"
record follow-up-apply 0 as_member dotm apply --json
[[ $(findmnt -n -M "$data_mount" -o FSTYPE,FSROOT) == 'btrfs /@store' ]]
[[ $(<"$witness_mount/witness-marker") == 'Witness contents survive' ]]
grep -F "UUID=$new_uuid" "$fstab"
if grep -Fq "UUID=$old_uuid" "$fstab"; then exit 1; fi
cp -- "$binding" "$evidence/rebuilt.binding.json"

umount -- "$data_mount"
swapoff -- "$swap_part"
# Keep the binding inode and parent permissions intact while making the rename
# of this particular file fail with EBUSY.
binding_file_mount=1
record bind-publish-failure fail with_terminal "$member" protect-binding-file "${command[@]}"
grep -F '初始化停止于: 更新选中磁盘的安装绑定' "$evidence/bind-publish-failure.out"
[[ $(fs_id UUID "$data_part") != "$new_uuid" ]]
cmp -- "$binding" "$evidence/rebuilt.binding.json"
umount -- "$binding"
binding_file_mount=0

record disconnected-after 0 with_terminal "$member" disconnect-after "${command[@]}"
wait_binding_change "$evidence/rebuilt.binding.json"
flock -w 10 /run/dotm/apply.lock true
record recovery-plan 0 as_member dotm plan --json
record recovery-apply 0 as_member dotm apply --json
[[ $(findmnt -n -M "$data_mount" -o FSTYPE,FSROOT) == 'btrfs /@store' ]]
cmp -- "$evidence/original.witness" <(fingerprint "$witness")

cp -- "$binding" "$evidence/final.binding.json"
cp -- "$fstab" "$evidence/final.fstab"
journalctl -u dotm.service --no-pager >"$evidence/daemon.log"
echo 'Local disk provision, binding update, and follow-up apply verified'
