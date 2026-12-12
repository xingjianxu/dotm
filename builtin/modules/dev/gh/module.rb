scope :user

param :package, default: "github-cli", values: ["github-cli", nil]
param :credentials, merge: :by_key, default: {}
param :extra_config, merge: :by_key, default: {}

credentials = validate.keyed_entries(params[:credentials], "credentials")
params[:credentials].each_key { |host| validate.domain(host.to_s, "credentials host") }

hosts = credentials.each_with_object({}) do |(host, entry), result|
  # gh resolves GitHub aliases to their canonical host before looking up the token.
  if host.end_with?(".github.com", ".github.localhost") || host.match?(/\..+\.ghe\.com\z/)
    raise "credentials host #{host} must be a canonical GitHub hostname"
  end
  next if entry.nil?

  label = "credentials entry #{host}"
  entry = validate.mapping(entry, [:username, :token_secret], label, required: [:username, :token_secret])
  user = entry.fetch(:username)
  unless String === user && user.valid_encoding? && user.match?(/\A[A-Za-z0-9][A-Za-z0-9_-]*(?:\[bot\])?\z/)
    raise "#{label} username must be a GitHub account name"
  end

  token_name = validate.secret_name(entry.fetch(:token_secret), "#{label} token_secret")
  token = secret(token_name, format: :json_string)
  result[host] = {
    "user" => user,
    "oauth_token" => token,
    "users" => {user => {"oauth_token" => token}}
  }
end

extra_keys = [:editor, :pager, :browser]
validate.mapping(params[:extra_config], extra_keys, "extra_config")
config = validate.extra_json(params[:extra_config])
config.each { |key, value| validate.extra_lines([value], "extra_config #{key}") }

configure = !hosts.empty? || !config.empty?
unless params[:package].nil?
  packages params[:package]
  packages "python" if configure
end

if configure
  home = "~/.config/gh"
  header = "# Managed by dotm (builtin/dev/gh)\n"
  check = ["/usr/bin/python", "-I", "-c", resource_text("validate.py")]
  directory home, mode: 0o700
  unless hosts.empty?
    file "#{home}/hosts.yml", mode: 0o600, content: concat(header, json_content(hosts)),
      validate: [*check, "hosts", "%s"]
  end
  unless config.empty?
    file "#{home}/config.yml", mode: 0o600,
      content: concat(header, json_content({"version" => "1"}, merge: config)),
      validate: [*check, "config", "%s"]
  end
end
