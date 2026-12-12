scope :user

param :package, default: "openai-codex", values: ["openai-codex", nil]
param :access, default: :full, values: [:full, :workspace, :read_only]
param :api_key_secret
param :chatgpt_auth_secret
param :default_auth, values: [:api_key, :chatgpt, nil]
param :extra_config

api_key = params[:api_key_secret]
chatgpt = params[:chatgpt_auth_secret]
validate.secret_name(api_key, "api_key_secret") unless api_key.nil?
validate.secret_name(chatgpt, "chatgpt_auth_secret") unless chatgpt.nil?
auth = params[:default_auth]
auth ||= :api_key if api_key
auth ||= :chatgpt if chatgpt
raise "default_auth :api_key requires api_key_secret" if auth == :api_key && !api_key
raise "default_auth :chatgpt requires chatgpt_auth_secret" if auth == :chatgpt && !chatgpt

extras = {}
comments = []
validate.extra_lines(params[:extra_config]).each do |line|
  text = line.strip
  next if text.empty?
  if text.start_with?("#")
    comments << text
    next
  end

  match = /\A(model|model_reasoning_effort|web_search)[ \t]*=[ \t]*(["'])([A-Za-z0-9._:\/-]+)\2(?:[ \t]+#.*)?\z/.match(text)
  raise "extra_config accepts only quoted model, model_reasoning_effort and web_search assignments" unless match
  key, value = match[1], match[3]
  raise "extra_config contains duplicate #{key}" if extras.key?(key)
  extras[key] = %Q(#{key} = "#{value}")
end

unless params[:package].nil?
  packages params[:package]
  packages "python"
end

home = "~/.codex"
private_dir = "#{home}/dotm"
directory home, mode: 0o700
directory private_dir, mode: 0o700 if auth

sandbox, approval = {
  full: ["danger-full-access", "never"],
  workspace: ["workspace-write", "on-request"],
  read_only: ["read-only", "on-request"]
}.fetch(params[:access])
header = "# Managed by dotm (builtin/dev/codex)"
api_provider = <<~'TOML'.chomp
  [model_providers.dotm-api]
  name = "OpenAI API"
  base_url = "https://api.openai.com/v1"
  wire_api = "responses"

  [model_providers.dotm-api.auth]
  command = "/bin/sh"
  args = ["-c", 'exec /usr/bin/cat "$HOME/.codex/dotm/api-key"']
TOML
check = ["/usr/bin/python", "-I", "-c", resource_text("credentials.py")]
write_config = lambda do |name, lines, operation|
  file "#{home}/#{name}", content: [header, *lines].join("\n") + "\n", mode: 0o600,
    validate: [*check, operation, "%s"]
end

lines = [%Q(sandbox_mode = "#{sandbox}"), %Q(approval_policy = "#{approval}")]
lines << 'cli_auth_credentials_store = "file"' if chatgpt
lines << %Q(model_provider = "#{auth == :api_key ? "dotm-api" : "openai"}") if auth
lines.concat(comments).concat(extras.sort.map(&:last))
lines.concat(["", api_provider]) if auth == :api_key
write_config.call("config.toml", lines, chatgpt ? "config-chatgpt" : "config")

if api_key
  file "#{private_dir}/api-key", content: secret(api_key), mode: 0o600,
    validate: ["/usr/bin/python", "-I", "-c",
      'import pathlib, re, sys; sys.exit(re.fullmatch(rb"[!-~]+(?:\r?\n)?", pathlib.Path(sys.argv[1]).read_bytes()) is None)', "%s"]
  write_config.call("dotm-api.config.toml", ['model_provider = "dotm-api"', "", api_provider], "profile")
end
if chatgpt
  seed = "#{private_dir}/chatgpt-auth.seed"
  file seed, content: secret(chatgpt), mode: 0o600, validate: [*check, "seed", "%s"]
  write_config.call("dotm-chatgpt.config.toml", ['model_provider = "openai"'], "profile")
  action "initialize-codex-chatgpt", watch: [seed, "#{home}/config.toml"], command: [*check, "initialize"]
end
