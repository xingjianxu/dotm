scope :system

param :package, default: "openssh", values: ["openssh", nil]
param :hosts, merge: :by_key, default: {}
param :extra_config

path_argument = lambda do |path, label|
  unless path.is_a?(String) && path.match?(%r{\A(?:~/|/)[^[:cntrl:]"\\]+\z}) && !path.include?('${')
    raise "#{label} must be a literal absolute path or start with ~/, without environment substitutions, control characters, quotes or backslashes"
  end
  %("#{path.gsub("%", "%%")}")
end

extra_lines = validate.extra_lines(params[:extra_config], "extra_config")
# Validate the standalone fragment without reading external configs or running Match commands.
extra_lines.each do |line|
  next if line.match?(/\A[ \t]*(?:#|\z)/)

  directive = line[/\A[ \t]*([A-Za-z][A-Za-z0-9]*)(?=[ \t=]|\z)/, 1]
  if directive.nil? || %w[include match ignoreunknown].include?(directive.downcase)
    raise "network/ssh extra_config requires literal directives and does not accept Include, Match or IgnoreUnknown"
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

packages params[:package] unless params[:package].nil?
sections << (["Match all"] + extra_lines).join("\n") unless extra_lines.empty?
unless sections.empty?
  # End with an unconditional block so the configuration can be included before other fragments.
  content = "# Managed by dotm (builtin/network/ssh)\n#{sections.join("\n\n")}\n\nMatch all\n"
  directory "/etc/ssh/ssh_config.d", mode: 0o755, owner: "root", group: "root"
  file "/etc/ssh/ssh_config.d/50-dotm.conf", content: content, mode: 0o644, owner: "root", group: "root",
    validate: ["/usr/bin/ssh", "-G", "-o", "CanonicalizeHostname=no", "-F", "%s", "dotm-check.invalid"]
end
