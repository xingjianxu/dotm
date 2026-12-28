scope :user

param :package, default: "fish", values: ["fish", nil]
param :config_dir, default: "~/.config/fish"
param :env, merge: :by_key, default: {}
param :path_prepend, default: "~/.local/bin"
param :aliases, merge: :by_key, default: {}
param :abbreviations, merge: :by_key, default: {}
param :shortcuts, default: true, values: [true, false]
param :greeting
param :integrations, merge: :by_key, default: {}
param :tool_integrations, default: {}
param :plugins, merge: :by_key, default: {}
param :as_login_shell, default: false, values: [true, false]
param :functions, merge: :by_key, default: {}
param :completions, merge: :by_key, default: {}
param :extra_config

config_dir = params[:config_dir]
unless String === config_dir && config_dir.valid_encoding? &&
    config_dir.match?(%r{\A~?/(?:[^/[:cntrl:]]+/)*[^/[:cntrl:]]+\z}) &&
    (config_dir.split("/") & [".", ".."]).empty?
  raise "config_dir must be an absolute or ~/ directory path without empty, '.' or '..' components"
end

quote = lambda do |value|
  "'" + value.gsub(/[\\']/) { |character| "\\#{character}" } + "'"
end

# Fish names are case-sensitive. Keep their spelling when merging and sorting entries.
entries = lambda do |parameter, name_pattern|
  map = validate.keyed_entries(params.fetch(parameter), parameter.to_s, case_insensitive: false)
  map.each_key do |name|
    raise "invalid #{parameter} name #{name.inspect}" unless name.match?(name_pattern)
  end
  map.sort.to_h
end

command_name = /\A[A-Za-z0-9_][A-Za-z0-9_.+-]*\z/
environment = entries.call(:env, /\A[A-Za-z_][A-Za-z0-9_]*\z/).compact
aliases = entries.call(:aliases, command_name).compact
custom_abbreviations = entries.call(:abbreviations, /\A[^[:space:][:cntrl:]]+\z/)
custom_functions = entries.call(:functions, command_name)
completions = entries.call(:completions, command_name).compact

conflicts = aliases.keys & custom_functions.compact.keys
raise "aliases and functions share the names #{conflicts.inspect}" unless conflicts.empty?

plugins = validate.mapping(params[:plugins], [:autopair, :systemd], "plugins")
plugins.compact.each { |name, enabled| validate.bool(enabled, "plugins #{name}") }

bundled_abbreviations = {}
bundled_functions = {}
if params[:shortcuts]
  bundled_abbreviations.merge!(".." => "cd ..", "..." => "cd ../..", "md" => "mkdir -p", "se" => "sudoedit")
  bundled_functions["take"] = { script: <<~'FISH' }
    function take --description 'Create a directory and set CWD'
        mkdir -p -- "$argv[1]"; and cd -- "$argv[1]"
    end
  FISH
end

if plugins[:systemd]
  bundled_abbreviations.merge!("sc" => "systemctl", "scu" => "systemctl --user",
                               "jr" => "journalctl", "jru" => "journalctl --user")
  bundled_functions["systemctl"] = { script: resource_text("plugins/systemd/systemctl.fish") }
end

autopair_init = nil
if plugins[:autopair]
  license = resource_text("plugins/autopair/LICENSE.md").lines(chomp: true).map { |line| "# #{line}".rstrip }.join("\n")
  autopair_init = "#{license}\n\n#{resource_text('plugins/autopair/autopair.fish')}"
  %w[_autopair_backspace _autopair_insert_left _autopair_insert_right _autopair_insert_same _autopair_tab].each do |name|
    bundled_functions[name] = { script: "#{license}\n\n#{resource_text("plugins/autopair/#{name}.fish")}" }
  end
end

explicit_commands = aliases.keys | custom_functions.compact.keys
abbreviations = bundled_abbreviations.except(*explicit_commands).merge(custom_abbreviations).compact.sort.to_h
functions = bundled_functions.except(*aliases.keys).merge(custom_functions).compact.sort.to_h

reserved = %w[_ and argparse begin break builtin case command continue else end eval exec for
              function if not or read return set status string switch test time while]
[[:aliases, aliases], [:functions, functions]].each do |parameter, mapping|
  invalid = mapping.keys & reserved
  raise "#{parameter} cannot use reserved Fish function names #{invalid.inspect}" unless invalid.empty?
end

# Fish manages these variables internally. umask is writable but cannot be exported.
non_exportable = %w[FISH_VERSION PWD SHLVL _ __fish_bin_dir __fish_cache_dir __fish_config_dir
                    __fish_data_dir __fish_help_dir __fish_man_dir __fish_sysconf_dir
                    __fish_user_data_dir fish_kill_signal fish_killring fish_pid fish_terminal_color_theme
                    history hostname pipestatus status status_generation umask version]
lines = environment.map do |name, value|
  raise "env cannot assign Fish-managed variable #{name}" if non_exportable.include?(name)
  text = validate.extra_lines([value], "env #{name}").first
  "set -gx #{name} #{quote.call(text)}"
end

unless params[:path_prepend].nil?
  paths = validate.list(params[:path_prepend], "path_prepend", allow_single: true) do |path, label|
    unless String === path && path.valid_encoding? && path.start_with?("/", "~/") && !path.match?(/[:[:cntrl:]]/)
      raise "#{label} must be an absolute or ~/ directory without colons or control characters"
    end
    path.start_with?("~/") ? "~/" + quote.call(path.delete_prefix("~/")) : quote.call(path)
  end
  lines << "fish_add_path --path --move --prepend -- #{paths.join(' ')}"
end

interactive = []
tool_integrations = validate.mapping(params[:tool_integrations], [:fzf, :zoxide], "tool_integrations")
tool_integrations.compact.each { |tool, enabled| validate.bool(enabled, "tool_integrations #{tool}") }
integrations = tool_integrations.merge(validate.mapping(params[:integrations], [:fzf, :zoxide], "integrations"))
integrations.compact.each { |tool, enabled| validate.bool(enabled, "integrations #{tool}") }
if integrations[:fzf]
  interactive.concat(["if command -q fzf", "    command fzf --fish | source", "end"])
end
if integrations[:zoxide]
  # Native command setup erases existing z/zi abbreviations and completions.
  interactive << "if command -q zoxide"
  interactive << "    command zoxide init fish --no-cmd | source"
  %w[z zi].each do |name|
    function = "__zoxide_#{name}"
    interactive << "    if builtin functions --query #{function}"
    interactive << "        and not builtin functions --query #{name}"
    interactive << "        and not builtin abbr --query #{name}"
    interactive << "        and not command -q #{name}"
    interactive << "        function #{name} --wraps #{function}"
    interactive << "            #{function} $argv"
    interactive << "        end"
    interactive << "    end"
  end
  interactive << "end"
end
interactive.concat(validate.extra_lines(autopair_init, "autopair initialization"))
unless params[:greeting].nil?
  greeting = validate.extra_lines([params[:greeting]], "greeting").first
  interactive << "set -g fish_greeting #{quote.call(greeting)}"
end

command_text = lambda do |value, label|
  text = validate.extra_lines([value], label).first
  raise "#{label} must not be blank" if text.strip.empty?
  text
end

# Keep the command body visible to fish --no-execute. Native alias constructs a function
# from a quoted string at startup, after the candidate file has passed its syntax check.
aliases.each do |name, value|
  body = command_text.call(value, "aliases #{name}")
  words = body.split
  self_wrap = words.first == name
  definition = "function #{name}"
  definition << " --wraps #{quote.call(body)}" unless self_wrap || words.last == name
  interactive << "#{definition} --description #{quote.call("alias #{name} #{body}")}"
  if self_wrap
    interactive << "    if builtin -q -- #{name}"
    # Fish rejects a literal unknown builtin even inside an untaken branch.
    tail = body.lstrip.delete_prefix(name)
    interactive << "        set -l __dotm_builtin_name #{name}"
    interactive << "        builtin $__dotm_builtin_name#{tail} $argv"
    interactive << "    else"
    interactive << "        command #{body} $argv"
    interactive << "    end"
  else
    interactive << "    #{body} $argv"
  end
  interactive << "end"
end
abbreviations.each do |name, value|
  expansion = command_text.call(value, "abbreviations #{name}")
  interactive << "builtin abbr --add -- #{quote.call(name)} #{quote.call(expansion)}"
end
unless interactive.empty?
  lines << "if status is-interactive"
  lines.concat(interactive.map { |line| "    #{line}" })
  lines << "end"
end

extra = validate.extra_lines(params[:extra_config])
lines.concat(extra) if !lines.empty? || extra.any? { |line| !line.strip.empty? }

packages params[:package] unless params[:package].nil?
if param_provided?(:as_login_shell)
  if params[:as_login_shell]
    login_shell default("/usr/bin/fish"), on_withdrawal: "/usr/bin/bash"
  else
    login_shell default(nil)
  end
end

write_script = lambda do |path, script|
  content = "# Managed by dotm (builtin/shell/fish)\n#{script}"
  content << "\n" unless content.end_with?("\n")
  file "#{config_dir}/#{path}", content: content, owner: target_user, mode: 0o600,
    validate: ["/usr/bin/fish", "--no-config", "--no-execute", "%s"]
end

write_script.call("conf.d/50-dotm.fish", lines.join("\n")) unless lines.empty?

script_text = lambda do |value, label|
  raise "#{label} must be a Fish script string" unless String === value
  text = value.delete_prefix("\uFEFF")
  validate.extra_lines(text.gsub("\r\n", "\n"), label)
  raise "#{label} must not be blank" if text.strip.empty?
  text
end
functions.each do |name, value|
  label = "functions #{name}"
  if Hash === value
    definition = validate.mapping(value, [:script], label, required: [:script])
    script = script_text.call(definition.fetch(:script), label)
  else
    body = script_text.call(value, label)
    script = "function #{name}\n#{body}"
    script << "\n" unless script.end_with?("\n")
    script << "end\n"
  end
  write_script.call("functions/#{name}.fish", script)
end
completions.each do |name, value|
  write_script.call("completions/#{name}.fish", script_text.call(value, "completions #{name}"))
end
