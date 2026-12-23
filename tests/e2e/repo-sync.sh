#!/usr/bin/env bash
set -euo pipefail

scratch=$(mktemp -d)
trap 'rm -rf -- "$scratch"' EXIT
export HOME=$scratch/home XDG_CONFIG_HOME=$scratch/config XDG_CACHE_HOME=$scratch/cache
export GIT_AUTHOR_NAME=dotm-test GIT_AUTHOR_EMAIL=test@example.invalid
export GIT_COMMITTER_NAME=$GIT_AUTHOR_NAME GIT_COMMITTER_EMAIL=$GIT_AUTHOR_EMAIL
export GIT_CONFIG_NOSYSTEM=1 GIT_CONFIG_GLOBAL=/dev/null LC_ALL=C

step() {
    local expected=$1 name=$2 actual=0
    shift 2
    "$@" >"$scratch/$name.json" 2>"$scratch/$name.stderr" || actual=$?
    if [[ $actual != "$expected" ]]; then
        printf '%s: expected exit %s, got %s\n' "$name" "$expected" "$actual" >&2
        cat "$scratch/$name.json" "$scratch/$name.stderr" >&2
        return 1
    fi
    jq -e '.schema_version == 1' "$scratch/$name.json" >/dev/null
}

git init -q --bare -b main "$scratch/remote.git"
git clone -q "$scratch/remote.git" "$scratch/source"
git -C "$scratch/source" switch -q -c main
mkdir "$scratch/source/hosts"
printf '/.current/\n' >"$scratch/source/.gitignore"
printf '# initial configuration\n' >"$scratch/source/hosts/lab.rb"
git -C "$scratch/source" add .
git -C "$scratch/source" commit -qm initial
git -C "$scratch/source" push -q -u origin main
git -C "$scratch/source" branch deploy
git -C "$scratch/source" push -q origin deploy
git clone -q "$scratch/remote.git" "$scratch/client"
cd "$scratch/client"
git branch -q --set-upstream-to=origin/deploy

git -C "$scratch/source" switch -q deploy
printf '# deployed configuration\n' >"$scratch/source/hosts/lab.rb"
git -C "$scratch/source" commit -qam deployed
git -C "$scratch/source" push -q origin deploy
remote_head=$(git -C "$scratch/source" rev-parse HEAD)
git -C "$scratch/source" switch -q main
printf 'Do not integrate this branch.\n' >"$scratch/source/only-main"
git -C "$scratch/source" add only-main
git -C "$scratch/source" commit -qm unrelated
git -C "$scratch/source" push -q origin main

mkdir .current
printf 'local metadata\n' >.current/local
printf 'dirty\n' >local-dirty
index_before=$(sha256sum .git/index)
head_before=$(git rev-parse HEAD)
step 0 dirty-status dotm repo status --json
test "$(sha256sum .git/index)" = "$index_before"
test "$(git rev-parse origin/deploy)" = "$head_before"
grep -Fq 'local-dirty' "$scratch/dirty-status.json"
if grep -Fq '.current/local' "$scratch/dirty-status.json"; then
    printf '%s\n' 'Repository status exposed local deployment metadata.' >&2
    exit 1
fi
step 4 dirty-pull dotm repo pull --json
rm local-dirty
# Only the marker and file name may appear once a suspicious value is found.
printf 'AGE-SECRET-KEY-1%s\n' "$(printf 'A%.0s' {1..80})" >suspicious
step 0 suspicious dotm repo status --json
jq -e '(.warnings | length) > 0' "$scratch/suspicious.json" >/dev/null
if grep -Fq 'AGE-SECRET-KEY-1AAAA' "$scratch/suspicious.json" "$scratch/suspicious.stderr"; then
    printf '%s\n' 'Repository status exposed the synthetic key value.' >&2
    exit 1
fi
rm suspicious

step 0 fetched-status dotm repo status --fetch --json
jq -e 'any(.. | objects; .ahead == 0 and .behind == 1)' "$scratch/fetched-status.json" >/dev/null
test "$(git rev-parse origin/deploy)" = "$remote_head"
test "$(sha256sum .git/index)" = "$index_before"
step 0 preview dotm repo pull --dry-run --json
test "$(git rev-parse HEAD)" = "$head_before"
test "$(sha256sum .git/index)" = "$index_before"
grep -Fxq '# initial configuration' hosts/lab.rb
test ! -e only-main
git config branch.main.mergeOptions '--squash --no-commit'
step 0 fast-forward dotm repo pull --json
test "$(git rev-parse HEAD)" = "$remote_head"
git diff --cached --quiet
test "$(git config branch.main.mergeOptions)" = '--squash --no-commit'
git config --unset branch.main.mergeOptions
grep -Fxq '# deployed configuration' hosts/lab.rb
grep -Fxq 'local metadata' .current/local
test ! -e only-main

printf 'local commit\n' >local-commit
git add local-commit
git commit -qm local
head_before=$(git rev-parse HEAD)
step 0 ahead-only dotm repo pull --json
test "$(git rev-parse HEAD)" = "$head_before"
git -C "$scratch/source" switch -q deploy
printf 'other writer\n' >"$scratch/source/concurrent"
git -C "$scratch/source" add concurrent
git -C "$scratch/source" commit -qm concurrent
git -C "$scratch/source" push -q origin deploy
step 4 diverged dotm repo pull --json
test "$(git rev-parse HEAD)" = "$head_before"
test ! -e concurrent

# Git normally permits a rebase to overwrite an ignored file. Preserve it.
printf '/concurrent\n' >>.git/info/exclude
printf 'ignored local value\n' >concurrent
index_before=$(sha256sum .git/index)
step 4 ignored-overlap dotm repo pull --rebase --json
test "$(git rev-parse HEAD)" = "$head_before"
test "$(sha256sum .git/index)" = "$index_before"
grep -Fxq 'ignored local value' concurrent
rm concurrent

step 0 rebase dotm repo pull --rebase --json
git merge-base --is-ancestor origin/deploy HEAD
test "$(git rev-list --count origin/deploy..HEAD)" = 1
test -f local-commit
test -f concurrent
test ! -e only-main

# An upstream commit may not add this path even when it is ignored locally.
mkdir "$scratch/source/.current"
printf 'tracked fixture\n' >"$scratch/source/.current/unwanted"
git -C "$scratch/source" add -f .current/unwanted
git -C "$scratch/source" commit -qm unsafe
git -C "$scratch/source" push -q origin deploy
head_before=$(git rev-parse HEAD)
step 4 incoming-current dotm repo pull --rebase --json
test "$(git rev-parse HEAD)" = "$head_before"
test ! -e .current/unwanted
git add -f .current/local
step 4 tracked-current dotm repo pull --json
git reset -q HEAD -- .current/local
git branch -q --unset-upstream
step 4 no-upstream dotm repo pull --json
git switch -q --detach
step 0 detached-status dotm repo status --json
step 4 detached-pull dotm repo pull --json

# A clean worktree copy does not remove the secret from the staged blob.
printf 'AGE-SECRET-KEY-1%s\n' "$(printf 'A%.0s' {1..80})" >staged-suspicious
git add staged-suspicious
printf 'clean worktree version\n' >staged-suspicious
index_before=$(sha256sum .git/index)
step 0 staged-suspicious dotm repo status --json
jq -e '
    (.warnings | length) > 0 and .plaintext_age_secret_paths == ["staged-suspicious"]
' "$scratch/staged-suspicious.json" >/dev/null
test "$(sha256sum .git/index)" = "$index_before"
if grep -Fq 'AGE-SECRET-KEY-1AAAA' "$scratch/staged-suspicious.json" "$scratch/staged-suspicious.stderr"; then
    printf '%s\n' 'Repository status exposed the staged synthetic key value.' >&2
    exit 1
fi

dotm r st --js >"$scratch/abbreviated.json"
jq -e '.schema_version == 1' "$scratch/abbreviated.json" >/dev/null
(
    non_utf8=$scratch/$'workspace-\xff'
    displayed=$scratch/$'workspace-\xef\xbf\xbd'
    git clone -q "$scratch/remote.git" "$non_utf8"
    cd "$non_utf8"
    step 0 non-utf8-status dotm repo status --json
    jq -e --arg workspace "$displayed" '.workspace == $workspace' "$scratch/non-utf8-status.json" >/dev/null
    git -C "$scratch/source" switch -q main
    printf 'new deployment from main\n' >"$scratch/source/hosts/lab.rb"
    git -C "$scratch/source" commit -qam "update main"
    git -C "$scratch/source" push -q origin main
    step 0 non-utf8-pull dotm repo pull --json
    jq -e --arg workspace "$displayed" '
        .workspace == $workspace and .updated
    ' "$scratch/non-utf8-pull.json" >/dev/null
    grep -Fxq 'new deployment from main' hosts/lab.rb
)

printf '%s\n' 'Repository synchronization checks passed.'
