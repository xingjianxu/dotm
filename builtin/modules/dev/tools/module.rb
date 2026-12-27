scope :system

tools = %w[cmake ninja just jq shellcheck shfmt uv]
param :package, merge: :set, default: tools
param :extra_config

unless validate.extra_lines(params[:extra_config]).all? { |line| line.strip.empty? }
  raise "dev/tools only selects packages. Configure individual tools in a module."
end

requested = params[:package]
unless requested.nil?
  requested.each { |name| validate.enum(name, tools, "package entry") }
  packages requested
end
