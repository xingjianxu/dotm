scope :user

param :package, default: "pi-coding-agent-bin", values: ["pi-coding-agent-bin", nil]
param :providers, merge: :by_key, default: {}
param :extra_config, merge: :by_key, default: {}

text = lambda do |value, label|
  validate.extra_lines([value], label)
  raise "#{label} must not be blank" if value.strip.empty?
  value
end

endpoint = lambda do |url, label|
  match = %r{\A(https?)://(?:\[([0-9A-Fa-f:]+)\]|([A-Za-z0-9.-]+))(?::([0-9]{1,5}))?(?:/[A-Za-z0-9._~!$&'()*+,;=:@%/-]*)?\z}.match(url) if String === url
  raise "#{label} requires an API URL without credentials, query or fragment" unless match && !url.match?(/%(?![0-9a-fA-F]{2})/)

  scheme, ipv6, host, port = match.captures
  if ipv6 || host.match?(/\A[0-9.]+\z/)
    validate.ip(ipv6 || host, label)
  else
    validate.hostname(host, label)
  end
  validate.port(port.to_i, label) if port
  unless scheme == "https" || %w[localhost 127.0.0.1 ::1].include?(ipv6 || host)
    raise "#{label} requires HTTPS outside loopback"
  end
end

levels = %w[off minimal low medium high xhigh max]
validate.keyed_entries(params[:extra_config], "extra_config")
settings = validate.extra_json(params[:extra_config])
settings.each do |key, value|
  label = "extra_config #{key}"
  case key
  when "defaultProvider", "defaultModel", "theme" then text.call(value, label)
  when "defaultThinkingLevel" then validate.enum(value, levels, label)
  when "enabledModels" then validate.list(value, label, &text)
  when "hideThinkingBlock" then validate.bool(value, label)
  when "quietStartup" then validate.enum(value, [true, false, "header"], label)
  else raise "unsupported #{label}"
  end
end

# Pi accepts the same metadata in models and modelOverrides, but only new
# model definitions can supply a protocol or a different endpoint.
metadata = %w[name reasoning thinkingLevelMap input cost contextWindow maxTokens compat]
connection = %w[api baseUrl]
check_common = lambda do |entry, label|
  text.call(entry["name"], "#{label} name") if entry.key?("name")
  if entry.key?("api") && !text.call(entry["api"], "#{label} api").match?(/\A[a-z0-9][a-z0-9._-]*\z/)
    raise "#{label} api must be a Pi protocol ID"
  end
  endpoint.call(entry["baseUrl"], "#{label} baseUrl") if entry.key?("baseUrl")
  if entry.key?("compat")
    compat = validate.keyed_entries(entry["compat"], "#{label} compat", case_insensitive: false)
    compat.each do |key, value|
      case key
      when /\A(?:supports|requires|send|allow|force)[A-Z]/, "zaiToolStream"
        validate.bool(value, "#{label} compat #{key}")
      when "maxTokensField" then validate.enum(value, %w[max_tokens max_completion_tokens], label)
      when "thinkingFormat"
        formats = %w[openai openrouter deepseek ant-ling together baseten zai qwen chat-template qwen-chat-template string-thinking]
        validate.enum(value, formats, "#{label} compat thinkingFormat")
      else raise "unsupported #{label} compat #{key}"
      end
    end
  end
end
check_model = lambda do |model, label, override|
  allowed = override ? metadata : metadata + connection + ["id"]
  validate.mapping(model, allowed, label)
  check_common.call(model, label)
  validate.bool(model["reasoning"], "#{label} reasoning") if model.key?("reasoning")
  %w[contextWindow maxTokens].each do |key|
    next unless model.key?(key)
    raise "#{label} #{key} must be a positive integer" unless Integer === model[key] && model[key].positive?
  end
  if model.key?("input")
    validate.list(model["input"], "#{label} input") { |item, field| validate.enum(item, %w[text image], field) }
  end
  if model.key?("thinkingLevelMap")
    validate.mapping(model["thinkingLevelMap"], levels, "#{label} thinkingLevelMap").each_value do |value|
      text.call(value, label) unless value.nil?
    end
  end
  if model.key?("cost")
    rates = %w[input output cacheRead cacheWrite]
    cost = validate.mapping(model["cost"], rates + ["imageOutput"], "#{label} cost", required: override ? [] : rates)
    cost.each_value do |rate|
      raise "#{label} invalid cost" unless Numeric === rate && rate >= 0
    end
  end
end

entries = validate.keyed_entries(params[:providers], "providers", case_insensitive: false)
providers = {}
entries.each do |id, options|
  raise "invalid Pi provider ID" unless id.match?(/\A[a-z0-9][a-z0-9._-]*\z/)
  next if options.nil?

  label = "providers #{id}"
  fields = %w[name api_key_secret authHeader models modelOverrides compat] + connection
  validate.mapping(options, fields, label, required: [:api_key_secret])
  provider = validate.extra_json(options, label)
  key = validate.secret_name(provider.delete("api_key_secret"), "#{label} api_key_secret")
  check_common.call(provider, label)
  validate.bool(provider["authHeader"], "#{label} authHeader") if provider.key?("authHeader")
  if provider.key?("models")
    ids = validate.list(provider["models"], "#{label} models", uniq: false) do |model, field|
      check_model.call(model, field, false)
      text.call(model["id"], "#{field} id")
    end
    raise "#{label} has duplicate model IDs" unless ids.uniq == ids
  end
  if provider.key?("modelOverrides")
    overrides = validate.keyed_entries(provider["modelOverrides"], "#{label} modelOverrides", case_insensitive: false)
    overrides.each do |name, model|
      text.call(name, "#{label} modelOverrides ID")
      check_model.call(model, "#{label} modelOverrides #{name}", true)
    end
  end
  provider["apiKey"] = secret(key, format: :json_string)
  providers[id] = provider
end

configure = !providers.empty? || !settings.empty?
unless params[:package].nil?
  aur_packages params[:package]
  packages "python" if configure
end

if configure
  home = "~/.pi/agent"
  directory "~/.pi", mode: 0o700
  directory home, mode: 0o700
  check = ["/usr/bin/python", "-I", "-c", resource_text("validate.py")]
  unless providers.empty?
    file "#{home}/models.json", mode: 0o600, content: json_content({"providers" => providers}),
      validate: [*check, "models", "%s"]
  end
  unless settings.empty?
    file "#{home}/settings.json", mode: 0o600, content: json_content({}, merge: settings),
      validate: [*check, "settings", "%s"]
  end
end
