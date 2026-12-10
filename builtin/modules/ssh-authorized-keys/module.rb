require "open3"

param :keys, required: true

raise "ssh-authorized-keys requires a target user" unless target_user

keys = params[:keys]
unless keys.is_a?(Array)
  raise "authorized_keys keys must be an array of OpenSSH public-key lines"
end
keys.each_with_index do |key, index|
  if key.is_a?(String) && !key.match?(/[\r\n\x00]/) &&
      key.match?(/\A(?:ssh|ecdsa|sk)-[^[:space:]]+[ \t]+[A-Za-z0-9+\/=]+(?:[ \t]|\z)/) &&
      !key.split.first.end_with?("-cert-v01@openssh.com")
    _, _, status = Open3.capture3("ssh-keygen", "-l", "-f", "-", stdin_data: key + "\n")
    next if status.success?
  end
  raise "authorized_keys entry #{index + 1} must be a single valid OpenSSH public-key line"
end

directory "~/.ssh", mode: 0o700
file "~/.ssh/authorized_keys", content: keys.uniq.map { |key| key + "\n" }.join, mode: 0o600
