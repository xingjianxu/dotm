scope :user

param :package, default: "git", values: ["git", nil]
param :name
param :email
param :editor
param :default_branch
param :aliases, merge: :by_key, default: {}
param :credential_helpers, merge: :by_key, default: {}
param :credentials, merge: :by_key, default: {}
param :extra_config

single_line = lambda do |value, label|
  text = validate.extra_lines([value], label).first
  raise "#{label} must not be blank" if text.strip.empty?

  text
end

branch = params[:default_branch]
unless branch.nil?
  branch = single_line.call(branch, "default_branch")
  invalid_component = branch.split("/", -1).any? do |component|
    component.empty? || component.start_with?(".") || component.end_with?(".lock")
  end
  if invalid_component || branch == "HEAD" || branch.start_with?("-") || branch.end_with?(".") ||
      branch.include?("..") || branch.include?("@{") || branch.match?(/[ \t~^:?*\[\\]/)
    raise "default_branch must be a literal Git branch name"
  end
end

aliases = validate.keyed_entries(params[:aliases], "aliases")
params[:aliases].each_key do |name|
  unless name.to_s.match?(/\A[A-Za-z][A-Za-z0-9-]*\z/)
    raise "aliases key #{name.inspect} must start with an ASCII letter and contain only letters, digits or hyphens"
  end
end

# Quoted Git values preserve spaces and comment characters. Escape its three supported
# metacharacters that can occur in structured values.
escapes = { '"' => '\\"', "\\" => "\\\\", "\t" => "\\t" }
sections = {
  "user" => { "name" => [:name, params[:name]], "email" => [:email, params[:email]] },
  "core" => { "editor" => [:editor, params[:editor]] },
  "init" => { "defaultBranch" => [:default_branch, branch] },
  "alias" => aliases.sort.to_h.transform_values { |value| ["aliases", value] }
}
sections = sections.filter_map do |section, entries|
  lines = entries.filter_map do |key, (label, value)|
    next if value.nil?

    text = single_line.call(value, label).gsub(/["\\\t]/, escapes)
    %(\t#{key} = "#{text}")
  end
  ["[#{section}]", *lines].join("\n") unless lines.empty?
end

host_entries = lambda do |parameter|
  raw = params.fetch(parameter)
  entries = validate.keyed_entries(raw, parameter.to_s)
  # Check the original spelling before using keys folded by keyed_entries.
  raw.each_key { |host| validate.domain(host.to_s, "#{parameter} host") }
  entries
end

credential_parts = host_entries.call(:credentials).sort.flat_map do |host, entry|
  next [] if entry.nil?

  label = "credentials entry #{host}"
  entry = validate.mapping(entry, [:username, :token_secret], label, required: [:username, :token_secret])
  username = single_line.call(entry.fetch(:username), "#{label} username")
  if username.match?(/[[:cntrl:]]/)
    raise "#{label} username must not contain control characters"
  end
  encoded = username.encode(Encoding::UTF_8).gsub(/[^A-Za-z0-9._~-]/) do |character|
    character.bytes.map { |byte| format("%%%02X", byte) }.join
  end
  token_name = validate.secret_name(entry.fetch(:token_secret), "#{label} token_secret")
  ["https://#{encoded}:", secret(token_name, format: :url_userinfo), "@#{host}\n"]
end

helper_names = {
  cache: "cache",
  libsecret: "libsecret",
  store: credential_parts.empty? ? "store" : "store --file ~/.git-credentials",
  none: nil
}
helpers = host_entries.call(:credential_helpers)
default_helper = helpers.delete("default")
helpers = [["default", default_helper], *helpers.sort]
helpers.each do |host, value|
  next if value.nil?

  section = if host == "default"
    "[credential]"
  else
    %([credential "https://#{host}"])
  end
  helper = helper_names.fetch(validate.enum(value, helper_names.keys, "credential_helpers #{host}"))
  lines = [section, %(\thelper = "")]
  lines << %(\thelper = "#{helper}") if helper
  sections << lines.join("\n")
end

extra_lines = validate.extra_lines(params[:extra_config])
first_directive = extra_lines.lazy.map(&:lstrip).find { |line| !line.empty? && !line.start_with?("#", ";") }
if first_directive && !first_directive.start_with?("[")
  raise "extra_config must start with a Git section after any blank or comment lines"
end

packages params[:package] unless params[:package].nil?
if !sections.empty? || first_directive
  sections << extra_lines.join("\n") unless extra_lines.empty?
  file "~/.gitconfig", mode: 0o600,
    content: "# Managed by dotm (builtin/dev/git)\n#{sections.join("\n\n")}\n",
    validate: ["/usr/bin/git", "config", "--file", "%s", "--no-includes", "--name-only", "--list"]
end

unless credential_parts.empty?
  file "~/.git-credentials", content: concat(*credential_parts), mode: 0o600
end
