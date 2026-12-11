scope :system

param :dropin, default: "dotm"
param :rules, merge: :by_key, default: {}
param :defaults, merge: :by_key, default: {}
param :package, default: "sudo"

dropin = params[:dropin]
if String === dropin && dropin.match?(/\A[0-9]/)
  raise "dropin must not include a numeric prefix; builtin/sudo adds 50-"
end
unless String === dropin && dropin.match?(/\A[A-Za-z][A-Za-z0-9_-]*\z/)
  raise "dropin must start with a letter and contain only letters, digits, underscores or hyphens"
end

package = params[:package]
raise 'package must be "sudo" or nil' unless package.nil? || package == "sudo"

normalized_entries = lambda do |values, label|
  entries = {}
  values.each do |key, value|
    name = key.to_s.downcase
    raise "duplicate #{label} key #{name.inspect}" if entries.key?(name)
    entries[name] = value
  end
  entries
end

checked_mapping = lambda do |value, keys, label|
  unless Hash === value && value.keys.all? { |key| String === key || Symbol === key }
    raise "#{label} must be a mapping with string or symbol keys"
  end
  result = value.transform_keys(&:to_sym)
  unknown = result.keys - keys
  raise "#{label} has unknown keys: #{unknown.join(', ')}" unless unknown.empty?
  result
end

defaults = normalized_entries.call(params[:defaults], "defaults").sort.filter_map do |key, value|
  label = "defaults #{key}"
  unless %w[env_keep timestamp_timeout passwd_tries pwfeedback use_pty insults secure_path].include?(key)
    raise "unknown defaults key #{key.inspect}"
  end
  next if value.nil?

  case key
  when "env_keep"
    unless Array === value && !value.empty? &&
        value.all? { |name| String === name && name.match?(/\A[A-Za-z_][A-Za-z0-9_]*\z/) }
      raise "#{label} must be a nonempty array of environment variable names"
    end
    %(Defaults env_keep += "#{value.uniq.join(' ')}")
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
    raise "#{label} must be true or false" unless value == true || value == false
    "Defaults #{value ? key : "!#{key}"}"
  end
end

principal = /\A[a-z_][a-z0-9_-]*\$?\z/
host_token = /\A[A-Za-z0-9][A-Za-z0-9._-]*\z/
command_path = %r{\A/[^[:space:][:cntrl:],:=\\#"]+\z}
tokens = lambda do |value, pattern, label|
  items = Array === value ? value : [value]
  unless !items.empty? && items.all? { |item| String === item && item.match?(pattern) }
    raise "#{label} must be a valid name or a nonempty list of valid names"
  end
  items.uniq
end

render_run_as = lambda do |value, label|
  valid_name = ->(name) { String === name && (name == "ALL" || name.match?(principal)) }
  case value
  when String
    parts = value.split(":", -1)
    return value if (1..2).cover?(parts.length) && parts.all?(&valid_name)
  when Hash
    mapping = checked_mapping.call(value, [:user, :group], label)
    user, group = mapping.values_at(:user, :group)
    names = [user, group].compact
    return group ? "#{user}:#{group}" : user if !names.empty? && names.all?(&valid_name)
  end
  raise "#{label} must name a valid user, user:group, or a mapping of user and group"
end

render_commands = lambda do |value, label|
  return "ALL" if value == :all || value == "ALL"
  unless Array === value && !value.empty?
    raise "#{label} must be :all, ALL or a nonempty array of commands"
  end
  value.map do |entry|
    path, args = if Hash === entry
      checked_mapping.call(entry, [:path, :args], label).values_at(:path, :args)
    else
      [entry, nil]
    end
    unless String === path && path.match?(command_path)
      raise "#{label} requires a valid absolute path for each command"
    end
    next path if args.nil?
    next %(#{path} "") if args == "" || args == []
    unless Array === args && args.all? { |arg| String === arg && !arg.empty? && !arg.match?(/[[:cntrl:]]/) }
      raise "#{label} args must be strings without control characters or empty arguments"
    end
    escaped = args.map { |arg| arg.gsub(/[\\,:=#[:space:]]/) { |char| "\\#{char}" } }
    "#{path} #{escaped.join(' ')}"
  end.join(", ")
end

tags = [:nopasswd, :setenv, :noexec]
rule_keys = [:user, :group, :hosts, :run_as, :commands, :priority] + tags
rules = normalized_entries.call(params[:rules], "rule").filter_map do |name, value|
  raise "invalid rule key #{name.inspect}" unless name.match?(/\A[A-Za-z0-9_][A-Za-z0-9_-]*\z/)
  next if value.nil?

  label = "rule #{name.inspect}"
  rule = checked_mapping.call(value, rule_keys, label)
  if rule.key?(:user) == rule.key?(:group)
    raise "#{label} must specify exactly one of user or group"
  end
  who = rule.key?(:user) ? :user : :group
  principals = tokens.call(rule[who], principal, "#{label} #{who}")
  principals = principals.map { |group| "%#{group}" } if who == :group
  hosts = tokens.call(rule.fetch(:hosts, "ALL"), host_token, "#{label} hosts")
  run_as = render_run_as.call(rule.fetch(:run_as, "ALL:ALL"), "#{label} run_as")
  rendered_tags = tags.filter_map do |tag|
    enabled = rule.fetch(tag, false)
    raise "#{label} #{tag} must be true or false" unless enabled == true || enabled == false
    "#{tag.to_s.upcase}:" if enabled
  end
  commands = render_commands.call(rule[:commands], "#{label} commands")
  priority = rule.fetch(:priority, 50)
  unless Integer === priority && (0..99).cover?(priority)
    raise "#{label} priority must be an integer in 0..99"
  end
  spec = (rendered_tags + [commands]).join(" ")
  [priority, name, "#{principals.join(', ')} #{hosts.join(', ')}=(#{run_as}) #{spec}"]
end

lines = ["# Managed by dotm (builtin/sudo)"] + defaults + rules.sort.map(&:last)
packages package unless package.nil?
directory "/etc/sudoers.d", owner: "root", group: "root", mode: 0o750
file "/etc/sudoers.d/50-#{dropin}", content: lines.join("\n") + "\n",
     owner: "root", group: "root", mode: 0o440, validate: ["/usr/bin/visudo", "-cf", "%s"]
