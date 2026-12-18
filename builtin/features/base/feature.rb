scope :user

param :hostname, required: true
param :timezone, default: "Asia/Shanghai"
param :locale, default: "en_US.UTF-8"
param :uid, default: 1000
param :home, default: "/home/#{target_user}"
param :groups, default: %w[wheel dotm]
param :as_login_shell, default: true, values: [true, false]
param :authorized_keys, required: true
param :ssh_ports
param :ssh_extra_users, default: %w[dotm-deploy]

user = validate.unix_name(target_user, "base feature target user")
raise "base feature cannot use root as its target user" if user == "root"

[:hostname, :timezone, :locale, :home].each do |name|
  raise "#{name} must be a string" unless String === params[name]
end
# Require at least one key here. The SSH module validates each effective key.
validate.list(params[:authorized_keys], "authorized_keys", allow_single: true)

extra_users = validate.list(params[:ssh_extra_users], "ssh_extra_users", allow_single: true, allow_empty: true) do |name, label|
  validate.unix_name(name, label)
end
allowed_users = [user, *extra_users].uniq

use_module "system/base",
           hostname: params[:hostname],
           timezone: params[:timezone],
           locale: { lang: params[:locale] },
           locale_gen: params[:locale]
use_module "system/users", users: { user => params.slice(:uid, :home, :groups) }
use_module "shell/fish", as_login_shell: params[:as_login_shell]
use_module "network/ssh", authorized_keys: params[:authorized_keys]

sshd_options = {
  authentication: :public_key,
  extra_config: ["PermitRootLogin no", "AllowUsers #{allowed_users.join(' ')}"]
}
sshd_options[:ports] = params[:ssh_ports] if param_provided?(:ssh_ports)
use_module "network/sshd", **sshd_options
