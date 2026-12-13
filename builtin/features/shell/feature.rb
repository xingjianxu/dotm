scope :user

tools = %w[ripgrep fd fzf bat eza zoxide]
param :package, default: tools
param :fish, default: {}
param :login_shell, default: :fish, values: [:fish, nil]

requested = if params[:package].nil?
  []
else
  validate.list(params[:package], "package", allow_single: true) do |name, label|
    validate.enum(name, tools, label)
  end.sort
end
packages requested unless requested.empty?

fish = validate.keyed_entries(params[:fish], "fish", case_insensitive: false)
               .transform_keys(&:to_sym)
%i[login_shell as_login_shell].each do |key|
  raise "use the shell feature's login_shell parameter instead of fish[:#{key}]" if fish.key?(key)
end

configured = validate.mapping(fish.fetch(:integrations, {}), [:fzf, :zoxide], "fish integrations")
integrations = {}
integrations[:fzf] = true if requested.include?("fzf")
integrations[:zoxide] = true if requested.include?("zoxide")
fish[:integrations] = integrations.merge(configured)
fish[:path_prepend] = "~/.local/bin" unless fish.key?(:path_prepend)
use_module "shell/fish", **fish, as_login_shell: params[:login_shell] == :fish
