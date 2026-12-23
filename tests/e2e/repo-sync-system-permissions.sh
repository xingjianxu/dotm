#!/usr/bin/env bash
set -euo pipefail

# Bubblewrap maps the caller to root and isolates the system workspace.
if ! command -v bwrap >/dev/null || ! bwrap --unshare-user --uid 0 --gid 0 --ro-bind / / -- /bin/sh -c :; then
    printf '%s\n' 'System repository permission regression requires a Bubblewrap user namespace.' >&2
    exit 77
fi

dotm_exe=$(realpath -- "$(command -v dotm)")
scratch=$(mktemp -d)
trap 'rm -rf -- "$scratch"' EXIT
export HOME=$scratch/home XDG_CONFIG_HOME=$scratch/config
export GIT_AUTHOR_NAME=dotm-test GIT_AUTHOR_EMAIL=test@example.invalid
export GIT_COMMITTER_NAME=$GIT_AUTHOR_NAME GIT_COMMITTER_EMAIL=$GIT_AUTHOR_EMAIL
export GIT_CONFIG_NOSYSTEM=1 GIT_CONFIG_GLOBAL=/dev/null LC_ALL=C

mkdir -p "$HOME" "$scratch/"{etc,run,source}
if [[ -L /run/current-system ]]; then
    ln -s "$(readlink -f /run/current-system)" "$scratch/run/current-system"
fi
nix_profiles=()
if [[ -d /etc/profiles ]]; then
    nix_profiles+=(--ro-bind /etc/profiles /etc/profiles)
fi
printf 'root:x:0:\ndotm:x:0:\n' >"$scratch/etc/group"
printf 'root:x:0:0:root:%s:/bin/sh\n' "$HOME" >"$scratch/etc/passwd"

git init -q --bare -b main "$scratch/upstream.git"
git -C "$scratch/source" init -q -b main
git -C "$scratch/source" remote add origin "$scratch/upstream.git"
mkdir "$scratch/source/hosts"
printf '# original configuration\n' >"$scratch/source/hosts/old.rb"
git -C "$scratch/source" add hosts
git -C "$scratch/source" commit -qm initial
git -C "$scratch/source" push -q origin main
client=$scratch/etc/dotm
git clone -q "$scratch/upstream.git" "$client"
mkdir "$client/.current"
printf 'local change\n' >"$client/local"
git -C "$client" add local
git -C "$client" commit -qm local

printf '# upstream configuration\n' >"$scratch/source/hosts/old.rb"
mkdir "$scratch/source/new-unit"
printf 'group-shared configuration\n' >"$scratch/source/new-unit/file"
git -C "$scratch/source" add hosts new-unit
git -C "$scratch/source" commit -qm upstream
git -C "$scratch/source" push -q origin main
cat >"$client/.git/hooks/pre-rebase" <<'HOOK'
#!/bin/sh
printf 'called\n' >.git/dotm-pre-rebase.called
exit 1
HOOK
chmod 0755 "$client/.git/hooks/pre-rebase"
chmod 0600 "$client/hosts/old.rb"
chmod 0700 "$client/hosts"
head_before=$(git -C "$client" rev-parse HEAD)
file_before=$(stat -c '%i:%a' "$client/hosts/old.rb")
dir_before=$(stat -c '%i:%a' "$client/hosts")
content_before=$(sha256sum "$client/hosts/old.rb")

run_system_pull() {
    bwrap --unshare-user --uid 0 --gid 0 --unshare-net \
        --ro-bind / / --proc /proc --dev /dev \
        --bind "$scratch/etc" /etc "${nix_profiles[@]}" \
        --bind "$scratch/run" /run --chdir /etc/dotm \
        -- "$dotm_exe" repo pull --rebase --json
}

code=0
run_system_pull >"$scratch/stdout" 2>"$scratch/stderr" || code=$?
if [[ $code != 1 ]] || ! test -f "$client/.git/dotm-pre-rebase.called"; then
    printf 'Expected the pre-rebase hook to refuse the pull with exit 1, got %s.\n' "$code" >&2
    cat "$scratch/stdout" "$scratch/stderr" >&2
    exit 1
fi
jq -e '.schema_version == 1 and .command == "repo_pull" and .exit_code == 1' "$scratch/stdout" >/dev/null
test "$(git -C "$client" rev-parse HEAD)" = "$head_before"
test "$(sha256sum "$client/hosts/old.rb")" = "$content_before"
file_after=$(stat -c '%i:%a' "$client/hosts/old.rb")
dir_after=$(stat -c '%i:%a' "$client/hosts")
if [[ $file_after != "$file_before" || $dir_after != "$dir_before" ]]; then
    printf 'Refused rebase changed inode or mode (file: %s -> %s; directory: %s -> %s).\n' \
        "$file_before" "$file_after" "$dir_before" "$dir_after" >&2
    exit 1
fi

rm "$client/.git/hooks/pre-rebase"
run_system_pull >"$scratch/retry.json"
jq -e '.schema_version == 1 and .updated and .exit_code == 0' "$scratch/retry.json" >/dev/null
git -C "$client" merge-base --is-ancestor origin/main HEAD
grep -Fxq '# upstream configuration' "$client/hosts/old.rb"
grep -Fxq 'group-shared configuration' "$client/new-unit/file"
test "$(stat -c '%i:%a' "$client/hosts")" = "$dir_before"
directory_mode=$(stat -c '%a' "$client/new-unit")
file_mode=$(stat -c '%a' "$client/new-unit/file")
(( (8#$directory_mode & 0070) == 0070 ))
(( (8#$file_mode & 0060) == 0060 ))

printf '%s\n' 'A refused rebase preserved existing permissions and the retry shared new paths.'
