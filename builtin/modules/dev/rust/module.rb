scope :user

param :package, default: "rustup", values: ["rustup", nil]
param :base_devel, default: true, values: [true, false]
param :tools, merge: :set
param :default_toolchain, default: "stable"
param :toolchains, merge: :by_key, default: {}
param :profile, default: :default, values: [:default, :minimal]
param :components, merge: :set, default: ["rust-analyzer", "rust-src"]
param :targets, merge: :set
param :mirror, default: :tuna, values: [:tuna, :official]
param :manage_cargo, default: true, values: [true, false]
param :extra_config

tools = {
  nextest: "cargo-nextest", expand: "cargo-expand", audit: "cargo-audit", deny: "cargo-deny",
  llvm_cov: "cargo-llvm-cov", machete: "cargo-machete", bacon: "bacon", sccache: "sccache",
  mold: "mold", lldb: "lldb", gdb: "gdb", clang: "clang", cmake: "cmake"
}
optional = if params[:tools].nil?
  []
else
  validate.list(params[:tools], "tools", allow_single: true) do |tool, label|
    tools.fetch(validate.enum(tool, tools.keys, label))
  end.sort
end

channel = lambda do |name, label|
  pattern = /\A(?:(?:stable|beta|nightly)(?:-\d{4}-(?:0[1-9]|1[0-2])-(?:0[1-9]|[12]\d|3[01]))?|\d+\.\d+(?:\.\d+)?)\z/
  raise "#{label} requires a Rust channel or version" unless String === name && name.valid_encoding? && name.match?(pattern)
  name
end
names = lambda do |option, value, label|
  next [] if value.nil?

  pattern = option == :targets ? /\A[a-z0-9_]+(?:-[a-z0-9_.]+)+\z/ : /\A[a-z0-9]+(?:[-_][a-z0-9]+)*\z/
  validate.list(value, "#{label}#{option}", allow_single: true) do |name, item|
    raise "#{item} requires a Rust #{option} name" unless String === name && name.valid_encoding? && name.match?(pattern)
    name
  end.sort
end

default = channel.call(params[:default_toolchain], "default_toolchain")
defaults = {profile: params[:profile].to_s}
[:components, :targets].each { |key| defaults[key] = names.call(key, params[key], "") }
chains = {default => defaults}
entries = validate.keyed_entries(params[:toolchains], "toolchains")
params[:toolchains].each_key { |name| channel.call(name, "toolchains key") }
entries.each do |name, options|
  next if options.nil?

  label = "toolchains #{name}"
  overrides = validate.mapping(options, defaults.keys, label)
  config = defaults.dup
  overrides.each do |key, value|
    config[key] = if key == :profile
      validate.enum(value, [:minimal, :default], "#{label} profile").to_s
    else
      names.call(key, value, "#{label} ")
    end
  end
  chains[name] = config
end

extra = validate.extra_lines(params[:extra_config])
raise "extra_config requires manage_cargo" unless params[:manage_cargo] || extra.empty?
section = nil
seen = {}
extra.each do |line|
  text = line.strip
  next if text.empty? || text.start_with?("#")
  if (match = /\A\[(build|net|http|term)\]\z/.match(text))
    section = match[1]
    raise "extra_config repeats [#{section}]" if seen.key?(section)
    seen[section] = true
    next
  end

  match = /\A([a-z]+)\s*=\s*(0|[1-9][0-9]*|true|false)\z/.match(text)
  raise "invalid extra_config Cargo assignment" unless match
  key = "#{section}.#{match[1]}"
  value = match[2]
  valid = case key
  when "build.jobs", "http.timeout" then value.to_i.positive?
  when "net.retry" then value.match?(/\A\d+\z/)
  when "term.verbose" then %w[true false].include?(value)
  end
  raise "invalid extra_config Cargo option" unless valid && !seen.key?(key) && value.to_i <= 2**31 - 1
  seen[key] = true
end

unless params[:package].nil?
  packages params[:package], "python", *optional
  packages "base-devel" if params[:base_devel]
end

# Arch ships the rust-analyzer proxy outside /usr/bin.
if chains.values.any? { |config| config[:components].include?("rust-analyzer") }
  env "PATH", append: "/usr/lib/rustup/bin"
end

tuna = params[:mirror] == :tuna
if tuna
  env "RUSTUP_DIST_SERVER", "https://mirrors.tuna.tsinghua.edu.cn/rustup"
  env "RUSTUP_UPDATE_ROOT", "https://mirrors.tuna.tsinghua.edu.cn/rustup/rustup"
end

helper = ["/usr/bin/python", "-I", "-c", resource_text("rust.py")]
if params[:manage_cargo] && (tuna || !extra.empty?)
  cargo = ["# Managed by dotm (builtin/dev/rust)"]
  if tuna
    index = "sparse+https://mirrors.tuna.tsinghua.edu.cn/crates.io-index/"
    cargo.concat(['[source.crates-io]', 'replace-with = "tuna"', '',
      '[source.tuna]', %Q(registry = "#{index}"), '',
      '[registries.tuna]', %Q(index = "#{index}")])
  end
  directory "~/.cargo", mode: 0o700
  file "~/.cargo/config.toml", mode: 0o600, content: (cargo + extra).join("\n") + "\n",
    validate: [*helper, "cargo", params[:mirror].to_s, "%s"]
end

manifest = "~/.config/dotm/rust-toolchains.json"
toolchain_config = {default_toolchain: default, mirror: params[:mirror].to_s, toolchains: chains}
installation_input :rust_toolchains, toolchain_config
directory "~/.config/dotm", mode: 0o700
file manifest, mode: 0o600,
  content: json_content(toolchain_config),
  validate: [*helper, "check", "%s"]
action "install-rust-toolchains", watch: manifest, on_install: :run, command: [*helper, "install"], timeout: 1800
