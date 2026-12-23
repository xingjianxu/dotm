#!/usr/bin/env bash
set -euo pipefail

dotm_exe=$(command -v dotm)
scratch=$(mktemp -d)
trap 'rm -rf -- "$scratch"' EXIT
cd "$scratch"
export HOME=$scratch/home XDG_CONFIG_HOME=$scratch/config XDG_CACHE_HOME=$scratch/cache
mkdir "$HOME"
# Keep Ruby and Git unavailable to dotm even on the build host.
run() { PATH="$scratch/empty" "$dotm_exe" "$@"; }

run builtin list --json >list.json
run builtin --json >default.json
cmp list.json default.json
jq -e '
  .schema_version == 1 and .command == "builtin_list"
  and any(.units[]; .name == "network/sshd" and .kind == "module" and .scope == "system")
  and any(.units[]; .name == "base" and .kind == "feature" and .scope == "user")
' list.json >/dev/null
run builtin list --kind module --scope system --filter SSH --json >filtered.json
run builtin --kind module --scope system --filter SSH --json >default-filtered.json
cmp filtered.json default-filtered.json
jq -e '
  .units as $units
  | ($units | length) > 0
    and all($units[]; .kind == "module" and .scope == "system")
    and any($units[]; .name == "network/sshd")
' filtered.json >/dev/null

run builtin --color never info network/sshd --kind module --json >module.json
jq -e '
  .schema_version == 1 and .command == "builtin_info" and
  (.unit | .name == "network/sshd" and .scope == "system" and .kind == "module"
   and .summary != "" and (.source_path | endswith("/builtin/modules/network/sshd/module.rb"))
   and (.doc_url | endswith("/builtin/modules/network/sshd.html"))
   and any(.params[]; .name == "ports")
   and any(.ports[]; . == "sshd"))
' module.json >/dev/null
run built i builtin/base --ki feature --js >feature.json
jq -e '.schema_version == 1 and .unit.name == "base" and .unit.kind == "feature"' feature.json >/dev/null
code=0
run builtin info no-such-unit --json >missing.json || code=$?
test "$code" = 1
jq -e '.exit_code == 1 and .unit == null and (.errors | length) > 0' missing.json >/dev/null

mkdir -p hosts features/base
printf '# override marker; this file must not be evaluated\n' >features/base/feature.rb
run builtin info base --kind feature --json >override.json
jq -e '.unit.workspace_override == true' override.json >/dev/null
printf '%s\n' 'Built-in catalog checks passed without Ruby on PATH.'
