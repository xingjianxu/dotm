# shellcheck shell=bash

# Called after the installer has verified the target mount and installed all packages.
install_apply() (
    set -o pipefail
    if [[ $# != 4 || $EUID != 0 || $1 != /* || ! $2 =~ ^[0-9a-f]{32}$ || ! $4 =~ ^[0-9a-f]{64}$ ]]; then
        printf '%s\n' 'install_apply 需要 root 权限、目标根绝对路径、安装 ID、配置包文件及其 SHA-256' >&2
        exit 2
    fi
    local root=$1 install_id=$2 bundle=$3 digest=$4 size dir
    root=$(realpath -e -- "$root") || exit
    if [[ $root -ef / ]] || ! mountpoint -q -- "$root" || [[ ! -x $root/usr/bin/dotm ]]; then
        printf '%s\n' 'install_apply 需要已挂载且不同于 LiveCD 根目录、并已安装 dotm 的目标根' >&2
        exit 1
    fi
    for dir in proc run dev sys; do
        if [[ ! -d $root/$dir || -L $root/$dir ]]; then
            printf 'install_apply 要求目标根中存在真实的 /%s 目录\n' "$dir" >&2
            exit 1
        fi
    done
    if [[ ! -f $bundle ]]; then
        printf '%s\n' 'install_apply 需要普通文件形式的配置包' >&2
        exit 1
    fi
    size=$(stat -Lc %s -- "$bundle") || exit
    {
        printf '{"frame_version":1,"expect_sha256":"%s","bundle_size":%s,"delete_decisions":[],"install_id":"%s"}\n' \
            "$digest" "$size" "$install_id"
        cat -- "$bundle"
    } | unshare --mount --pid --fork --kill-child --propagation private -- bash -ec '
        root=$1
        mount -t proc -o ro,nosuid,nodev,noexec proc "$root/proc"
        # Capture block identities before the chroot masks /dev. Match each UUID
        # to the same kernel mount ID when applying directories inside the chroot.
        mount -t tmpfs -o ro,mode=0555,nosuid,nodev,noexec tmpfs "$root/sys"
        mount -t tmpfs -o mode=0755,nosuid,nodev tmpfs "$root/run"
        (
            umask 077
            LC_ALL=C findmnt --kernel --list --json --submounts --mountpoint "$root" \
                --output TARGET,UUID,FSTYPE,FSROOT,ID > "$root/run/dotm-install-mounts.json"
        )
        mount -t tmpfs -o mode=0755,nosuid,noexec tmpfs "$root/dev"
        mknod -m 666 "$root/dev/null" c 1 3
        mknod -m 666 "$root/dev/zero" c 1 5
        mknod -m 666 "$root/dev/random" c 1 8
        mknod -m 666 "$root/dev/urandom" c 1 9
        ln -s /proc/self/fd "$root/dev/fd"
        # Keep this PID namespace init outside the chroot so the receiver can
        # verify both its root and its network namespace against that of PID 1.
        unshare --net --uts -- chroot "$root" /usr/bin/env -i \
            PATH=/usr/bin HOME=/root LANG=C.UTF-8 DOTM_INSTALL_CONTEXT=1 \
            /usr/bin/dotm __install-apply --bundle - --json
    ' bash "$root"
)
