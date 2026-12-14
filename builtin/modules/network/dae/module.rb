scope :system

param :package, default: "dae", values: ["dae", nil]
param :node_secrets
param :subscription_secrets
param :wan_interface, default: :auto
param :lan_interface
param :auto_config_kernel_parameter, default: false
param :log_level, default: :warn, values: [:error, :warn, :info]
param :policy, default: :min_moving_avg, values: [:min_moving_avg, :random, :fixed]
param :direct_domains
param :proxy_domains
param :fallback, default: :proxy, values: [:proxy, :direct]
param :extra_config

nodes, subscriptions = [:node_secrets, :subscription_secrets].map do |name|
  next [] if params[name].nil?

  validate.list(params[name], name.to_s, allow_single: true) do |value, label|
    validate.secret_name(value, label)
  end
end
if nodes.empty? && subscriptions.empty?
  raise "dae requires node_secrets or subscription_secrets"
end

interfaces = lambda do |name|
  next [] if params[name].nil?

  validate.list(params[name], name.to_s, allow_single: true) do |value, label|
    unless String === value && value.valid_encoding? && value.encoding.ascii_compatible? &&
        value.match?(/\A[A-Za-z0-9_.-]{1,15}\z/) && ![".", "..", "auto"].include?(value)
      raise "#{label} requires a literal Linux interface name"
    end
    value
  end
end
auto_wan = params[:wan_interface] == :auto
wan = auto_wan ? ["auto"] : interfaces.call(:wan_interface)
lan = interfaces.call(:lan_interface)
raise "dae requires wan_interface or lan_interface" if wan.empty? && lan.empty?
raise "wan_interface and lan_interface must not overlap" unless (wan & lan).empty?

direct, proxy = [:direct_domains, :proxy_domains].map do |name|
  next [] if params[name].nil?

  validate.list(params[name], name.to_s, allow_single: true) do |value, label|
    domain = validate.domain(value, label)
    if domain.bytesize > 253 || domain.split(".").any? { |part| part.bytesize > 63 }
      raise "#{label} exceeds DNS length limits"
    end
    domain.downcase
  end.sort
end
raise "direct_domains and proxy_domains must not overlap" unless (direct & proxy).empty?

kernel_auto = validate.bool(params[:auto_config_kernel_parameter], "auto_config_kernel_parameter")
listener = validate.port(port(:dae, default: 12345), "dae port")
policy = params[:policy] == :fixed ? "fixed(0)" : params[:policy]

time_units = {"ms" => 1, "s" => 1000, "m" => 60_000, "h" => 3_600_000}
durations = {}
extras = validate.extra_lines(params[:extra_config]).map do |line|
  line = line.strip
  next line if line.empty? || line.start_with?("#")

  if line.match?(/\A(?:check_tolerance|sniffing_timeout)[ \t]*:[ \t]*0\z/)
    line += "ms"
  end
  assignment = /\A(check_interval|check_tolerance|sniffing_timeout)[ \t]*:[ \t]*(0|[1-9][0-9]*)(ms|s|m|h)\z/.match(line)
  unless assignment
    raise "extra_config accepts only comments, blank lines and simple durations for check_interval, check_tolerance and sniffing_timeout"
  end
  name, amount, unit = assignment.captures
  raise "extra_config contains duplicate #{name}" if durations[name]
  if (name == "check_interval" && amount == "0") || amount.to_i * time_units.fetch(unit) > 9_223_372_036_854
    raise "extra_config #{name} is outside the supported duration range"
  end
  durations[name] = true
  "#{name}: #{amount}#{unit}"
end

content = ["# Managed by dotm (builtin/network/dae)\n"]
[["node", nodes], ["subscription", subscriptions]].each do |section, names|
  next if names.empty?

  content << "\n#{section} {\n"
  names.each do |name|
    content.push("    ", secret(name, format: :json_string), "\n")
  end
  content << "}\n"
end

content << <<~DAE

  group {
      proxy {
          policy: #{policy}
      }
  }

  routing {
      pname(NetworkManager, ssh, sshd, sshd-session, sshd-auth) -> direct
      l4proto(tcp) && sport(22) -> direct
      l4proto(tcp) && dport(22) -> direct
      dip(0.0.0.0/8, 10.0.0.0/8, 100.64.0.0/10, 127.0.0.0/8, 169.254.0.0/16, 172.16.0.0/12, 192.168.0.0/16, 224.0.0.0/4, 255.255.255.255/32) -> direct
      dip('::1/128', 'fc00::/7', 'fe80::/10', 'ff00::/8') -> direct
DAE
[[direct, "direct"], [proxy, "proxy"]].each do |domains, outbound|
  next if domains.empty?

  arguments = domains.map { |domain| "suffix: '#{domain}'" }.join(", ")
  content << "    domain(#{arguments}) -> #{outbound}\n"
end
content << <<~DAE
      fallback: #{params[:fallback]}
  }

  global {
      tproxy_port: #{listener}
      tproxy_port_protect: true
      disable_waiting_network: true
      auto_config_kernel_parameter: #{kernel_auto}
      log_level: #{params[:log_level]}
DAE
content << "    wan_interface: #{auto_wan ? 'auto' : "'#{wan.join(',')}'"}\n" unless wan.empty?
content << "    lan_interface: '#{lan.join(',')}'\n" unless lan.empty?
extras.each { |line| content << (line.empty? ? "\n" : "    #{line}\n") }
content << "}\n"

config = "/etc/dae/config.dae"
drop_in = "50-dotm-config.conf"
unit = "dae.service"
packages params[:package], "python" if params[:package]
file config, owner: "root", group: "root", mode: 0o600, content: concat(*content),
     validate: ["/usr/bin/python", "-I", "-B", "-c", resource_text("validate.py"), "%s"]
systemd.dropin unit, drop_in do
  service "LimitCORE" => "0", "StandardOutput" => "null", "StandardError" => "null"
end
systemd.enable unit
action "restart-dae", watch: [config, "/etc/systemd/system/#{unit}.d/#{drop_in}"],
       on_install: :skip, command: ["/usr/bin/systemctl", "try-restart", unit]
