# shellcheck shell=bash

prepare_repository() {
    local source=$1
    export GIT_CONFIG_NOSYSTEM=1 GIT_CONFIG_GLOBAL=/dev/null
    export GIT_AUTHOR_NAME='Installer acceptance' GIT_AUTHOR_EMAIL=installer@example.test
    export GIT_COMMITTER_NAME=$GIT_AUTHOR_NAME GIT_COMMITTER_EMAIL=$GIT_AUTHOR_EMAIL
    git -C "$source" init --quiet --initial-branch=main
    printf '%s\n' ignored.local /.current/ > "$source/.gitignore"
    printf '%s\n' original > "$source/tracked"
    printf '%s\n' '#!/bin/sh' 'exit 0' > "$source/run"
    chmod 0755 "$source/run"
    ln -s tracked "$source/tracked-link"
    git -C "$source" add .
    git -C "$source" commit --quiet -m initial
    git -C "$source" tag -a -m release v1
    git -C "$source" branch maintenance
    printf '%s\n' second > "$source/tracked"
    git -C "$source" commit --quiet -am second
    git -C "$source" remote add origin https://example.test/repo.git
    git -C "$source" remote set-url --push origin ssh://example.test/publish.git
    git -C "$source" config --add remote.origin.fetch '+refs/tags/*:refs/tags/*'
    git -C "$source" config remote.origin.push refs/heads/main:refs/heads/publish
    git -C "$source" config branch.main.remote origin
    git -C "$source" config branch.main.merge refs/heads/main
    git -C "$source" remote add backup https://example.test/backup.git
    git -C "$source" config credential.helper acceptance-only-helper
    git -C "$source" config core.hooksPath /build-host/hooks
    printf '%s\n' '#!/bin/sh' 'exit 0' > "$source/.git/hooks/pre-commit"
}

dirty_repository() {
    local source=$1
    printf '%s\n' staged > "$source/tracked"
    git -C "$source" add tracked
    printf '%s\n' unstaged > "$source/tracked"
    printf '%s\n' untracked > "$source/untracked"
    printf '%s\n' ignored > "$source/ignored.local"
    mkdir -p -- "$source/.current"
    printf '%s\n' 'builder-only state' > "$source/.current/builder-marker"
}

check_repository() (
    local repo=$1 head=$2 status
    cd /
    pacman -Q git
    [[ -d $repo/.git && ! -L $repo && ! -L $repo/.git ]]
    [[ $(stat -c '%U:%G %a' "$repo") == 'root:dotm 751' ]]
    [[ $(stat -c '%U:%G %a' "$repo/hosts") == 'root:dotm 750' ]]
    [[ -d $repo/.current && ! -L $repo/.current ]]
    [[ $(stat -c '%U:%G %a' "$repo/.current") == 'root:root 755' ]]
    [[ ! -e $repo/.current/builder-marker ]]
    [[ $(stat -c '%U:%G %a' "$repo/tracked") == 'root:dotm 640' ]]
    [[ $(stat -c '%U:%G %a' "$repo/run") == 'root:dotm 750' ]]
    [[ $(stat -c '%U:%G' "$repo/tracked-link") == 'root:dotm' ]]
    [[ $(readlink -- "$repo/tracked-link") == tracked ]]
    [[ $(< "$repo/tracked") == unstaged && $(< "$repo/untracked") == untracked ]]
    [[ ! -e $repo/ignored.local && ! -e $repo/.git/hooks/pre-commit &&
       ! -e $repo/.git/objects/info/alternates && ! -e $repo/.git/worktrees ]]
    [[ -z $(git -C "$repo" config --local --get credential.helper || :) ]]
    [[ -z $(git -C "$repo" config --local --get core.hooksPath || :) ]]
    [[ $(git -C "$repo" config --local --get-all remote.origin.fetch) == \
       $'+refs/heads/*:refs/remotes/origin/*\n+refs/tags/*:refs/tags/*' ]]
    [[ $(git -C "$repo" config --local --get remote.origin.push) == refs/heads/main:refs/heads/publish ]]
    [[ $(git -C "$repo" config --local --get branch.main.remote) == origin ]]
    [[ $(git -C "$repo" config --local --get branch.main.merge) == refs/heads/main ]]
    [[ $(git -C "$repo" remote get-url origin) == https://example.test/repo.git ]]
    [[ $(git -C "$repo" remote get-url --push origin) == ssh://example.test/publish.git ]]
    [[ $(git -C "$repo" remote get-url backup) == https://example.test/backup.git ]]
    [[ $(git -C "$repo" rev-parse --abbrev-ref HEAD) == "$head" ]]
    [[ $(git -C "$repo" log main -2 --format=%s) == $'second\ninitial' ]]
    [[ $(git -C "$repo" rev-parse maintenance) == "$(git -C "$repo" rev-parse 'v1^{commit}')" ]]
    [[ $(git -C "$repo" show :tracked) == staged ]]
    [[ $(git -C "$repo" status --porcelain=v1 --untracked-files=all) == $'MM tracked\n?? untracked' ]]
    git -C "$repo" fsck --full
    git --no-pager -C "$repo" log --all --oneline --decorate
    git -C "$repo" remote -v
    status=$(sudo -n git -C "$repo" status --porcelain=v1 --untracked-files=all)
    [[ $status == $'MM tracked\n?? untracked' ]]
)
