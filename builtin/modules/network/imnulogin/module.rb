scope :system

param :credentials_secret, required: true
param :site_secret, required: true
param :enabled, default: true
param :boot_delay, default: "1min"
param :interval, default: "1h"
param :retry_delay, default: "30s"
param :timeout, default: 15
param :package, default: "python", values: ["python", nil]
param :extra_config, merge: :by_key, default: {}

enabled = validate.bool(params[:enabled], "enabled")
timeout = params[:timeout]
unless Integer === timeout && (1..120).cover?(timeout)
  raise "timeout must be an integer in 1..120"
end

duration = lambda do |value, label|
  unless String === value && value.ascii_only? && value.match?(/\A[1-9][0-9]{0,8}(?:s|min|h)\z/)
    raise "#{label} must be a positive duration with up to nine digits followed by s, min or h"
  end
  value
end
boot_delay = duration.call(params[:boot_delay], "boot_delay")
interval = duration.call(params[:interval], "interval")
retry_delay = duration.call(params[:retry_delay], "retry_delay")

extra = validate.extra_json(params[:extra_config])
unless (extra.keys - %w[accuracy_sec randomized_delay_sec]).empty?
  raise "extra_config accepts only accuracy_sec and randomized_delay_sec"
end
extra.each { |key, value| duration.call(value, "extra_config #{key}") }

service_name = "imnulogin.service"
timer_name = "imnulogin.timer"
command = "/usr/local/bin/imnulogin"
client_dir = "/usr/local/lib/imnulogin"
client = "#{client_dir}/login.py"
config_dir = "/etc/imnulogin"
validator = resource_text("validate.py")
python = ["/usr/bin/python", "-I"]
ownership = {owner: "root", group: "root"}
credentials = {
  "credentials" => [:credentials_secret, "credentials"],
  "site.json" => [:site_secret, "site"]
}

if params[:package]
  packages params[:package], "polkit"
end

directory config_dir, **ownership, mode: 0o700
credentials.each do |name, (param_name, format)|
  source = secret(validate.secret_name(params[param_name], param_name.to_s))
  file "#{config_dir}/#{name}", content: source, **ownership, mode: 0o600,
       validate: [*python, "-c", validator, format, "%s"]
end

directory client_dir, **ownership, mode: 0o755
client_content = "#!/usr/bin/python -I\n# Managed by dotm (builtin/network/imnulogin)\n#{validator}\n#{resource_text("login.py")}"
file client, content: client_content, **ownership, mode: 0o755
file command, source: "imnulogin.sh", **ownership, mode: 0o755
file "/etc/polkit-1/rules.d/50-imnulogin.rules", source: "50-imnulogin.rules", **ownership, mode: 0o644

systemd.service service_name do
  description "IMNU campus network login"
  after ["network-online.target", "NetworkManager.service"]
  wants "network-online.target"
  unit "StopPropagatedFrom" => timer_name
  type "oneshot"
  exec_start [*python, client, "--timeout", timeout.to_s]
  restart(enabled ? "on-failure" : "no")
  restart_sec retry_delay
  service "DynamicUser" => true,
          "NoNewPrivileges" => true,
          "PrivateTmp" => true,
          "ProtectHome" => true,
          "LoadCredential" => credentials.keys.map { |name| "#{name}:#{config_dir}/#{name}" },
          "LimitCORE" => 0,
          "RestartPreventExitStatus" => "77 78",
          "TimeoutStartSec" => "#{3 * timeout + 5}s"
end

systemd.timer timer_name, enabled: enabled do
  description "Schedule IMNU campus network login"
  on_boot_sec boot_delay
  on_unit_active_sec interval
  persistent true
  target_unit service_name
  accuracy_sec extra["accuracy_sec"] if extra.key?("accuracy_sec")
  randomized_delay_sec extra["randomized_delay_sec"] if extra.key?("randomized_delay_sec")
  wanted_by "timers.target"
end
