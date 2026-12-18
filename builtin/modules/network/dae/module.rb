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
param :routing_rules
param :fallback, default: :proxy, values: [:proxy, :direct]
param :dns
param :dns_health_check
param :geo_data
param :extra_config

include_file "policy.rb"
include_file "dns-health.rb"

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
    next "auto" if name == :wan_interface && value == :auto

    unless String === value && value.valid_encoding? && value.encoding.ascii_compatible? &&
        value.match?(/\A[A-Za-z0-9_.-]{1,15}\z/) && ![".", "..", "auto"].include?(value)
      raise "#{label} requires a literal Linux interface name"
    end
    value
  end
end
wan = interfaces.call(:wan_interface)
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
if !params[:routing_rules].nil? && (!direct.empty? || !proxy.empty?)
  raise "routing_rules cannot be used with direct_domains or proxy_domains"
end

kernel_auto = validate.bool(params[:auto_config_kernel_parameter], "auto_config_kernel_parameter")
listener = validate.port(port(:dae, default: 12345), "dae port")
policy = params[:policy] == :fixed ? "fixed(0)" : params[:policy]
dns = dae_dns_options(params[:dns])
dns_bind = dns[:bind]
port :dae_dns, claim: dns_bind.fetch(:port) if dns_bind
health = dae_dns_health(params[:dns_health_check], dns)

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

assets = "/etc/dae/assets"
geo_files = {}
input_dir = params[:geo_data]
unless input_dir.nil?
  unless String === input_dir && input_dir.valid_encoding? && input_dir.encoding.ascii_compatible? && !input_dir.empty?
    raise "geo_data must be a workspace-relative directory"
  end
  directory assets, owner: "root", group: "root", mode: 0o755
  %w[geoip geosite].each do |kind|
    bytes = workspace_resource_bytes("#{input_dir}/#{kind}.dat")
    raise "geo_data #{kind}.dat must not be empty" if bytes.empty?

    filename = "#{kind}-#{Digest::SHA256.hexdigest(bytes)}.dat"
    file "#{assets}/#{filename}", content: bytes, owner: "root", group: "root", mode: 0o644
    geo_files[kind] = filename
  end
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
content.concat(dae_dns(dns, geo_files, health)) unless params[:dns].nil?

content << <<~DAE

  group {
      proxy {
          policy: #{policy}
      }
  }

DAE
if params[:routing_rules].nil?
  content << <<~DAE
    routing {
        pname(NetworkManager, ssh, sshd, sshd-session, sshd-auth) -> direct
        l4proto(tcp) && sport(22) -> direct
        l4proto(tcp) && dport(22) -> direct
        dip(0.0.0.0/8, 10.0.0.0/8, 100.64.0.0/10, 127.0.0.0/8, 169.254.0.0/16, 172.16.0.0/12, 192.168.0.0/16, 224.0.0.0/4, 255.255.255.255/32) -> direct
        dip('::1/128', 'fc00::/7', 'fe80::/10', 'ff00::/8') -> direct
  DAE
else
  rules = dae_rules(params[:routing_rules], "routing_rules", %w[direct must_direct proxy block], geo_files)
  raise "routing_rules must contain at least one rule" if rules.empty?

  content << "routing {\n"
  rules.each { |line| content << "    #{line}\n" }
end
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
content << "    wan_interface: #{wan == ["auto"] ? 'auto' : "'#{wan.join(',')}'"}\n" unless wan.empty?
content << "    lan_interface: '#{lan.join(',')}'\n" unless lan.empty?
extras.each { |line| content << (line.empty? ? "\n" : "    #{line}\n") }
content << "}\n"

config = "/etc/dae/config.dae"
drop_in = "50-dotm-config.conf"
unit = "dae.service"
packages params[:package], "python" if params[:package]
packages "bind" if params[:package] && health
file config, owner: "root", group: "root", mode: 0o600, content: concat(*content),
     validate: ["/usr/bin/python", "-I", "-B", "-c", resource_text("validate.py"), "%s"]
health_paths = health ? dae_dns_health_resources(health, dns_bind) : []
health_command = dae_dns_health_reset(health) if health
network_bound = dns_bind && !IPAddr.new(dns_bind[:address]).loopback?
systemd.dropin unit, drop_in do
  if network_bound
    wants "network-online.target"
    after "network-online.target"
  end
  service "LimitCORE" => "0", "StandardOutput" => "null", "StandardError" => "null"
  service "ExecStartPre" => health_command, "ExecStopPost" => health_command if health_command
end
systemd.enable unit
systemd.disable "dotm-dae-dns-health.timer" if !health && param_provided?(:dns_health_check)
asset_paths = geo_files.values.map { |filename| "#{assets}/#{filename}" }
action "restart-dae", watch: [config, "/etc/systemd/system/#{unit}.d/#{drop_in}", *asset_paths, *health_paths],
       on_install: :skip, command: ["/usr/bin/systemctl", "try-restart", unit]
