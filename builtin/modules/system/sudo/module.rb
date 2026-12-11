scope :system

param :dropin, default: "dotm"
param :rules, merge: :by_key, default: {}
param :defaults, merge: :by_key, default: {}
param :package, default: "sudo", values: ["sudo", nil]
param :extra_config

dropin = params[:dropin]
if String === dropin && dropin.match?(/\A[0-9]/)
  raise "dropin must not include a numeric prefix; system/sudo adds 50-"
end
unless String === dropin && dropin.match?(/\A[A-Za-z][A-Za-z0-9_-]*\z/)
  raise "dropin must start with a letter and contain only letters, digits, underscores or hyphens"
end

defaults = validate.keyed_entries(params[:defaults], "defaults").sort.filter_map do |key, value|
  label = "defaults #{key}"
  unless %w[env_keep timestamp_timeout passwd_tries pwfeedback use_pty insults secure_path].include?(key)
    raise "unknown defaults key #{key.inspect}"
  end
  next if value.nil?

  case key
  when "env_keep"
    names = validate.list(value, label, allow_single: true) do |name, entry|
      unless String === name && name.match?(/\A[A-Za-z_][A-Za-z0-9_]*\z/)
        raise "#{entry} must be an environment variable name"
      end
      name
    end
    %(Defaults env_keep += "#{names.join(' ')}")
  when "timestamp_timeout"
    raise "#{label} must be an integer >= -1" unless Integer === value && value >= -1
    "Defaults #{key}=#{value}"
  when "passwd_tries"
    raise "#{label} must be an integer in 1..10" unless Integer === value && (1..10).cover?(value)
    "Defaults #{key}=#{value}"
  when "secure_path"
    unless String === value && !value.empty? && !value.match?(/[[:space:][:cntrl:]"'\\]/) &&
        value.split(":", -1).all? { |path| path.start_with?("/") }
      raise "#{label} must be a colon-separated list of absolute paths without whitespace, quotes, backslashes or control characters"
    end
    %(Defaults #{key}="#{value}")
  else
    "Defaults #{validate.bool(value, label) ? key : "!#{key}"}"
  end
end

host_token = /\A[A-Za-z0-9][A-Za-z0-9._-]*\z/
command_path = %r{\A/[^[:space:][:cntrl:],:=\\#"]+\z}

render_run_as = lambda do |value, label|
  case value
  when :all
    return "ALL:ALL"
  when String
    parts = value.split(":", -1)
    return parts.map { |name| validate.unix_name(name, label) }.join(":") if (1..2).cover?(parts.length)
  when Hash
    mapping = validate.mapping(value, [:user, :group], label).compact
    user, group = mapping.transform_values do |name|
      name == :all ? "ALL" : validate.unix_name(name, label)
    end.values_at(:user, :group)
    return "#{user}:#{group}" if group
    return user if user
  end
  raise "#{label} must name a valid user, user:group, or a mapping of user and group"
end

render_commands = lambda do |value, label|
  return "ALL" if value == :all

  validate.list(value, label, allow_single: true) do |command, entry|
    path, args = if Hash === command
      validate.mapping(command, [:path, :args], entry).values_at(:path, :args)
    else
      [command, nil]
    end
    unless String === path && path.match?(command_path)
      raise "#{entry} requires a valid absolute path"
    end
    next path if args.nil?
    next %(#{path} "") if args == "" || args == []
    escaped = validate.list(args, "#{entry} args", uniq: false) do |arg, arg_label|
      unless String === arg && !arg.empty? && !arg.match?(/[[:cntrl:]]/)
        raise "#{arg_label} must be a nonempty string without control characters"
      end
      arg.gsub(/[\\,:=#[:space:]]/) { |char| "\\#{char}" }
    end
    "#{path} #{escaped.join(' ')}"
  end.join(", ")
end

tags = [:nopasswd, :setenv, :noexec]
rule_keys = [:user, :group, :hosts, :run_as, :commands, :priority] + tags
rules = validate.keyed_entries(params[:rules], "rule").filter_map do |name, value|
  raise "invalid rule key #{name.inspect}" unless name.match?(/\A[A-Za-z0-9_][A-Za-z0-9_-]*\z/)
  next if value.nil?

  label = "rule #{name.inspect}"
  rule = validate.mapping(value, rule_keys, label, required: [:commands])
  if rule.key?(:user) == rule.key?(:group)
    raise "#{label} must specify exactly one of user or group"
  end
  who = rule.key?(:user) ? :user : :group
  principals = validate.list(rule[who], "#{label} #{who}", allow_single: true) do |principal, entry|
    validate.unix_name(principal, entry)
  end
  principals = principals.map { |group| "%#{group}" } if who == :group
  hosts = rule.fetch(:hosts, :all)
  hosts = if hosts == :all
    ["ALL"]
  else
    validate.list(hosts, "#{label} hosts", allow_single: true) do |host, entry|
      unless String === host && host != "ALL" && host.match?(host_token)
        raise "#{entry} must be a literal host name"
      end
      host
    end
  end
  run_as = render_run_as.call(rule.fetch(:run_as, :all), "#{label} run_as")
  rendered_tags = tags.filter_map do |tag|
    "#{tag.to_s.upcase}:" if validate.bool(rule.fetch(tag, false), "#{label} #{tag}")
  end
  commands = render_commands.call(rule[:commands], "#{label} commands")
  priority = rule.fetch(:priority, 50)
  unless Integer === priority && (0..99).cover?(priority)
    raise "#{label} priority must be an integer in 0..99"
  end
  spec = (rendered_tags + [commands]).join(" ")
  [priority, name, "#{principals.join(', ')} #{hosts.join(', ')}=(#{run_as}) #{spec}"]
end

extra_lines = validate.extra_lines(params[:extra_config], "extra_config")
lines = ["# Managed by dotm (builtin/system/sudo)"] + defaults + rules.sort.map(&:last) + extra_lines
packages params[:package] unless params[:package].nil?
directory "/etc/sudoers.d", owner: "root", group: "root", mode: 0o750
file "/etc/sudoers.d/50-#{dropin}", content: lines.join("\n") + "\n",
     owner: "root", group: "root", mode: 0o440, validate: ["/usr/bin/visudo", "-cf", "%s"]
