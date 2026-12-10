require "open3"

param :ports, default: [22]
param :authentication, default: :public_key
param :trusted_user_ca_keys, default: []

raise "sshd requires for_system when a default target user is set" if target_user

ports = params[:ports]
unless ports.is_a?(Array) && !ports.empty? && ports.all? { |port| port.is_a?(Integer) && (1..65535).cover?(port) }
  raise "ports must be a nonempty array of integers in 1..65535"
end
ports = ports.uniq.sort
# Arch OpenSSH allows 16 listen sockets, with one per address family for each port.
raise "ports accepts at most 8 distinct ports" if ports.length > 8

authentication = params[:authentication]
unless [:public_key, :certificate].include?(authentication)
  raise "authentication must be :public_key or :certificate"
end

ca_keys = params[:trusted_user_ca_keys]
ca_path = "/etc/ssh/dotm-user-ca-keys.pub"
if authentication == :certificate
  unless ca_keys.is_a?(Array) && !ca_keys.empty?
    raise "trusted_user_ca_keys must contain at least one CA public key for certificate authentication"
  end
  ca_keys.each_with_index do |key, index|
    if key.is_a?(String) && !key.match?(/[\r\n\x00]/) &&
        key.match?(/\A(?:ssh|ecdsa|sk)-[^[:space:]]+[ \t]+[A-Za-z0-9+\/=]+(?:[ \t]|\z)/) &&
        !key.split.first.end_with?("-cert-v01@openssh.com")
      _, _, status = Open3.capture3("ssh-keygen", "-l", "-f", "-", stdin_data: key + "\n")
      next if status.success?
    end
    raise "trusted_user_ca_keys entry #{index + 1} must be a single valid OpenSSH CA public key"
  end
elsif ca_keys != []
  raise "trusted_user_ca_keys requires authentication: :certificate"
end

config_path = "/etc/ssh/sshd_config"
lines = ports.map { |port| "Port #{port}" }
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
  file ca_path, content: ca_keys.uniq.map { |key| key + "\n" }.join, owner: "root", group: "root", mode: 0o644
  lines.concat ["AuthorizedKeysFile none", "TrustedUserCAKeys #{ca_path}"]
  watched << ca_path
else
  lines << "AuthorizedKeysFile .ssh/authorized_keys"
end

packages "openssh"
file config_path, content: lines.join("\n") + "\n", owner: "root", group: "root", mode: 0o644
systemd.enable "sshd.service"
action "reload-sshd",
       watch: watched,
       command: ["/bin/sh", "-ec", "/usr/bin/sshd -t && /usr/bin/systemctl reload sshd.service"]
