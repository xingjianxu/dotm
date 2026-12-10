param :identity_file
param :identity_secret
param :hosts, merge: :by_key, default: {}
param :authorized_keys

raise "ssh requires a target user; use builtin/sshd for the system SSH daemon" unless target_user

path_argument = lambda do |path, label|
  unless path.is_a?(String) && path.match?(%r{\A(?:~/|/)[^[:cntrl:]"\\]+\z}) && !path.include?('${')
    raise "#{label} must be a literal absolute path or start with ~/, without environment substitutions, control characters, quotes or backslashes"
  end
  %("#{path.gsub("%", "%%")}")
end

identity_file = params[:identity_file]
identity_secret = params[:identity_secret]
default_identity = path_argument.call(identity_file, "identity_file") unless identity_file.nil?
unless identity_secret.nil?
  managed_path = %r{\A~/\.ssh/[A-Za-z0-9_][A-Za-z0-9_.-]*\z}
  reserved_names = %w[authorized_keys authorized_keys2 config environment known_hosts known_hosts.old rc]
  unless identity_file&.match?(managed_path) && !reserved_names.include?(File.basename(identity_file))
    raise "identity_secret requires identity_file to name a private-key file directly under ~/.ssh"
  end
end

authorized_keys = params[:authorized_keys]
unless authorized_keys.nil?
  unless authorized_keys.is_a?(Array)
    raise "authorized_keys must be an array of OpenSSH public-key lines"
  end
  unless authorized_keys.empty?
    require "open3"
    authorized_keys.each_with_index do |key, index|
      if key.is_a?(String) && !key.match?(/[\r\n\x00]/) &&
          key.match?(/\A(?:ssh|ecdsa|sk)-[^[:space:]]+[ \t]+[A-Za-z0-9+\/=]+(?:[ \t]|\z)/) &&
          !key.split.first.end_with?("-cert-v01@openssh.com")
        _, _, status = Open3.capture3("ssh-keygen", "-l", "-f", "-", stdin_data: key + "\n")
        next if status.success?
      end
      raise "authorized_keys entry #{index + 1} must be a single valid OpenSSH public-key line"
    end
  end
end

patterns = {
  hostname: /\A[A-Za-z0-9:][A-Za-z0-9._:-]*\z/,
  user: /\A[A-Za-z0-9_][A-Za-z0-9_.-]*\z/
}
options = {
  hostname: "HostName",
  user: "User",
  port: "Port",
  identity_file: "IdentityFile",
  certificate_file: "CertificateFile"
}
aliases = {}
params[:hosts].each do |name, settings|
  name = name.to_s.downcase
  unless name.match?(/\A[A-Za-z0-9_][A-Za-z0-9_.-]*\z/) && !aliases.key?(name)
    raise "hosts must have distinct literal SSH aliases"
  end
  unless settings.is_a?(Hash)
    raise "hosts entry #{name} must be a mapping of SSH settings"
  end
  settings = settings.transform_keys(&:to_sym)
  unless (settings.keys - options.keys).empty? && settings.key?(:hostname)
    raise "hosts entry #{name} requires hostname and only accepts #{options.keys.join(', ')}"
  end
  aliases[name] = settings
end

sections = aliases.sort.map do |name, settings|
  lines = ["Match originalhost #{name}"]
  options.each do |key, option|
    next unless settings.key?(key)

    value = settings.fetch(key)
    label = "hosts entry #{name} #{key}"
    if patterns.key?(key)
      unless value.is_a?(String) && value.match?(patterns.fetch(key))
        raise "#{label} must be a single SSH #{key}"
      end
    elsif key == :port
      unless value.is_a?(Integer) && (1..65535).cover?(value)
        raise "#{label} must be an integer in 1..65535"
      end
    else
      value = path_argument.call(value, label)
    end
    lines << "  #{option} #{value}"
  end
  lines << "  IdentitiesOnly yes" if settings.key?(:identity_file)
  lines.join("\n")
end

if default_identity
  # OpenSSH accumulates identities. Match the original alias even on the final pass.
  exclusions = aliases.keys.sort.filter_map { |name| "!#{name}" if aliases[name].key?(:identity_file) }
  pattern = (["*"] + exclusions).join(",")
  sections << "Match originalhost #{pattern}\n  IdentityFile #{default_identity}\n  IdentitiesOnly yes"
end

packages "openssh"
if !sections.empty? || !identity_secret.nil? || !authorized_keys.nil?
  directory "~/.ssh", mode: 0o700
end
unless sections.empty?
  file "~/.ssh/config", content: sections.join("\n\n") + "\n", mode: 0o600
end
unless identity_secret.nil?
  file identity_file, content: secret(identity_secret), mode: 0o600
end
unless authorized_keys.nil?
  file "~/.ssh/authorized_keys", content: authorized_keys.uniq.map { |key| key + "\n" }.join, mode: 0o600
end
