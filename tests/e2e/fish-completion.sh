#!/usr/bin/env bash
set -euo pipefail

# With no argument, exercise Fish's normal loading of the installed completion.
# With a directory, load only that project's completion in an isolated Fish.
[[ $# -le 1 ]] || { echo "Usage: $0 [completion-directory]" >&2; exit 2; }
completion_dir=
if [[ $# == 1 ]]; then
    completion_dir=$(realpath -m -- "$1")
fi

scratch=$(mktemp -d)
trap 'rm -rf -- "$scratch"' EXIT
export XDG_CONFIG_HOME=$scratch/config XDG_DATA_HOME=$scratch/data XDG_CACHE_HOME=$scratch/cache
export DOTM_COMPLETION_SENTINEL=$scratch/evaluated
unset DOTM_WORKSPACE
mkdir -p "$XDG_CONFIG_HOME/dotm"
workspace=$scratch/workspace
fallback=$scratch/fallback
export DOTM_COMPLETION_WORKSPACE=$workspace
mkdir -p "$workspace"/{credentials/nested,hosts/{lab-nested,conflict,assets},features/{editor,assets},modules/{git,team/editor},subdir} \
    "$workspace/lab:dir" "$fallback/hosts" "$scratch/outside"
cat > "$workspace/hosts/lab.rb" <<'RUBY'
File.write(ENV.fetch("DOTM_COMPLETION_SENTINEL"), "evaluated")
RUBY
touch "$workspace/hosts/lab-nested/host.rb" "$workspace/hosts/lab spaced.rb" \
    "$workspace/hosts/conflict.rb" "$workspace/hosts/conflict/host.rb" \
    "$workspace/features/editor/feature.rb" "$workspace/features/desktop.rb" \
    "$workspace/modules/git/module.rb" "$workspace/modules/ssh.rb" "$workspace/modules/team/editor/module.rb" \
    "$workspace/lab:config" "$workspace/import-source" "$workspace/import-target.rb" "$workspace/identity.age" "$workspace/package.dotm" \
    "$workspace/credentials/nested/token.age" "$workspace/credentials/nested/plain.txt" \
    "$workspace/with space.age" "$workspace/literal*star.age" "$workspace/-" \
    "$workspace/"$'two\nsegments.age' "$workspace/"$'with\ttab.age' \
    "$fallback/hosts/other.rb" "$workspace/-escaped-path" \
    "$workspace/hosts/-dash.rb" "$workspace/features/-tools.rb"
ln -s lab.rb "$workspace/hosts/lab-link.rb"
ln -s absent.rb "$workspace/hosts/broken.rb"

fish_options=()
if [[ -n $completion_dir ]]; then
    fish_options+=(--no-config)
fi

complete_at() {
    local line=$1 output
    if ! output=$(fish "${fish_options[@]}" -c '
        if test -n "$argv[1]"
            set -g fish_complete_path "$argv[1]"
        end
        complete -c printf -l fixture-option
        set -g DOTM_COMPLETION_MULTIPLE_DIRS "$DOTM_COMPLETION_WORKSPACE" /
        complete -C "$argv[2]"
    ' -- "$completion_dir" "$line" 2>"$scratch/stderr") || [[ -s $scratch/stderr ]]; then
        cat "$scratch/stderr" >&2
        return 1
    fi
    printf '%s\n' "$output" | cut -f 1
}

expect_candidates() {
    local line=$1 expected actual
    shift
    expected=$(printf '%s\n' "$@" | LC_ALL=C sort)
    actual=$(complete_at "$line" | LC_ALL=C sort)
    if [[ $line == *' --' && $line != 'dotm --' ]]; then
        for option in --color --icons --workspace; do
            if ! grep -Fxq -- "$option" <<<"$expected"; then
                actual=$(grep -Fxv -- "$option" <<<"$actual" || true)
            fi
        done
    fi
    if [[ $actual != "$expected" ]]; then
        printf 'Fish candidates for %q\nExpected:\n%s\nReceived:\n%s\n' "$line" "$expected" "$actual" >&2
        return 1
    fi
}

require_candidate() {
    local line=$1 candidate=$2 actual
    actual=$(complete_at "$line")
    if ! grep -Fxq -- "$candidate" <<<"$actual"; then
        printf 'Missing candidate %q for %q\n%s\n' "$candidate" "$line" "$actual" >&2
        return 1
    fi
}

reject_candidate() {
    local line=$1 candidate=$2 actual
    actual=$(complete_at "$line")
    if grep -Fxq -- "$candidate" <<<"$actual"; then
        printf 'Unexpected candidate %q for %q\n%s\n' "$candidate" "$line" "$actual" >&2
        return 1
    fi
}

cd "$workspace"
expect_candidates 'dotm ' apply build builtin check config disk doctor env import init installer networks plan ports repo secret status sync update
expect_candidates 'dotm u' update
expect_candidates 'dotm update --h' --help
expect_candidates 'dotm up --h' --help
expect_candidates 'dotm --' --color --help --icons --version --workspace
expect_candidates 'dotm p' plan ports
expect_candidates 'dotm p --'
expect_candidates 'dotm pl --' --all --bundle --color --help --host --icons --json --verbose
expect_candidates 'dotm pl --h' --help --host
reject_candidate 'dotm pl --h ' lab
expect_candidates 'dotm po ' get
expect_candidates 'dotm po g --' --help --host --json
expect_candidates 'dotm po g --ho la' lab lab-link lab-nested 'lab spaced'
expect_candidates 'dotm po g --ho=la' --ho=lab --ho=lab-link --ho=lab-nested '--ho=lab spaced'
expect_candidates 'dotm po g sshd --ho=lab --' --json
expect_candidates 'dotm pl --co au' auto
expect_candidates 'dotm pl --co=au' --co=auto
expect_candidates 'dotm ins bu --'
expect_candidates 'dotm ins sc --' --help --host --identity --mirror --no-identities --offline --output
expect_candidates 'dotm build --' --all --color --help --host --icons --json
expect_candidates 'dotm disk ' prepare-packages provision script
expect_candidates 'dotm disk --' --help
expect_candidates 'dotm disk script --' --arch-packages --help --host --output
expect_candidates 'dotm disk script --host lab --' --arch-packages --output
expect_candidates 'dotm disk script --arch-packages --host --' --host --output
expect_candidates 'dotm disk script --host=la' --host=lab --host=lab-link --host=lab-nested '--host=lab spaced'
expect_candidates 'dotm disk script --host ' -dash lab lab-link lab-nested 'lab spaced'
expect_candidates 'dotm disk script --arch-packages la' lab:dir/
expect_candidates 'dotm disk script --output lab:con' lab:config
expect_candidates 'dotm disk script --host lab --ou' --output
expect_candidates 'dotm disk script --host lab --output lab:con' lab:config
expect_candidates 'dotm disk script --host lab --output lab:config --' --arch-packages
expect_candidates 'dotm disk prepare-packages --' --arch-root --help --output
expect_candidates 'dotm disk prepare-packages --arch-root lab:dir --' --output
expect_candidates 'dotm disk prepare-packages --arch-root la' lab:dir/
expect_candidates 'dotm disk prepare-packages --output la' lab:dir/
expect_candidates 'dotm disk provision --' --device --help --host --dry-run
expect_candidates 'dotm disk provision archive --host ' -dash lab lab-link lab-nested 'lab spaced'
expect_candidates 'dotm disk provision archive --host lab --device archive=/dev/vdb --' --dry-run
expect_candidates 'dotm disk provision archive --device --'
expect_candidates 'dotm disk provision archive --host lab --dry-run --' --device
expect_candidates 'dotm installer ' image script
expect_candidates 'dotm installer image ' build write
expect_candidates 'dotm installer --' --help
expect_candidates 'dotm installer script --' --help --host --identity --mirror --no-identities --offline --output
expect_candidates 'dotm installer image build --' --help --host --identity --mirror --no-identities --output
expect_candidates 'dotm install generate --'
expect_candidates 'dotm installer build --'
expect_candidates 'dotm installer build-image --'
expect_candidates 'dotm installer write-image --'
expect_candidates 'dotm installer generate --'
expect_candidates 'dotm installer script --host ' lab lab-link lab-nested
expect_candidates 'dotm installer script --host -d'
expect_candidates 'dotm installer script --host lab --' --identity --mirror --no-identities --offline --output
require_candidate 'dotm installer script -i iden' identity.age
require_candidate 'dotm installer image build -i iden' identity.age
require_candidate 'dotm disk script -o lab:con' lab:config
require_candidate 'dotm installer script -o lab:con' lab:config
reject_candidate 'dotm installer script --identity identity.age --' --no-identities
reject_candidate 'dotm installer script --no-identities --' --identity
reject_candidate 'dotm installer script --mirror https://mirrors.tuna.tsinghua.edu.cn/archlinux --' --mirror
expect_candidates 'dotm installer script --host lab --output lab:con' lab:config
expect_candidates 'dotm installer script --host lab --offline --mirror https://mirrors.tuna.tsinghua.edu.cn/archlinux --no-identities --output lab:config --'
expect_candidates 'dotm installer image build -H ' lab lab-link lab-nested
expect_candidates 'dotm installer image build --host lab --' --identity --mirror --no-identities --output
reject_candidate 'dotm installer image build --identity identity.age --' --no-identities
reject_candidate 'dotm installer image build --no-identities --' --identity
reject_candidate 'dotm installer image build --mirror https://mirrors.tuna.tsinghua.edu.cn/archlinux --' --mirror
expect_candidates 'dotm installer image build --host lab --mirror https://mirrors.tuna.tsinghua.edu.cn/archlinux --no-identities --output lab:config --'
expect_candidates 'dotm installer image write --' --compression --device --help --dry-run --ssh --yes
require_candidate 'dotm installer image write lab:con' lab:config
expect_candidates 'dotm installer image write --compression ' none openssh zstd
expect_candidates 'dotm installer image write --ssh '
expect_candidates 'dotm installer image write --device '
expect_candidates 'dotm installer image write lab:config --ssh rescue --device /dev/vda --compression openssh --dry-run --'
reject_candidate 'dotm installer image write --yes --' --dry-run
for command in plan apply 'sync diff' 'sync pull' import; do
    reject_candidate "dotm $command --" --sudo
done
expect_candidates 'dotm plan --' --all --bundle --color --help --host --icons --json --verbose
expect_candidates 'dotm st --' --all --color --help --history --host --icons --json --no-workspace --verbose
expect_candidates 'dotm status --history 2 --' --all --color --host --icons --json --no-workspace --verbose
require_candidate 'dotm status --history --' --verbose
expect_candidates 'dotm status --host lab --host ' lab lab-link lab-nested
expect_candidates 'dotm do --' --all --color --help --host --icons --json --strict
expect_candidates 'dotm doctor --host=la' --host=lab --host=lab-link --host=lab-nested
reject_candidate 'dotm doctor --strict --' --strict
expect_candidates 'dotm sync ' diff pull
require_candidate 'dotm sync --' --json
expect_candidates 'dotm sync diff --' --help --host --json
expect_candidates 'dotm sync pull --' --allow-shared --delete --dry-run --help --host --json --secret
for command in diff pull; do
    expect_candidates "dotm sync $command --host " lab lab-link lab-nested
    expect_candidates "dotm sync $command --host -d"
    expect_candidates "dotm sync $command --host=la" --host=lab --host=lab-link --host=lab-nested
    reject_candidate "dotm sync $command --host lab --" --host
    reject_candidate "dotm sync $command --json --" --json
    reject_candidate "dotm sync $command import-s" import-source
    reject_candidate "dotm sync $command -- import-s" import-source
    require_candidate "dotm sync $command $workspace/import-s" "$workspace/import-source"
    reject_candidate "dotm sync $command --host lab $workspace/import-s" "$workspace/import-source"
done
expect_candidates 'dotm sync pull --dry-run --delete --allow-shared --secret --' --host --json
expect_candidates 'dotm networks ' get
reject_candidate 'dotm networks --host lab ' get
reject_candidate 'dotm networks --all ' get
reject_candidate 'dotm networks --explain ' get
reject_candidate 'dotm networks --json ' get
expect_candidates 'dotm networks --' --all --color --explain --help --host --json
expect_candidates 'dotm networks get --' --help --host --json
expect_candidates 'dotm networks get lan.interface --' --host --json
expect_candidates 'dotm networks get --host lab --' --json
expect_candidates 'dotm networks get --json --' --host
reject_candidate 'dotm networks get --' --all
expect_candidates 'dotm ports ' get
reject_candidate 'dotm ports --host lab ' get
expect_candidates 'dotm ports --' --all --color --help --host --json
expect_candidates 'dotm ports --json --' --all --color --host
expect_candidates 'dotm ports --host get --' --color --host --json
expect_candidates 'dotm ports get --' --help --host --json
expect_candidates 'dotm ports get sshd --' --host --json
expect_candidates 'dotm ports get --host lab --' --json
expect_candidates 'dotm ports get --json --' --host
expect_candidates 'dotm ports get --host --json --' --json
expect_candidates 'dotm ports get --host lab --json --'
expect_candidates 'dotm apply --host lab --' --bundle --color --confirm --host --icons --json --no-confirm --remount --verbose
reject_candidate 'dotm plan --' --confirm
reject_candidate 'dotm plan --' --remount
expect_candidates 'dotm apply --remount ' always never
expect_candidates 'dotm apply --remount=al' --remount=always
reject_candidate 'dotm apply --remount always --' --remount
reject_candidate 'dotm apply --confirm --' --no-confirm
reject_candidate 'dotm apply --confirm --' --json
reject_candidate 'dotm apply --json --' --confirm
require_candidate 'dotm apply --json --' --no-confirm
require_candidate 'dotm apply --json --' --remount
reject_candidate 'dotm __' __target
for command in build plan apply ports; do
    expect_candidates "dotm $command --color " always auto never
    expect_candidates "dotm $command --color=au" --color=auto
    reject_candidate "dotm $command --color auto --" --color
done
for command in plan apply build check doctor status; do
    expect_candidates "dotm $command --icons " ascii auto emoji never unicode
    expect_candidates "dotm $command --icons=em" --icons=emoji
    reject_candidate "dotm $command --icons emoji --" --icons
done
expect_candidates 'dotm pl --ic un' unicode
expect_candidates 'dotm pl --ic=as' --ic=ascii
reject_candidate 'dotm plan --icons=emoji --' --icons
reject_candidate 'dotm build --json --' --json
reject_candidate 'dotm apply --verbose --' --verbose
require_candidate 'dotm plan --json --' --verbose
require_candidate 'dotm plan --bundle demo.tar.zst --' --strict-bundle
reject_candidate 'dotm apply --bundle demo.tar.zst --strict-bundle --' --strict-bundle
reject_candidate 'dotm apply --strict-bundle --bundle ' -
expect_candidates 'dotm plan --host --'
expect_candidates 'dotm b' build builtin
expect_candidates 'dotm b --host=la'
expect_candidates 'dotm buil --host=la'
expect_candidates 'dotm build --host=la' --host=lab --host=lab-link --host=lab-nested '--host=lab spaced'
expect_candidates 'dotm ports --host=la' --host=lab --host=lab-link --host=lab-nested '--host=lab spaced'
expect_candidates 'dotm ports get --host=la' --host=lab --host=lab-link --host=lab-nested '--host=lab spaced'
expect_candidates 'dotm check --' --all --build --color --help --host --icons --json --strict
expect_candidates 'dotm ch --ho la' lab lab-link lab-nested 'lab spaced'
require_candidate 'dotm check --host lab --host -d' -dash
reject_candidate 'dotm check --host ' broken
expect_candidates 'dotm check --strict --color=au' --color=auto
reject_candidate 'dotm check --json --' --json
expect_candidates 'dotm import --user=root' --user=root
expect_candidates 'dotm secret decrypt --identity=iden' --identity=identity.age
expect_candidates 'dotm secret decrypt -iiden' -iidentity.age
expect_candidates 'dotm secret decrypt -i=iden' -i=identity.age
expect_candidates 'dotm builtin ' info list
expect_candidates 'dotm builtin list --' --color --filter --help --json --kind --scope
expect_candidates 'dotm builtin list --kind ' all feature module
expect_candidates 'dotm builtin list --scope ' system user
expect_candidates 'dotm builtin info --' --color --help --json --kind
expect_candidates 'dotm builtin info --kind ' feature module
require_candidate 'dotm builtin info network/ss' network/sshd
require_candidate 'dotm builtin i ba' base
expect_candidates 'dotm config ' get set unset
expect_candidates 'dotm config --' --help --json
for action in get set unset; do
    require_candidate "dotm config $action --" --help
    for key in aur_user color confirm host icons jobs repo; do
        require_candidate "dotm config $action " "$key"
    done
done
require_candidate 'dotm config set repo ' /
require_candidate "dotm config set repo '$scratch/work'" "$workspace/"
expect_candidates 'dotm config set repo import-s'
require_candidate 'dotm config set repo $DOTM_COMPLETION_WORKSPACE/s' '$DOTM_COMPLETION_WORKSPACE/subdir/'
require_candidate 'dotm config set repo "$DOTM_COMPLETION_WORKSPACE"/s' '$DOTM_COMPLETION_WORKSPACE/subdir/'
expect_candidates 'dotm config set repo $DOTM_COMPLETION_MULTIPLE_DIRS/s'
reject_candidate 'dotm config set aur_user ' root
expect_candidates 'dotm secret key ' export import init public rotate
expect_candidates 'dotm secret key public --' --help --json
for action in init import export rotate; do
    require_candidate "dotm secret key $action --" --help
    require_candidate "dotm secret key $action --" --identity
    require_candidate "dotm secret key $action -i iden" identity.age
done
require_candidate 'dotm secret key rotate --' --dry-run
require_candidate 'dotm secret key import --h' --help
require_candidate 'dotm secret key import iden' identity.age
require_candidate 'dotm secret key export iden' identity.age
require_candidate 'dotm secret key import --identity identity.age import-' import-source
require_candidate 'dotm secret key export --identity identity.age import-' import-source
require_candidate 'dotm env ' exec
require_candidate 'dotm env ' export
require_candidate 'dotm env --' --help
require_candidate 'dotm env --' --json
expect_candidates 'dotm env export --shell ' fish sh
expect_candidates 'dotm env exec ' --
expect_candidates 'dotm env exec --h' --help
require_candidate 'dotm env exec -- prin' printf
require_candidate 'dotm env -- prin' printf
expect_candidates 'dotm env -- printf --fixture-' --fixture-option
expect_candidates 'dotm env exec -- printf --fixture-' --fixture-option
expect_candidates 'dotm en exe -- printf --fixture-' --fixture-option
expect_candidates 'dotm secret ' decrypt edit encrypt key
expect_candidates 'dotm secret encrypt --' --from-file --help
expect_candidates 'dotm secret edit --' --help --identity
require_candidate 'dotm secret edit --identity iden' identity.age
expect_candidates 'dotm a' apply
expect_candidates 'dotm se ' decrypt edit encrypt key
require_candidate 'dotm se ed -i iden' identity.age

expect_candidates 'dotm build --host ' -dash lab lab-link lab-nested 'lab spaced'
expect_candidates 'dotm ports --host ' -dash lab lab-link lab-nested 'lab spaced'
expect_candidates 'dotm ports get --host ' -dash lab lab-link lab-nested 'lab spaced'
expect_candidates 'dotm ports get --host -d' -dash
expect_candidates 'dotm ports --host lab --host -d' -dash
expect_candidates 'dotm plan --host ' lab lab-link lab-nested
expect_candidates 'dotm apply --host lab --host ' lab lab-link lab-nested
expect_candidates 'dotm config set host lab\ s' 'lab spaced'
expect_candidates 'dotm build --host -d' -dash
expect_candidates 'dotm apply --host -d'
expect_candidates 'dotm import --' --as --dry-run --exclude --help --json --secret --user
expect_candidates 'dotm import --as copy --' --dry-run --exclude --json --user
expect_candidates 'dotm import --as=--user --' --dry-run --exclude --json --user
expect_candidates 'dotm import --secret secrets/token.age --' --dry-run --json --user
expect_candidates 'dotm import --exclude .git --' --as --dry-run --exclude --json --user
expect_candidates 'dotm import --exclude .git import-source import-' import-target.rb
reject_candidate 'dotm import --dry-run --' --dry-run
reject_candidate 'dotm import --json --' --json
expect_candidates 'dotm import la' lab:config lab:dir/
expect_candidates 'dotm import lab:con' lab:config
require_candidate 'dotm import lab:config --user roo' root
require_candidate 'dotm import import-s' import-source
expect_candidates 'dotm import import-source import-' import-target.rb
expect_candidates 'dotm import lab:config import-' import-target.rb
expect_candidates 'dotm import lab:config --user alice import-' import-target.rb
expect_candidates 'dotm import lab:config import-target.rb import-'
expect_candidates 'dotm import import-source modules/ssh' modules/ssh.rb
expect_candidates 'dotm import import-source modules/git/mo' modules/git/module.rb
expect_candidates 'dotm import import-source modules/team/editor/mo' modules/team/editor/module.rb
expect_candidates 'dotm import import-source hosts/lab' hosts/lab-link.rb hosts/lab-nested/ hosts/lab.rb 'hosts/lab spaced.rb'
require_candidate 'dotm import -- import-s' import-source
require_candidate 'dotm import --as copy -- import-source import-' import-target.rb
require_candidate 'dotm import ' ./-escaped-path
reject_candidate 'dotm import ' -escaped-path
require_candidate 'dotm secret decrypt iden' identity.age
require_candidate 'dotm secret decrypt ' ./-escaped-path
reject_candidate 'dotm secret decrypt ' -escaped-path
require_candidate 'dotm secret decrypt -i iden' identity.age
require_candidate 'dotm secret decrypt --identity ' ./-escaped-path
reject_candidate 'dotm secret decrypt --identity ' -escaped-path
require_candidate 'dotm secret decrypt --identity escaped-pa' ./-escaped-path
reject_candidate 'dotm secret decrypt --identity escaped-pa' -escaped-path
require_candidate 'dotm secret decrypt --identity "with s' 'with space.age'
require_candidate 'dotm secret decrypt --identity literal\*' 'literal*star.age'
expect_candidates 'dotm secret decrypt --identity=literal\*' '--identity=literal*star.age'
reject_candidate 'dotm secret decrypt --identity ' segments.age
reject_candidate 'dotm secret decrypt --identity ' with
require_candidate 'dotm secret decrypt --output iden' identity.age
reject_candidate 'dotm secret decrypt --output ' -escaped-path
require_candidate 'dotm secret decrypt -- iden' identity.age
require_candidate 'dotm secret decrypt -- -escaped' -escaped-path
require_candidate 'dotm import -- -escaped' -escaped-path
require_candidate 'dotm secret encrypt cre' credentials/
require_candidate 'dotm secret edit credentials/nested/to' credentials/nested/token.age
reject_candidate 'dotm secret edit credentials/nested/' credentials/nested/plain.txt
require_candidate 'dotm import --secret credentials/n' credentials/nested/
require_candidate 'dotm secret encrypt --from-file iden' identity.age
reject_candidate 'dotm secret encrypt --from-file ' -escaped-path
require_candidate 'dotm apply --bundle pack' package.dotm
reject_candidate 'dotm apply --bundle ' -
reject_candidate 'dotm apply --bundle -' -
require_candidate 'dotm apply --bundle ' ./-
require_candidate 'dotm apply --host lab --bundle ' ./-
reject_candidate 'dotm apply --host lab --bundle ' -

require_candidate 'dotm init --' --host
require_candidate 'dotm init --' --new
require_candidate 'dotm init --' --json
require_candidate 'dotm init --new lab:di' lab:dir/
require_candidate 'dotm init file:///tmp/config.git -i iden' identity.age
reject_candidate 'dotm init --new --' --identity
reject_candidate 'dotm init --new --' --aur-user
reject_candidate 'dotm init --json --' --json
reject_candidate 'dotm init --' --aur-user
reject_candidate 'dotm init --' --identity
require_candidate 'dotm init https://example.com/config.git --' --aur-user
require_candidate 'dotm init file:///tmp/config.git --' --identity
reject_candidate 'dotm init file:///tmp/config.git dest --' --new
require_candidate 'dotm init --' --color
reject_candidate 'dotm init --host lab --' --host
require_candidate 'dotm ini' init
expect_candidates 'dotm in' init installer

expect_candidates 'dotm repo ' pull push status
expect_candidates 'dotm repo --' --fetch --help --json
expect_candidates 'dotm repo push --' --color --dry-run --help --json --message --no-push
expect_candidates 'dotm repo push -m "msg" --' --color --dry-run --json --no-push
expect_candidates 'dotm repo push --color ' always auto never
expect_candidates 'dotm repo push --no-push --dry-run --' --color --json --message
expect_candidates 'dotm r p' pull push
expect_candidates 'dotm r pu --'
expect_candidates 'dotm r pus --' --color --dry-run --help --json --message --no-push
expect_candidates 'dotm r s --' --color --fetch --help --json
expect_candidates 'dotm repo status --color ' always auto never
expect_candidates 'dotm repo status --fetch --' --color --json
expect_candidates 'dotm repo pull --' --color --dry-run --help --json --rebase
expect_candidates 'dotm repo pull --dry-run --rebase --' --color --json

printf 'repo = "%s"\n' "$fallback" > "$XDG_CONFIG_HOME/dotm/config.toml"
cd "$workspace/subdir"
expect_candidates 'dotm build --host ' -dash lab lab-link lab-nested 'lab spaced'
expect_candidates 'dotm installer script --host ' lab lab-link lab-nested
touch local.age
require_candidate 'dotm secret encrypt loc' local.age
reject_candidate 'dotm secret encrypt cre' credentials/
require_candidate 'dotm secret edit ../credentials/nested/to' ../credentials/nested/token.age
require_candidate "dotm secret encrypt $workspace/credentials/nested/to" "$workspace/credentials/nested/token.age"
require_candidate "dotm -C $fallback secret edit loc" local.age
cd "$scratch/outside"
expect_candidates 'dotm build --host ' other
expect_candidates 'dotm plan --host ' other
expect_candidates 'dotm installer image build -H ' other
printf 'repo = [\n' > "$XDG_CONFIG_HOME/dotm/config.toml"
expect_candidates 'dotm build --host '
rm -- "$XDG_CONFIG_HOME/dotm/config.toml"
cd "$scratch"
expect_candidates 'dotm import oth'
# Global options work on either side of each command and are consumed as options,
# leaving completion in the right command and workspace.
for line in 'dotm --' 'dotm plan --' 'dotm repo status --' 'dotm builtin info --'; do
    for option in --workspace --color --icons; do
        require_candidate "$line" "$option"
    done
done
require_candidate 'dotm -' -C
require_candidate "dotm -C '$workspace' pl" plan
require_candidate "dotm --workspace='$fallback' build -H " other
require_candidate "dotm build -C '$fallback' -H " other
(
    export DOTM_WORKSPACE="$scratch/missing-workspace"
    expect_candidates "dotm -C '$fallback' build -H " other
)
reject_candidate "dotm -C '$fallback' plan -H " lab
expect_candidates "dotm -C '$workspace' plan -H lab,lab-n" lab,lab-nested
require_candidate "dotm build -C '$workspace' -H lab,l" lab,lab-nested
require_candidate 'dotm config get --' --json
expect_candidates 'dotm config set color ' always auto never
expect_candidates 'dotm config set icons ' ascii auto emoji never unicode
expect_candidates 'dotm config set confirm ' false true
require_candidate 'dotm builtin --' --kind
require_candidate 'dotm builtin --' --json
require_candidate 'dotm repo --' --fetch
require_candidate 'dotm repo --' --json
for command in apply build check doctor plan ports status; do
    require_candidate "dotm $command --" --all
    reject_candidate "dotm $command -H lab --" --all
    reject_candidate "dotm $command --all --" --host
done
reject_candidate 'dotm ports get --' --all
test ! -e "$DOTM_COMPLETION_SENTINEL"
printf '%s\n' 'Fish completion checks passed.'
