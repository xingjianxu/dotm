#!/usr/bin/env bash
set -euo pipefail

# Exercise both managed state paths without using the host's state or NSS account.
dotm_exe=$(command -v dotm)
fish_exe=$(realpath -e -- "$(command -v fish)")
python_exe=$(realpath -e -- "$(command -v python3)")
sh_exe=$(realpath -e -- /bin/sh)
scratch=$(mktemp -d)
trap 'rm -rf -- "$scratch"' EXIT
export HOME=$scratch/home XDG_CONFIG_HOME=$scratch/config XDG_STATE_HOME=$scratch/unrelated-state
unset DOTM_WORKSPACE
mkdir -p "$HOME/.local/state/dotm" "$scratch/"{etc,var/lib/dotm,run}
printf 'root:x:0:0:root:%s:/bin/sh\n' "$HOME" >"$scratch/etc/passwd"
printf 'root:x:0:\n' >"$scratch/etc/group"
if [[ -L /run/current-system ]]; then
    ln -s "$(readlink -f /run/current-system)" "$scratch/run/current-system"
fi
nix_profiles=()
if [[ -d /etc/profiles ]]; then
    mkdir "$scratch/etc/profiles"
    nix_profiles+=(--ro-bind /etc/profiles /etc/profiles)
fi
sandbox() {
    bwrap --unshare-user --uid 0 --gid 0 --unshare-net \
        --ro-bind / / --proc /proc --dev /dev \
        --ro-bind "$scratch/var" /var --ro-bind "$scratch/run" /run \
        --ro-bind "$scratch/etc" /etc "${nix_profiles[@]}" \
        --setenv PATH ':/inherited:/system/bin::/inherited:' -- "$@"
}

sandbox "$dotm_exe" env --json >"$scratch/empty"
jq -e '.schema_version == 1 and .command == "env" and .exit_code == 0
    and .system == null and .user == null and .effective.vars == {}
    and .effective.path == null' "$scratch/empty" >/dev/null
test -z "$(sandbox "$dotm_exe" env export --shell sh)"
test -z "$(sandbox "$dotm_exe" env export --shell fish)"

system=$scratch/var/lib/dotm/environment.json
user=$HOME/.local/state/dotm/environment.json
"$python_exe" - "$system" "$user" <<'PY'
import json
from pathlib import Path
import sys

literal = "引号 ' \" \\ $HOME $(printf should-stay-literal) #"
for name, data in [
    (sys.argv[1], {
        "version": 1,
        "vars": {"DOTM_SHELL_VALUE": "system", "DOTM_SYSTEM_ONLY": "system-value"},
        "path": {"prepend": ["/system/bin"], "append": ["/system/last"]},
    }),
    (sys.argv[2], {
        "version": 1,
        "vars": {"DOTM_SHELL_VALUE": literal, "DOTM_EMPTY": ""},
        "path": {"prepend": ["/user's/bin", "/system/bin"], "append": ["/user/last"]},
    }),
]:
    Path(name).write_text(json.dumps(data), encoding="utf-8")
PY
chmod 0644 "$system"
chmod 0600 "$user"
digest=$(sha256sum "$system" "$user")

sandbox "$dotm_exe" env >"$scratch/text"
grep -q 'DOTM_SYSTEM_ONLY' "$scratch/text"
grep -q 'DOTM_SHELL_VALUE' "$scratch/text"
sandbox "$dotm_exe" env --json >"$scratch/report"
jq -e '.schema_version == 1 and .command == "env" and .exit_code == 0
    and .system.vars.DOTM_SHELL_VALUE == "system"
    and .user.vars.DOTM_SHELL_VALUE == .effective.vars.DOTM_SHELL_VALUE
    and .effective.vars.DOTM_EMPTY == ""
    and .effective.path == ["/user\u0027s/bin", "/system/bin", "", "/inherited", "", "", "/system/last", "/user/last"]
' "$scratch/report" >/dev/null

probe='import json, os; print(json.dumps([os.environ[k] for k in ("DOTM_SHELL_VALUE", "DOTM_SYSTEM_ONLY", "DOTM_EMPTY", "PATH")]))'
sandbox "$dotm_exe" env exec -- "$python_exe" -c "$probe" >"$scratch/exec"
sandbox "$dotm_exe" env -- "$python_exe" -c "$probe" >"$scratch/shorthand"
cmp "$scratch/exec" "$scratch/shorthand"
sandbox "$sh_exe" -c '
    commands=$("$1" env export --shell sh) || exit
    eval "$commands" || exit
    exec "$2" -c "$3"
' sh "$dotm_exe" "$python_exe" "$probe" >"$scratch/sh"
sandbox "$fish_exe" --no-config -c '
    eval ("$argv[1]" env export --shell fish); or exit
    exec "$argv[2]" -c "$argv[3]"
' "$dotm_exe" "$python_exe" "$probe" >"$scratch/fish"
cmp "$scratch/exec" "$scratch/sh"
"$python_exe" - "$scratch/exec" "$scratch/fish" <<'PYTHON'
import json
from pathlib import Path
import sys

expected, actual = [json.loads(Path(name).read_text()) for name in sys.argv[1:]]
# Fish exposes empty PATH segments as "." to dotm, which deduplicates that directory.
expected[-1] = ":".join(dict.fromkeys(entry or "." for entry in expected[-1].split(":")))
assert actual == expected, (actual, expected)
PYTHON
SHELL=$fish_exe sandbox "$dotm_exe" env export >"$scratch/inferred"
sandbox "$dotm_exe" env export --shell fish >"$scratch/explicit"
cmp "$scratch/inferred" "$scratch/explicit"
test "$digest" = "$(sha256sum "$system" "$user")"
printf '%s\n' 'Environment CLI checks passed with isolated deployed snapshots.'
