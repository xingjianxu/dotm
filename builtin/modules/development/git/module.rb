scope :user

param :package, default: "git", values: ["git", nil]
param :name
param :email
param :editor
param :default_branch
param :aliases, merge: :by_key, default: {}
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

extra_lines = validate.extra_lines(params[:extra_config])
first_directive = extra_lines.lazy.map(&:lstrip).find { |line| !line.empty? && !line.start_with?("#", ";") }
if first_directive && !first_directive.start_with?("[")
  raise "extra_config must start with a Git section after any blank or comment lines"
end

packages params[:package] unless params[:package].nil?
if !sections.empty? || first_directive
  sections << extra_lines.join("\n") unless extra_lines.empty?
  file "~/.gitconfig", mode: 0o600,
    content: "# Managed by dotm (builtin/development/git)\n#{sections.join("\n\n")}\n",
    validate: ["/usr/bin/git", "config", "--file", "%s", "--no-includes", "--name-only", "--list"]
end
