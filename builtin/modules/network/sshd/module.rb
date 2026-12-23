scope :system

param :package, default: "openssh", values: ["openssh", nil]
param :ports
param :authentication, default: :public_key, values: [:public_key, :certificate]
param :trusted_user_ca_keys
param :extra_config

raw_ports = param_provided?(:ports) ? params[:ports] : port(:sshd, default: 22)
ports = validate.list(raw_ports, "ports", allow_single: true) { |port, label| validate.port(port, label) }.sort
# Arch OpenSSH allows 16 listen sockets, with one per address family for each port.
raise "ports accepts at most 8 distinct ports" if ports.length > 8
port(:sshd, claim: ports.length == 1 ? ports.first : ports) if param_provided?(:ports)

authentication = params[:authentication]
ca_path = "/etc/ssh/dotm-user-ca-keys.pub"
if authentication == :certificate
  ca_keys = validate.list(params[:trusted_user_ca_keys], "trusted_user_ca_keys", allow_single: true) do |key, label|
    validate.openssh_public_key(key, label)
  end
elsif param_provided?(:trusted_user_ca_keys)
  raise "trusted_user_ca_keys requires authentication: :certificate"
end
extra_lines = validate.extra_lines(params[:extra_config], "extra_config")

config_path = "/etc/ssh/sshd_config"
lines = ["# Managed by dotm (builtin/network/sshd)"] + ports.map { |port| "Port #{port}" }
lines.concat [
  "UsePAM yes",
  "PrintMotd no",
  "Subsystem sftp /usr/lib/ssh/sftp-server",
  "AuthenticationMethods publickey",
  "PubkeyAuthentication yes",
  "PasswordAuthentication no",
  "KbdInteractiveAuthentication no",
  "AuthorizedKeysCommand none"
]
watched = [config_path]
if authentication == :certificate
  file ca_path, content: ca_keys.map { |key| key + "\n" }.join, owner: "root", group: "root", mode: 0o644
  lines.concat ["AuthorizedKeysFile none", "TrustedUserCAKeys #{ca_path}"]
  watched << ca_path
else
  lines << "AuthorizedKeysFile .ssh/authorized_keys"
end

lines.concat(extra_lines)
validate_config = <<~'SH'
  if [ ! -e /etc/ssh/ssh_host_ed25519_key ] &&
     [ ! -e /etc/ssh/ssh_host_rsa_key ] &&
     [ ! -e /etc/ssh/ssh_host_ecdsa_key ]; then
    dir=$(mktemp -d)
    trap 'rm -rf -- "$dir"' EXIT
    /usr/bin/ssh-keygen -q -t ed25519 -N "" -f "$dir/host_key"
    /usr/bin/sshd -t -f "$1" -o "HostKey=$dir/host_key"
    exit $?
  fi
  exec /usr/bin/sshd -t -f "$1"
SH
packages params[:package] unless params[:package].nil?
package_config config_path, package: params[:package], service: "sshd.service", content: lines.join("\n") + "\n",
     validate: ["/bin/sh", "-ec", validate_config, "sh", "%s"]
systemd.enable "sshd.service"
action "reload-sshd",
       watch: watched,
       on_install: :skip, command: ["/bin/sh", "-ec", "/usr/bin/sshd -t && /usr/bin/systemctl reload sshd.service"]
