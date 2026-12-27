scope :user

tools = %w[cmake ninja just jq shellcheck shfmt uv]
param :package, default: tools
param :rust, default: {}
param :js, default: {}
param :git, default: {}
param :gh, default: {}

if dsl_v2?
  options = param_provided?(:package) ? {package: params[:package]} : {}
  use_module "dev/tools", **options
elsif !params[:package].nil?
  requested = validate.list(params[:package], "package", allow_single: true) do |name, label|
    validate.enum(name, tools, label)
  end
  packages requested.sort
end

options = lambda do |name|
  validate.keyed_entries(params[name], name.to_s, case_insensitive: false).transform_keys(&:to_sym)
end

use_module "dev/rust", **options.call(:rust)
use_module "dev/js", **options.call(:js)
use_module "dev/git", **options.call(:git)
use_module "dev/gh", **options.call(:gh)
