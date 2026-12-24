#!/usr/bin/env bash
set -euo pipefail

# A Linux user/mount namespace isolates production system paths and the
# fixture state database. No host dotm state or SSH server is contacted.
dotm_exe=$(command -v dotm)
scratch=$(mktemp -d)
trap 'rm -rf -- "$scratch"' EXIT
export HOME=$scratch/home XDG_CONFIG_HOME=$scratch/config XDG_CACHE_HOME=$scratch/cache
export DOTM_INSPECT_TEST_EXE=$dotm_exe
unset DOTM_WORKSPACE
mkdir -p "$HOME" "$scratch/"{bin,etc/dotm/.current,var-lib/dotm,run/dotm,workspace/hosts}
chmod 0755 "$scratch/var-lib/dotm"
chmod 2775 "$scratch/run/dotm"
printf 'root:x:0:\ndotm:x:0:\n' >"$scratch/etc/group"
printf '# fixture\n' >"$scratch/workspace/hosts/lab.rb"
printf 'root:x:0:0:root:%s:/bin/sh\n' "$HOME" >"$scratch/etc/passwd"
if [[ -L /run/current-system ]]; then
    ln -s "$(readlink -f /run/current-system)" "$scratch/run/current-system"
fi
nix_profiles=()
if [[ -d /etc/profiles ]]; then
    nix_profiles+=(--ro-bind /etc/profiles /etc/profiles)
fi
cd "$scratch/workspace"

sandbox() {
    bwrap --unshare-user --uid 0 --gid 0 --unshare-net \
        --ro-bind / / --proc /proc --dev /dev \
        --bind "$scratch/var-lib" /var/lib --bind "$scratch/run" /run \
        --bind "$scratch/etc" /etc "${nix_profiles[@]}" \
        -- "$@"
}

capture() {
    local name=$1
    shift
    actual=0
    sandbox "$@" >"$scratch/$name.json" 2>"$scratch/$name.stderr" || actual=$?
    if ! jq -e '.schema_version == 1' "$scratch/$name.json" >/dev/null; then
        cat "$scratch/$name.json" "$scratch/$name.stderr" >&2
        return 1
    fi
}

expect_code() {
    local expected=$1 name=$2
    if [[ $actual != "$expected" ]]; then
        printf '%s: expected exit %s, got %s\n' "$name" "$expected" "$actual" >&2
        if [[ -f "$scratch/$name.json" ]]; then
            cat "$scratch/$name.json" "$scratch/$name.stderr" >&2
        fi
        return 1
    fi
}

capture fresh "$dotm_exe" status --no-workspace --json
expect_code 0 fresh
jq -e '.command == "status" and .hosts[0].state.initialized == false' "$scratch/fresh.json" >/dev/null
test ! -e "$scratch/var-lib/dotm/state/state.db"
test ! -e "$scratch/run/dotm/apply.lock"

sandbox "$dotm_exe" __initialize-state
db=$scratch/var-lib/dotm/state/state.db
python3 - "$db" <<'PY'
import sqlite3, sys
with sqlite3.connect(sys.argv[1]) as conn:
    old_digest, new_digest, workspace = "a" * 64, "b" * 64, "c" * 64
    conn.executescript(f"""
        INSERT INTO host_binding VALUES (1, 'lab');
        INSERT INTO apply_runs
          (id, host, workspace_id, workspace_fingerprint, bundle_sha256, status, error)
          VALUES (1, 'lab', 'sha256:{workspace}', '{workspace}', '{old_digest}', 'succeeded', NULL),
                 (2, 'lab', 'sha256:{workspace}', '{workspace}', '{new_digest}', 'failed', 'probe-private-error');
        INSERT INTO last_success VALUES (1, 1, 'sha256:{workspace}', '{old_digest}', '2026-01-01 00:00:00');
        INSERT INTO managed_resources VALUES ('/etc/private-name-sentinel', 'file'),
                                             ('/etc/public-fixture', 'directory');
        INSERT INTO sensitive_paths VALUES ('/etc/private-name-sentinel', 'fixture');
        INSERT INTO pending_withdrawals VALUES ('/etc/private-name-sentinel'), ('/etc/public-fixture');
        INSERT INTO pending_actions VALUES ('changed', '', 'fixture-action', '/etc/private-name-sentinel', 'running');
        INSERT INTO apply_run_resources VALUES (2, '/etc/private-name-sentinel', 'file', 'failed', 'probe-private-error');
        INSERT INTO apply_run_actions VALUES (2, '', 'fixture-action', '[]', '[]', 'running', NULL);
        INSERT INTO environment_files VALUES ('/etc/public-fixture', NULL, 'fixture');
    """)
PY
printf 'host = "lab"\n' >"$scratch/etc/dotm/.current/config.toml"
db_before=$(sha256sum "$db")
capture initialized "$dotm_exe" st --no-w --hist 2 --verbose --js
expect_code 0 initialized
jq -e '
    .hosts[0] |
    .state.initialized == true and .binding.bound_host == "lab" and .binding.conflict == false
    and .last_success.run_id == 1 and .latest_run.run_id == 2 and .latest_run.status == "failed"
    and ([.history[].run_id] == [2, 1])
    and .managed.files == 1 and .managed.directories == 1
    and .pending.withdrawals == 2 and .pending.actions == 1 and .pending.incomplete_intents == 1
    and any(.pending.action_details[]; .status == "unknown")
    and any(.latest_failures[]; .category == "action" and .status == "unknown")
' "$scratch/initialized.json" >/dev/null
grep -Fq /etc/public-fixture "$scratch/initialized.json"
capture implicit-history "$dotm_exe" status --no-workspace --history --json
expect_code 0 implicit-history
jq -e '([.hosts[0].history[].run_id] == [2, 1]) and (.hosts[0].latest_failures == null)' "$scratch/implicit-history.json" >/dev/null
actual=0
sandbox "$dotm_exe" status --history 101 >"$scratch/invalid-history.stdout" 2>"$scratch/invalid-history.stderr" || actual=$?
expect_code 2 invalid-history
test ! -s "$scratch/invalid-history.stdout"
cat >hosts/lab.rb <<'RUBY'
raise "status must not evaluate the workspace"
RUBY
capture workspace "$dotm_exe" status --json
expect_code 0 workspace
jq -e '
  .hosts[0].workspace | .host_entry == "present" and .cache_status == "no_cache"
' "$scratch/workspace.json" >/dev/null
if grep -Eq 'private-name-sentinel|probe-private-error' "$scratch/initialized.json" "$scratch/initialized.stderr"; then
    printf '%s\n' 'Verbose status exposed a protected path or stored error text.' >&2
    exit 1
fi

cat >"$scratch/bin/ssh" <<'SH'
#!/usr/bin/env bash
set -euo pipefail
if [[ ${1:-} == -V ]]; then
    printf 'OpenSSH fixture\n' >&2
    exit 0
fi
argv=("$@")
while [[ $1 != -- ]]; do shift; done
host=$2
printf '%s\n' "${argv[@]}" >"/run/dotm/ssh-$host"
shift 2
if [[ $host == old ]]; then
    printf 'error: unrecognized subcommand \x27__inspect\x27\n' >&2
    exit 2
fi
if [[ $# == 1 ]]; then
    read -r -a words <<<"$1"
    set -- "${words[@]}"
fi
test "$1" = dotm
shift
exec "$DOTM_INSPECT_TEST_EXE" "$@"
SH
chmod +x "$scratch/bin/ssh"
export PATH="$scratch/bin:$PATH"
capture remote "$dotm_exe" status --no-workspace --host lab --host old --json
expect_code 1 remote
jq -e '
    [.hosts[].host] == ["lab", "old"]
    and .hosts[0].state.initialized == true
    and .hosts[1].exit_code == 1 and any(.hosts[1].errors[]; contains("升级"))
' "$scratch/remote.json" >/dev/null

cat >hosts.rb <<'RUBY'
host "lab", ip: "192.0.2.10"
host "ws", ip: "192.0.2.11"
RUBY
printf '# fixture\n' >hosts/ws.rb
capture mapped "$dotm_exe" status -H ws,lab --host ws --json
expect_code 0 mapped
jq -e '.command == "status" and .exit_code == 0 and [.hosts[].host] == ["ws", "lab"]' \
    "$scratch/mapped.json" >/dev/null
grep -Fx 'HostName=192.0.2.11' "$scratch/run/dotm/ssh-ws"
grep -Fx 'HostName=192.0.2.10' "$scratch/run/dotm/ssh-lab"
capture all-remote "$dotm_exe" status --all --json
expect_code 0 all-remote
jq -e '[.hosts[].host] == ["lab", "ws"]' "$scratch/all-remote.json" >/dev/null

capture unset-config "$dotm_exe" config get aur_user --json
expect_code 1 unset-config
jq -e '.command == "config_get" and .exit_code == 1 and .value == null' \
    "$scratch/unset-config.json" >/dev/null

(
    workspace=$scratch/$'workspace-\xff'
    displayed=$scratch/$'workspace-\xef\xbf\xbd'
    mkdir -p "$workspace/hosts"
    touch "$workspace/hosts/lab.rb"
    cd "$workspace"
    capture non-utf8-status "$dotm_exe" status --json
    expect_code 0 non-utf8-status
    jq -e --arg path "$displayed" '
        .hosts[0].workspace | .path == $path and .host_entry == "present"
    ' "$scratch/non-utf8-status.json" >/dev/null
    capture non-utf8-doctor "$dotm_exe" doctor --json
    jq -e --arg path "$displayed" '
        any(.initiator[]; .id == "initiator.workspace" and .status == "ok" and .detail == $path)
    ' "$scratch/non-utf8-doctor.json" >/dev/null
)

capture doctor "$dotm_exe" doctor --json
jq -e '
    .command == "doctor"
    and any(.. | objects; .id == "initiator.ruby")
    and any(.. | objects; .id == "target.sqlite_integrity" and .status == "ok")
' "$scratch/doctor.json" >/dev/null
printf 'host = "different"\n' >"$scratch/etc/dotm/.current/config.toml"
capture conflict "$dotm_exe" doctor --json
expect_code 4 conflict
jq -e 'any(.. | objects; .id == "target.host_binding" and .status == "error")' "$scratch/conflict.json" >/dev/null
test "$(sha256sum "$db")" = "$db_before"
test ! -e "$db-journal"

printf 'host = "lab"\n' >"$scratch/etc/dotm/.current/config.toml"
# Both disposable keys are generated through the normal management CLI.
"$dotm_exe" secret key init --identity "$scratch/initiator-key.txt" >/dev/null
mkdir -p "$scratch/target-workspace/hosts"
(
    cd "$scratch/target-workspace"
    "$dotm_exe" secret key init --identity "$scratch/target-key.txt" >/dev/null
)
mv "$scratch/target-key.txt" "$scratch/etc/dotm/.current/age.txt"
capture key-conflict "$dotm_exe" doctor --json
expect_code 4 key-conflict
jq -e 'any(.. | objects; .id == "secrets.identity_match" and .status == "error")' "$scratch/key-conflict.json" >/dev/null
if grep -Fq 'AGE-SECRET-KEY-' "$scratch/key-conflict.json" "$scratch/key-conflict.stderr"; then
    printf '%s\n' 'Doctor exposed private key material.' >&2
    exit 1
fi
mv "$scratch/initiator-key.txt" "$scratch/etc/dotm/.current/age.txt"
capture key-match "$dotm_exe" doctor --json
jq -e 'any(.. | objects; .id == "secrets.identity_match" and .status == "ok")' "$scratch/key-match.json" >/dev/null

(
    flock -x 9
    capture busy timeout 5 "$dotm_exe" status --no-workspace --json
    expect_code 3 busy
    jq -e '.hosts[0].state.apply_in_progress == true and .hosts[0].latest_run == null' "$scratch/busy.json" >/dev/null
) 9<"$scratch/run/dotm/apply.lock"

# A leftover WAL sidecar must be rejected without creating shared memory.
dd if=/dev/zero of="$db-wal" bs=256 count=1 status=none
wal_before=$(sha256sum "$db" "$db-wal")
capture stale-wal "$dotm_exe" status --no-workspace --json
expect_code 4 stale-wal
jq -e '.hosts[0].errors | any(contains("WAL"))' "$scratch/stale-wal.json" >/dev/null
test ! -e "$db-shm"
test "$(sha256sum "$db" "$db-wal")" = "$wal_before"
rm "$db-wal"

# Spill a SQLite rollback journal, then emulate abrupt process exit.
python3 - "$db" <<'PYSQL'
import os, sqlite3, sys
conn = sqlite3.connect(sys.argv[1])
conn.executescript("""
    CREATE TABLE padding (data BLOB);
    WITH RECURSIVE idx(n) AS (SELECT 1 UNION ALL SELECT n+1 FROM idx WHERE n < 100)
    INSERT INTO padding SELECT zeroblob(3900) FROM idx;
    PRAGMA cache_size = 4;
    BEGIN IMMEDIATE;
    UPDATE apply_runs SET status = 'failed';
    UPDATE padding SET data = randomblob(3900);
""")
os._exit(0)
PYSQL
db_before=$(sha256sum "$db" "$db-journal")
capture journal "$dotm_exe" status --no-workspace --json
expect_code 4 journal
jq -e '.hosts[0].state.journal_recovery_needed == true' "$scratch/journal.json" >/dev/null
capture journal-doctor "$dotm_exe" doctor --json
expect_code 4 journal-doctor
jq -e 'any(.. | objects; .id == "target.sqlite_integrity" and .status == "error")' "$scratch/journal-doctor.json" >/dev/null
test "$(sha256sum "$db" "$db-journal")" = "$db_before"

printf '%s\n' 'Target inspection and doctor checks passed with isolated system paths.'
