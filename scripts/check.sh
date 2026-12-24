#!/usr/bin/env bash
set -euo pipefail

repo=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)
skip_docs=0
clean_docs=0

die() {
    printf 'dotm check: %s\n' "$*" >&2
    exit 1
}

while (($#)); do
    case "$1" in
        --skip-docs) skip_docs=1 ;;
        --clean-docs) clean_docs=1 ;;
        -h|--help)
            printf 'usage: %s [--skip-docs] [--clean-docs]\n' "$0"
            exit 0
            ;;
        *) die "unknown option: $1" ;;
    esac
    shift
done

if [[ -z "${CARGO_TARGET_DIR:-}" && -d /data/dotm/build ]]; then
    export CARGO_TARGET_DIR=/data/dotm/build/target
fi
export CARGO_PROFILE_TEST_DEBUG=${CARGO_PROFILE_TEST_DEBUG:-0}
export CARGO_PROFILE_DEV_DEBUG=${CARGO_PROFILE_DEV_DEBUG:-0}

target_dir=${CARGO_TARGET_DIR:-$repo/target}
cd "$repo"

ruby_version=$(ruby --disable-gems -rerb -e 'puts RUBY_VERSION') || die 'Ruby 3.4.x with ERB is required'
[[ "$ruby_version" == 3.4.* ]] || die "Ruby 3.4.x is required, found $ruby_version"
printf '==> Ruby %s\n' "$ruby_version"

printf '==> cargo fmt --check\n'
cargo fmt --check

printf '==> cargo clippy --locked --all-targets\n'
cargo clippy --locked --all-targets

printf '==> cargo test --locked\n'
cargo test --locked

printf '==> umask 0077 && cargo test --locked --test import\n'
(
    umask 0077
    cargo test --locked --test import
)

printf '==> cargo build --locked\n'
cargo build --locked

printf '==> check-docs.rb\n'
ruby --disable-gems scripts/check-docs.rb "$target_dir/debug/dotm"

printf '==> Fish completion checks\n'
fish -n completions/dotm.fish
PATH="$target_dir/debug:$PATH" bash tests/e2e/fish-completion.sh completions

printf '==> Install release channel fixture\n'
bash tests/e2e/install-release.sh

printf '==> Install resource and boot fixtures\n'
bash tests/e2e/install-resources.sh
bash tests/e2e/install-boot.sh

printf '==> Install network fixtures\n'
bash tests/e2e/install-network.sh
bash tests/e2e/install-network.sh --online-probes "$target_dir/debug/dotm"

printf '==> Remote image write progress fixture\n'
python3 -B tests/e2e/installer-write-image/progress.py src/install_cli/write_image.py

if (( ! skip_docs )); then
    printf '==> Documentation build\n'
    if (( clean_docs )) || [[ ! -d docs/site/node_modules ]]; then
        npm --prefix docs/site ci
    fi
    npm --prefix docs/site run build
fi

printf 'All local checks passed.\n'
