scope :system

tools = %w[ripgrep fd fzf bat eza zoxide]
param :package, merge: :set, default: tools
param :extra_config

unless validate.extra_lines(params[:extra_config]).all? { |line| line.strip.empty? }
  raise "shell/tools only selects packages. Configure individual tools in a module."
end

requested = params[:package]
unless requested.nil?
  requested.each { |name| validate.enum(name, tools, "package entry") }
  packages requested
end

integrations = {}
integrations[:fzf] = true if requested&.include?("fzf")
integrations[:zoxide] = true if requested&.include?("zoxide")
output :fish_integrations, integrations
