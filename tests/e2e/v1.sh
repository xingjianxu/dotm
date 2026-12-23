#!/usr/bin/env bash
set -euo pipefail
umask 077

usage() {
    echo 'Usage: v1.sh <run-prefix: 1-9 characters> <Arch-package> <pre-packages-Arch-package> <product-commit> <paru-release-archive> [case...]' >&2
    exit 2
}
(( $# >= 5 )) || usage
prefix=$1
[[ $prefix =~ ^[a-z0-9][a-z0-9-]{0,8}$ ]] || usage
package=$(realpath -e -- "$2")
previous=$(realpath -e -- "$3")
root=$(cd -- "$(dirname -- "$0")/../.." && pwd)
product=$(git -C "$root" rev-parse --verify --end-of-options "$4^{commit}")
paru=$(realpath -e -- "$5")
shift 5
lab=$root/scripts/kvm/lab.sh
suite=$root/tests/e2e
network=${DOTM_V1_NETWORK_PREFIX:-10.215}
all_cases=(milestone environment systemd-env pam environment-withdrawal config socket ssh batch packages accounts systemd import keys sensitive withdrawal actions)
if (( $# == 0 )); then set -- "${all_cases[@]}"; fi

[[ -f $package && -f $previous && -f $paru ]]
git -C "$root" diff --exit-code "$product" -- Cargo.toml Cargo.lock src packaging
sha=$(sha256sum "$package" | cut -d ' ' -f1)
elf=$(tar --zstd -xOf "$package" usr/bin/dotm | sha256sum | cut -d ' ' -f1)
mkdir -p "/data/dotm/runs/$prefix-v1"

case_spec() {
    case "$1" in
        milestone)              echo 'milestone 4 dual' ;;
        environment)            echo 'environment 6 dual' ;;
        systemd-env)            echo 'systemd-env 7 dual' ;;
        environment-withdrawal) echo 'env-withdrawal 8 dual' ;;
        batch)                  echo 'batch 9 dual' ;;
        ssh)                    echo 'ssh 10 dual' ;;
        import)                 echo 'import 11 dual' ;;
        sensitive)              echo 'sensitive 12 dual' ;;
        systemd)                echo 'systemd 13 dual' ;;
        actions)                echo 'actions 14 dual' ;;
        withdrawal)             echo 'withdrawal 15 dual' ;;
        socket)                 echo 'socket 16 dual' ;;
        accounts)               echo 'accounts 17 solo' ;;
        config)                 echo 'config 18 dual' ;;
        keys)                   echo 'keys 19 dual' ;;
        pam)                    echo 'desktop 2 desktop' ;;
        packages)               echo 'packages 3 dual' ;;
        *) printf 'Unknown v1 case %s\n' "$1" >&2; return 2 ;;
    esac
}
remote() { ssh -T -F "$1/current/ssh_config" "${@:2}"; }

bring_up() {
    local id=$1 octet=$2 mode=$3
    local options=()
    case $mode in
        solo) options+=(--a-only) ;;
        desktop) options+=(--desktop b) ;;
    esac
    "$lab" up "$id" --subnet "$network.$octet.0/24" "${options[@]}"
    "$lab" test "$id"
}

dependencies() {
    local dir=$1 mode=$2
    remote "$dir" admin-a 'sudo -n pacman -S --noconfirm --needed sqlite python'
    if [[ $mode != solo ]]; then
        remote "$dir" admin-b 'sudo -n pacman -S --noconfirm --needed sqlite python'
    fi
}

install_dotm() {
    local dir=$1 mode=$2 role
    local roles=(a)
    if [[ $mode != solo ]]; then roles+=(b); fi
    for role in "${roles[@]}"; do
        remote "$dir" "admin-$role" "sudo -n bash -c 'set -e; if pacman -Q dotm; then exit 1; fi; test ! -e /var/lib/dotm/state/state.db; cat > /var/tmp/dotm-v1.pkg.tar.zst; read -r actual _ < <(sha256sum /var/tmp/dotm-v1.pkg.tar.zst); [[ \$actual == $sha ]]; pacman -U --noconfirm /var/tmp/dotm-v1.pkg.tar.zst'" < "$package"
    done
}

run_socket() {
    local dir=$1 frames label status
    # local-apply launches itself again after entering its private mount and UTS namespaces.
    for label in local-apply arch-socket; do
        remote "$dir" admin-a "cat > /var/tmp/dotm-v1-$label.sh; chmod 0755 /var/tmp/dotm-v1-$label.sh" < "$suite/$label.sh"
    done
    remote "$dir" admin-a 'sudo -n /var/tmp/dotm-v1-local-apply.sh /usr/bin/dotm'
    remote "$dir" admin-a 'sudo -n /var/tmp/dotm-v1-arch-socket.sh' | tee "$evidence/arch-socket.log"
    frames=$(sed -n 's/^TARGET_FRAMES=//p' "$evidence/arch-socket.log")
    [[ $frames =~ ^/var/tmp/dotm-arch-socket\.[A-Za-z0-9]+$ ]]
    remote "$dir" admin-b "sudo -n sha256sum /var/lib/dotm/state/state.db" > "$evidence/frame-before.sha"
    for label in truncated wrong-digest; do
        status=0
        remote "$dir" admin-a "cat '$frames/$label.frame'" | remote "$dir" b 'dotm __target --mode apply --json' > "$evidence/$label.json" 2> "$evidence/$label.err" || status=$?
        [[ $status == 4 ]]
        remote "$dir" admin-b 'sudo -n sha256sum /var/lib/dotm/state/state.db' > "$evidence/$label.sha"
        cmp "$evidence/frame-before.sha" "$evidence/$label.sha"
    done
    remote "$dir" admin-a "cat '$frames/valid.frame'" | remote "$dir" b 'dotm __target --mode apply --json' > "$evidence/valid.json"
    remote "$dir" admin-b 'sudo -n bash -s' > "$evidence/valid.sqlite" <<'GUEST'
set -euo pipefail
[[ $(cat /srv/home/alice/.dotm-issue7-target) == 'from the verified frame' ]]
sqlite3 /var/lib/dotm/state/state.db 'SELECT bundle_sha256 FROM last_success'
GUEST
    python3 - "$evidence/valid.json" "$evidence/valid.sqlite" <<'PY'
import json
import sys
from pathlib import Path
report = json.loads(Path(sys.argv[1]).read_text())
host, = report["hosts"]
assert host["host"] == "issue7" and host["bundle_sha256"] == Path(sys.argv[2]).read_text().strip(), host
PY
}

read_external_ruby() {
    remote "$1" a 'bash -s' <<'GUEST'
set -euo pipefail
work=$(mktemp -d /var/tmp/dotm-v1-ruby-read.XXXXXXXX)
cd "$work"
mkdir hosts
printf '%s\n' 'file "/var/tmp/dotm-v1-read", content: File.read("./value")' > hosts/lab.rb
for label in first second; do
    printf %s "$label" > value
    dotm build --json --host lab > "$label.json"
    archive=$(python3 -c 'import json,sys; print(json.load(sys.stdin)["hosts"][0]["path"])' < "$label.json")
    digest=$(sha256sum value | cut -d ' ' -f1)
    bsdtar -xOf "$archive" "blobs/$digest" | cmp - value
    cat "$label.json"
done
python3 - <<'PYTHON'
import json
from pathlib import Path

first, second = (json.loads(Path(label + ".json").read_text()) for label in ("first", "second"))
assert first["hosts"][0]["sha256"] != second["hosts"][0]["sha256"]
assert first["hosts"][0]["workspace_fingerprint"] != second["hosts"][0]["workspace_fingerprint"]
PYTHON
GUEST
}

run_case() {
    local name=$1 mode=$2 dir=$3
    case $name in
        milestone)
            bring_up "$prefix-hostname" 5 solo
            dependencies "/data/dotm/runs/$prefix-hostname" solo
            "$suite/milestone.sh" "${dir##*/}" "$prefix-hostname" "$package" "$product"
            read_external_ruby "/data/dotm/runs/$prefix-hostname" > "$evidence/ruby-file-read.jsonl"
            snapshot_role "/data/dotm/runs/$prefix-hostname" a > "$evidence/hostname-after"
            grep -Fx "$elf  /usr/bin/dotm" "$evidence/hostname-after"
            "$lab" collect "$prefix-hostname"
            ;;
        packages)
            sha256sum "$previous" "$paru" > "$evidence/comparison-inputs.sha256"
            tar --zstd -xOf "$paru" paru | remote "$dir" admin-a 'sudo -n install -m 0755 /dev/stdin /usr/bin/paru; paru --version'
            "$suite/packages.sh" "$dir" "$package" "$previous"
            ;;
        *)
            install_dotm "$dir" "$mode"
            case $name in
                accounts) remote "$dir" admin-a 'sudo -n bash -s' < "$suite/arch-accounts.sh" ;;
                socket) run_socket "$dir" ;;
                ssh) "$suite/ssh-apply.sh" "$dir" ;;
                config | keys) "$suite/v1-$name.sh" "$dir" ;;
                *) "$suite/$name.sh" "$dir" ;;
            esac
            ;;
    esac
}

snapshot_role() {
    local dir=$1 role=$2
    remote "$dir" "admin-$role" 'sudo -n bash -s' <<'GUEST'
set -euo pipefail
uname -r
pacman -Q dotm
sha256sum /usr/bin/dotm
db=/var/lib/dotm/state/state.db
if [[ ! -e $db ]]; then
    printf 'absent %s\n' "$db"
    exit 0
fi
for table in host_binding last_success apply_runs; do
    if [[ $(sqlite3 -readonly -batch "$db" "SELECT 1 FROM sqlite_master WHERE type='table' AND name='$table'") != 1 ]]; then
        printf 'absent table %s\n' "$table"
        continue
    fi
    printf '%s\n' "$table"
    case $table in
        host_binding) sqlite3 -readonly -batch "$db" 'SELECT host FROM host_binding' ;;
        last_success) sqlite3 -readonly -batch "$db" 'SELECT * FROM last_success' ;;
        apply_runs) sqlite3 -readonly -batch "$db" 'SELECT status,count(*) FROM apply_runs GROUP BY status' ;;
    esac
done
GUEST
}

status=0
for name in "$@"; do
    spec=$(case_spec "$name")
    read -r suffix octet mode <<< "$spec"
    id=$prefix-$suffix
    dir=/data/dotm/runs/$id
    evidence=$(mktemp -d "/data/dotm/runs/$prefix-v1/$name.XXXXXXXX")
    printf '%s\t%s\n' "$name" "$evidence"
    printf '%s\n' "$product" > "$evidence/product.git"
    git -C "$root" rev-parse "$product^{tree}" > "$evidence/product.tree"
    sha256sum "$package" > "$evidence/package.sha256"
    printf '%q ' "$name" "$id" "$network.$octet.0/24" "$package" "$product" "$previous" "$paru" > "$evidence/case.args"
    printf '\n' >> "$evidence/case.args"
    git -C "$root" status --porcelain > "$evidence/git.before"
    set +e
    (
        set -e
        bring_up "$id" "$octet" "$mode"
        dependencies "$dir" "$mode"
        run_case "$name" "$mode" "$dir"
        snapshot_role "$dir" a > "$evidence/a-after"
        grep -Fx "$elf  /usr/bin/dotm" "$evidence/a-after"
        if [[ $mode != solo ]]; then
            snapshot_role "$dir" b > "$evidence/b-after"
            grep -Fx "$elf  /usr/bin/dotm" "$evidence/b-after"
            remote "$dir" admin-b 'sudo -n bash -s' <<'GUEST'
! command -v ruby && ! command -v git && ! findmnt -rn -t 9p,virtiofs &&
    test -z "$(find /home /srv/home /var/tmp -type d -name .git -print -quit)"
GUEST
        fi
        "$lab" collect "$id"
        git -C "$root" status --porcelain > "$evidence/git.after"
        cmp "$evidence/git.before" "$evidence/git.after"
    ) > "$evidence/run.log" 2>&1
    rc=$?
    set -e
    printf '%s\n' "$rc" > "$evidence/exit"
    if (( rc != 0 )); then
        tail -25 "$evidence/run.log" >&2
        status=1
    fi
done
exit "$status"
