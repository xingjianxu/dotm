scope :user

param :hostname, required: true
param :timezone, default: "Asia/Shanghai"
param :lang, default: "en_US.UTF-8"
param :locales
param :uid, default: 1000
param :home, default: "/home/#{target_user}"
param :groups, default: %w[wheel dotm]
param :as_login_shell, default: true, values: [true, false]
param :authorized_keys
param :authorized_keys_files
param :ssh_ports
param :ssh_extra_users, default: %w[dotm-deploy]

user = validate.unix_name(target_user, "base feature target user")
raise "base feature cannot use root as its target user" if user == "root"

[:hostname, :timezone, :lang, :home].each do |name|
  raise "#{name} must be a string" unless String === params[name]
end
authorization = params.slice(:authorized_keys, :authorized_keys_files).compact
raise "base feature requires either authorized_keys or authorized_keys_files" if authorization.empty?
raise "authorized_keys and authorized_keys_files are mutually exclusive" if authorization.length > 1

# The SSH module validates each effective key after merging all calls.
source, value = authorization.first
validate.list(value, source.to_s, allow_single: true)

extra_users = validate.list(params[:ssh_extra_users], "ssh_extra_users", allow_single: true, allow_empty: true) do |name, label|
  validate.unix_name(name, label)
end
allowed_users = [user, *extra_users].uniq

locale_gen = param_provided?(:locales) ? params[:locales] : params[:lang]

use_module "system/base",
           hostname: params[:hostname],
           timezone: params[:timezone],
           locale: { lang: params[:lang] },
           locale_gen: locale_gen
use_module "system/users", users: { user => params.slice(:uid, :home, :groups) }
use_module "shell/fish", as_login_shell: params[:as_login_shell]
use_module "network/ssh", **authorization

sshd_options = {
  authentication: :public_key,
  extra_config: ["PermitRootLogin no", "AllowUsers #{allowed_users.join(' ')}"]
}
sshd_options[:ports] = params[:ssh_ports] if param_provided?(:ssh_ports)
use_module "network/sshd", **sshd_options
