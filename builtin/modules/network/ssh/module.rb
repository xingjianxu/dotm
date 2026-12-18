scope :user

param :package, default: "openssh", values: ["openssh", nil]
param :identity_file
param :identity_secret
param :hosts, merge: :by_key, default: {}
param :authorized_keys
param :authorized_keys_files
param :extra_config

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
  unless identity_file&.match?(managed_path) && !reserved_names.include?(identity_file.delete_prefix("~/.ssh/"))
    raise "identity_secret requires identity_file to name a private-key file directly under ~/.ssh"
  end
end

authorized_keys = params[:authorized_keys]
authorized_keys_files = params[:authorized_keys_files]
if !authorized_keys.nil? && !authorized_keys_files.nil?
  raise "authorized_keys and authorized_keys_files are mutually exclusive"
end

if !authorized_keys_files.nil?
  authorized_keys = validate.list(authorized_keys_files, "authorized_keys_files", allow_single: true) do |path, label|
    key = workspace_resource_text(path).gsub(/\A[[:space:]]+|[[:space:]]+\z/, "")
    validate.openssh_public_key(key, "#{label} (#{path.inspect})")
  end
elsif !authorized_keys.nil?
  authorized_keys = validate.list(authorized_keys, "authorized_keys", allow_single: true, allow_empty: true) do |key, label|
    validate.openssh_public_key(key, label)
  end
end
extra_lines = validate.extra_lines(params[:extra_config], "extra_config")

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
aliases = validate.keyed_entries(params[:hosts], "hosts", case_insensitive: true).filter_map do |name, settings|
  next if settings.nil?

  unless name.match?(/\A[A-Za-z0-9_][A-Za-z0-9_.-]*\z/)
    raise "hosts entry #{name} must have a literal SSH alias"
  end
  [name, validate.mapping(settings, options.keys, "hosts entry #{name}", required: [:hostname])]
end.to_h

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
      value = validate.port(value, label)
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

packages params[:package] unless params[:package].nil?
if !sections.empty? || !extra_lines.empty? || !identity_secret.nil? || !authorized_keys.nil?
  directory "~/.ssh", mode: 0o700
end
sections << extra_lines.join("\n") unless extra_lines.empty?
unless sections.empty?
  file "~/.ssh/config", content: "# Managed by dotm (builtin/network/ssh)\n#{sections.join("\n\n")}\n", mode: 0o600
end
unless identity_secret.nil?
  file identity_file, content: secret(identity_secret), mode: 0o600
end
unless authorized_keys.nil?
  file "~/.ssh/authorized_keys", content: authorized_keys.map { |key| key + "\n" }.join, mode: 0o600
end
