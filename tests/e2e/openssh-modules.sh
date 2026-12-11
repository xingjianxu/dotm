#!/usr/bin/env bash
set -euo pipefail
umask 077

[[ $# == 1 && -f $1/current/ssh_config ]] || {
    echo 'Usage: openssh-modules.sh /data/dotm/runs/<fresh-dual-run>' >&2
    exit 2
}
run=$1
config=$run/current/ssh_config
out=$(mktemp -d "$run/openssh-modules.XXXXXXXX")
keys=$(mktemp -d "$run/current/openssh-keys.XXXXXXXX")
printf 'Evidence directory %s\n' "$out"
remote() { ssh -T -F "$config" "$@"; }
workspace=$(remote a 'mktemp -d /var/tmp/dotm-openssh.XXXXXXXX')
on_a() { remote a "cd '$workspace' && $1"; }
root_b() { remote admin-b "sudo -n bash -c $(printf '%q' "$1")"; }
record() {
    local expected=$1 label=$2 code=0
    shift 2
    "$@" > "$out/$label.stdout" 2> "$out/$label.stderr" || code=$?
    printf '%s\t%s\t%s\n' "$label" "$expected" "$code" | tee -a "$out/status"
    if [[ $code != "$expected" ]]; then
        cat "$out/$label.stderr" >&2
        return 1
    fi
}

record 0 initiator remote a 'pacman -Q dotm openssh; sha256sum /usr/bin/dotm; ruby --disable-gems -rerb -e "puts RUBY_VERSION"'
target_only='! command -v ruby && ! command -v git && ! findmnt -rn -t 9p,virtiofs'
record 0 target-before remote b "$target_only && pacman -Q dotm openssh && sha256sum /usr/bin/dotm"
diff <(sed -n 3p "$out/initiator.stdout") <(sed -n 3p "$out/target-before.stdout")
record 0 presets remote admin-a 'sudo -n dotm config set host client'
record 0 target-preset root_b 'dotm config set host lab'
record 0 stock-config root_b 'sha256sum /etc/ssh/sshd_config | cut -d" " -f1'
tunnel_host=$(remote a "ssh -G lab 2>/dev/null | awk '/^hostname /{print \$2}'")
alice_a=$(remote a "getent passwd alice | cut -d: -f6")
alice_b=$(remote b "getent passwd alice | cut -d: -f6")
runner_b=$(remote b "getent passwd runner | cut -d: -f6")
[[ $alice_a != "$alice_b" ]]

for key in ca other-ca login; do
    ssh-keygen -q -t ed25519 -C "dotm-$key" -N '' -f "$keys/$key"
done
ssh-keygen -q -s "$keys/ca" -I dotm-login -n alice -V '-5m:+1h' "$keys/login.pub"
mv "$keys/login-cert.pub" "$keys/trusted%key.pub"
ssh-keygen -q -s "$keys/other-ca" -I dotm-other-login -n alice -V '-5m:+1h' "$keys/login.pub"
mv "$keys/login-cert.pub" "$keys/untrusted.pub"
for account in admin runner; do
    principal=$account
    [[ $account != admin ]] || principal=labadmin
    ssh-keygen -q -s "$keys/ca" -I "dotm-$account" -n "$principal" -V '-5m:+1h' "$run/current/$account.pub"
done
record 0 runner-certificate remote a 'cat > ~/.ssh/dotm-lab-cert.pub' < "$run/current/runner-cert.pub"

record 0 age-identity remote admin-a "sudo -n runuser -u alice -- bash -s -- $(printf '%q' "$alice_a")" <<'GUEST'
set -euo pipefail
install -d -m 0700 "$1/.config/dotm/age" "$1/.ssh"
dotm key init -i "$1/.config/dotm/age/keys.txt"
GUEST
record 0 client-workspace on_a 'mkdir -p hosts/client/keys/users features'
record 0 age-public on_a 'cat > hosts/client/keys/users/alice.pub' < "$out/age-identity.stdout"
record 0 client-declaration on_a 'cat > hosts/client.rb' <<RUBY
default_user "alice"
age_key user: "alice"
use_module "network/ssh",
  identity_file: "~/.ssh/dotm-client", identity_secret: "client-login",
  extra_config: ["Host *", "  ServerAliveInterval 60"]
use_feature "raw-host"
use_feature "signed-host"
RUBY
record 0 raw-host on_a 'cat > features/raw-host.rb' <<RUBY
use_module "network/ssh", hosts: {box: {hostname: "$tunnel_host", user: "alice", port: 2222}}
RUBY
record 0 signed-host on_a 'cat > features/signed-host.rb' <<RUBY
use_module "network/ssh", hosts: {signed: {hostname: "$tunnel_host", user: "alice", port: 2223, certificate_file: "~/.ssh/trusted%key.pub"}}
RUBY
record 0 seal-private-key on_a 'dotm secret set --host client --user alice client-login' < "$keys/login"
record 0 client-manifest on_a 'bash -s' <<'GUEST'
set -euo pipefail
bundle=$(dotm build | python -c 'import json,sys; print(json.load(sys.stdin)["path"])')
bsdtar -xOf "$bundle" manifest.json
GUEST
jq -e '.declarations | any(.[]; .arguments[0] == "~/.ssh/dotm-client"
  and (.content.secret_parts | length == 1) and .content.bytes == null)
  and (any(.[]; .arguments[0] == "~/.ssh/authorized_keys") | not)' "$out/client-manifest.stdout" >/dev/null
record 0 client-plan on_a 'dotm plan --sudo --json'
jq -e --arg identity "$alice_a/.ssh/dotm-client" '
  .hosts[0].changes | any(.[]; .path == $identity
    and any(.diff[]; .attribute == "content" and .after == "redacted"))
' "$out/client-plan.stdout" >/dev/null
record 0 client-apply on_a 'dotm apply --sudo --json'
record 0 client-modes remote admin-a "sudo -n stat -c '%a %U %n' '$alice_a/.ssh' '$alice_a/.ssh/config' '$alice_a/.ssh/dotm-client'"
grep -Fx "700 alice $alice_a/.ssh" "$out/client-modes.stdout"
grep -Fx "600 alice $alice_a/.ssh/config" "$out/client-modes.stdout"
grep -Fx "600 alice $alice_a/.ssh/dotm-client" "$out/client-modes.stdout"
record 0 client-config-edges remote admin-a "sudo -n sed -n '1p;\$p' '$alice_a/.ssh/config'"
diff "$out/client-config-edges.stdout" <(printf '%s\n' '# Managed by dotm (builtin/network/ssh)' '  ServerAliveInterval 60')
record 0 client-effective-config remote admin-a "sudo -n runuser -u alice -- ssh -G -F '$alice_a/.ssh/config' box"
grep -Fx 'serveraliveinterval 60' "$out/client-effective-config.stdout"
record 0 client-key-bytes remote admin-a "sudo -n sha256sum '$alice_a/.ssh/dotm-client' | cut -d' ' -f1"
[[ $(cat "$out/client-key-bytes.stdout") == "$(sha256sum "$keys/login" | cut -d' ' -f1)" ]]
for certificate in trusted%key.pub untrusted.pub; do
    record 0 "$certificate" remote admin-a "sudo -n runuser -u alice -- tee '$alice_a/.ssh/$certificate' >/dev/null" < "$keys/$certificate"
done
record 0 known-host remote b 'cat /etc/ssh/ssh_host_ed25519_key.pub'
{ printf 'dotm-sshd '; cat "$out/known-host.stdout"; } |
    remote admin-a "sudo -n runuser -u alice -- tee '$alice_a/.ssh/dotm-known_hosts' >/dev/null"

write_server() {
    local port=$1 extra=$2
    shift 2
    on_a 'cat > hosts/lab.rb' <<RUBY
default_user "alice"
use_module "network/ssh", authorized_keys: $(printf '"%s"' "$(cat "$keys/login.pub")")
for_user "runner" do
  use_module "network/ssh", authorized_keys: [$(printf '"%s"' "$(cat "$run/current/runner.pub")")]
end
use_module "network/sshd", ports: [22, $port], extra_config: "$extra"$*
RUBY
}
login() {
    local command
    printf -v command '%q ' "$@"
    remote admin-a "sudo -n runuser -u alice -- ssh -T -o BatchMode=yes -o ConnectTimeout=5 \
        -o UserKnownHostsFile='$alice_a/.ssh/dotm-known_hosts' -o HostKeyAlias=dotm-sshd \
        -o StrictHostKeyChecking=yes $command id -un"
}

record 0 public-declaration write_server 2222 'ClientAliveInterval 60'
record 0 public-apply on_a 'dotm apply --host lab --sudo --json'
record 0 public-login login box
grep -Fx alice "$out/public-login.stdout"
record 0 backup root_b 'sha256sum /etc/ssh/sshd_config.bak | cut -d" " -f1'
cmp "$out/stock-config.stdout" "$out/backup.stdout"
record 0 key-modes root_b "stat -c '%a %U %n' '$alice_b/.ssh' '$alice_b/.ssh/authorized_keys' '$runner_b/.ssh/authorized_keys'"
grep -Fx "700 alice $alice_b/.ssh" "$out/key-modes.stdout"
grep -Fx "600 alice $alice_b/.ssh/authorized_keys" "$out/key-modes.stdout"
grep -Fx "600 runner $runner_b/.ssh/authorized_keys" "$out/key-modes.stdout"
record 0 target-no-client-config root_b "test ! -e '$alice_b/.ssh/config' && grep -Fx 'Host dotm-target' '$runner_b/.ssh/config'"
record 0 alice-key root_b "cat '$alice_b/.ssh/authorized_keys'"
record 0 runner-key root_b "cat '$runner_b/.ssh/authorized_keys'"
cmp "$keys/login.pub" "$out/alice-key.stdout"
cmp "$run/current/runner.pub" "$out/runner-key.stdout"

record 0 old-ca-owner root_b 'install -o alice -g alice -m 0644 /dev/null /etc/ssh/dotm-user-ca-keys.pub'
certificate=", authentication: :certificate, trusted_user_ca_keys: \"$(cat "$keys/ca.pub")\""
record 0 certificate-declaration write_server 2223 'ClientAliveInterval 60' "$certificate"
record 0 certificate-apply on_a 'dotm apply --host lab --sudo --json'
record 0 trust-file-modes root_b "stat -c '%a %U:%G' /etc/ssh/sshd_config /etc/ssh/dotm-user-ca-keys.pub"
diff "$out/trust-file-modes.stdout" <(printf '644 root:root\n644 root:root\n')
record 0 signed-login login signed
grep -Fx alice "$out/signed-login.stdout"
record 255 unsigned-login login -p 2223 box
grep -F 'Permission denied (publickey)' "$out/unsigned-login.stderr"
record 255 untrusted-login login -o "CertificateFile=$alice_a/.ssh/untrusted.pub" -p 2223 box
grep -F 'Permission denied (publickey)' "$out/untrusted-login.stderr"
record 255 old-port login box
grep -F 'Connection refused' "$out/old-port.stderr"
record 0 effective-sshd root_b '/usr/bin/sshd -T'
record 0 server-config-header root_b 'head -n 1 /etc/ssh/sshd_config'
grep -Fx '# Managed by dotm (builtin/network/sshd)' "$out/server-config-header.stdout"
grep -Fxi 'port 2223' "$out/effective-sshd.stdout"
grep -Fxi 'clientaliveinterval 60' "$out/effective-sshd.stdout"
grep -Fxi 'trustedusercakeys /etc/ssh/dotm-user-ca-keys.pub' "$out/effective-sshd.stdout"
grep -Fxi 'authorizedkeyscommand none' "$out/effective-sshd.stdout"
grep -Fxi 'passwordauthentication no' "$out/effective-sshd.stdout"
grep -Fxi 'kbdinteractiveauthentication no' "$out/effective-sshd.stdout"

config_state='set -e; stat -c %i /etc/ssh/sshd_config; sha256sum /etc/ssh/sshd_config'
record 0 server-before-invalid root_b "$config_state"
record 0 invalid-config write_server 2223 'InvalidSshdDirective yes' "$certificate"
record 1 invalid-apply on_a 'dotm apply --host lab --sudo --json'
jq -e '.hosts[0].errors | any(.[].message; contains("file validation failed") and contains("InvalidSshdDirective"))' \
    "$out/invalid-apply.stdout" >/dev/null
record 0 server-after-invalid root_b "$config_state"
cmp "$out/server-before-invalid.stdout" "$out/server-after-invalid.stdout"
record 0 still-listening login signed
grep -Fx alice "$out/still-listening.stdout"

record 0 corrected-declaration write_server 2223 'ClientAliveInterval 60' "$certificate"
record 0 restored-apply on_a 'dotm apply --host lab --sudo --json'
jq -e '.hosts[0].changes | length > 0 and all(.[]; .change == "unchanged")' "$out/restored-apply.stdout" >/dev/null
record 0 restored-login login signed
grep -Fx alice "$out/restored-login.stdout"
record 0 repeat-plan on_a 'dotm plan --host lab --sudo --json'
jq -e '.hosts[0].changes | length > 0 and all(.[]; .change == "unchanged")' "$out/repeat-plan.stdout" >/dev/null
record 0 target-after remote b "$target_only && test ! -e '$workspace'"
