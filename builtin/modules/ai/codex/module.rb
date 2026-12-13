scope :user

param :package, default: "openai-codex", values: ["openai-codex", nil]
param :access, default: :full, values: [:full, :workspace, :read_only]
param :api_key_secret
param :chatgpt_auth_secret
param :default_auth, values: [:api_key, :chatgpt, nil]
param :multi_agent, default: true
param :worker_model, default: "gpt-6.2-sol"
param :explorer_model, default: "gpt-6-luna"
param :extra_config

multi_agent = validate.bool(params[:multi_agent], "multi_agent")
model_id = /[A-Za-z0-9._:\/-]+/
[:worker_model, :explorer_model].each do |name|
  if multi_agent
    value = params[name]
    unless String === value && /\A#{model_id}\z/.match?(value)
      raise "#{name} must be a nonempty model identifier using only ASCII letters, digits, and ._:/-"
    end
  elsif param_provided?(name)
    raise "#{name} requires multi_agent: true"
  end
end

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

  match = /\A(model|model_reasoning_effort|web_search)[ \t]*=[ \t]*(["'])(#{model_id})\2(?:[ \t]+#.*)?\z/.match(text)
  raise "extra_config accepts only quoted model, model_reasoning_effort and web_search assignments" unless match
  key, value = match[1], match[3]
  raise "extra_config contains duplicate #{key}" if extras.key?(key)
  extras[key] = value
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
header = "# Managed by dotm (builtin/ai/codex)"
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
if multi_agent
  extras["model"] ||= "gpt-6.3-astra"
  extras["model_reasoning_effort"] ||= "xhigh"
  lines << %Q(review_model = "#{extras.fetch("model")}")
  lines << 'plan_mode_reasoning_effort = "xhigh"'
end
lines.concat(comments).concat(extras.sort.map { |key, value| %Q(#{key} = "#{value}") })
if multi_agent
  lines.concat(["", <<~TOML.chomp])
    [agents]
    enabled = true
    max_concurrent_threads_per_session = 6
    default_subagent_model = "#{params[:worker_model]}"
    default_subagent_reasoning_effort = "xhigh"
  TOML
end
lines.concat(["", api_provider]) if api_key
write_config.call("config.toml", lines, chatgpt ? "config-chatgpt" : "config")

if multi_agent
  agents_dir = "#{home}/agents"
  directory agents_dir, mode: 0o700
  role_models = {
    "explorer" => params[:explorer_model],
    "worker" => params[:worker_model],
    "tester" => params[:worker_model],
    "reviewer" => extras.fetch("model")
  }
  role_models.each do |role, model|
    file "#{agents_dir}/#{role}.toml",
      content: template("agents/#{role}.toml.erb", header: header, model: model),
      mode: 0o600, validate: [*check, "agent", "%s", role]
  end
  file "#{home}/AGENTS.md", content: "#{header}\n\n#{resource_text("instructions.md")}", mode: 0o600
end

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
  action "initialize-codex-chatgpt", watch: [seed, "#{home}/config.toml"], on_install: :run, command: [*check, "initialize"]
end
