# The calling Arch lab test supplies remote(), using fresh run overlays.
# Generate one private key on VM-A, install it on the selected target guests,
# and record only its public key in the disposable configuration workspace.
seed_age_fixture() {
    local workspace=$1 role identity
    shift
    remote admin-a 'pacman -Q age >/dev/null || sudo -n pacman -Sy --needed --noconfirm age >&2'
    identity=$(remote a 'umask 077; mktemp -d /var/tmp/dotm-fixture-key.XXXXXXXX')
    remote a "set -e; umask 077; age-keygen -o '$identity/keys.txt'; mkdir -p '$workspace/keys' '$workspace/hosts';
        age-keygen -y '$identity/keys.txt' > '$workspace/keys/dotm.pub'"
    for role in "$@"; do
        remote a "cat '$identity/keys.txt'" | remote "admin-$role" \
            'sudo -n install -o root -g root -m 0600 -D /dev/stdin /etc/dotm/.current/age.txt'
    done
    remote a "rm -f '$identity/keys.txt'; rmdir '$identity'"
}

restore_age_fixture() {
    local role=$1 account=$2 relative=$3
    remote "admin-$role" "sudo -n bash -s -- '$account' '$relative'" <<'GUEST'
set -euo pipefail
account=$1
home=$(getent passwd "$account" | cut -d: -f6)
path=$home/$2
test ! -e "$path"
payload=$(python3 - "$path" <<'PY_ORIGINAL'
import sqlite3
import sys

with sqlite3.connect("file:/var/lib/dotm/state/state.db?mode=ro", uri=True) as connection:
    owner, original = connection.execute(
        "SELECT owner, id FROM file_originals WHERE path = ? AND kind = 'file' "
        "AND status IN ('active', 'archived') ORDER BY rowid DESC LIMIT 1", (sys.argv[1],)
    ).fetchone()
print(f"/var/lib/dotm/originals/{owner}/{original}/payload")
PY_ORIGINAL
)
dotm secret decrypt "$payload" -o "$path"
chown "$account:$(id -gn "$account")" "$path"
GUEST
}
