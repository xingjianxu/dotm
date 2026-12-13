scope :system

param :network_name, required: true
param :network_key_secret, required: true
param :ipv4
param :dhcp
param :peers
param :listeners
param :package, default: "easytier-core", values: ["easytier-core", nil]
param :extra_config

network = params[:network_name]
unless String === network && network.valid_encoding? && network.match?(/\A[A-Za-z0-9][A-Za-z0-9_.-]{0,63}\z/)
  raise "network_name must be 1 to 64 ASCII letters, digits, dots, underscores or hyphens, starting with a letter or digit"
end
key = secret(validate.secret_name(params[:network_key_secret], "network_key_secret"), format: :toml_string)

ipv4 = params[:ipv4]
unless ipv4.nil?
  match = /\A([0-9.]+)(?:\/([0-9]+))?\z/.match(ipv4) if String === ipv4 && ipv4.valid_encoding?
  raise "ipv4 must be a literal IPv4 address with an optional prefix" unless match

  address = validate.ip(match[1], "ipv4")
  prefix = match[2] || "24"
  unless prefix.match?(/\A(?:[1-9]|[12][0-9]|3[01])\z/)
    raise "ipv4 prefix must be an integer in 1..31"
  end
  ipv4 = "#{address}/#{prefix}"
end

dhcp = param_provided?(:dhcp) ? validate.bool(params[:dhcp], "dhcp") : ipv4.nil?
raise "dhcp: true and ipv4 are mutually exclusive" if dhcp && ipv4
raise "dhcp: false requires ipv4" if !dhcp && ipv4.nil?

endpoint = lambda do |uri, label, listener|
  match = /\A(tcp|udp):\/\/(?:\[([0-9A-Fa-f:.]+)\]|([A-Za-z0-9.-]+)):([0-9]{1,5})\z/.match(uri) if String === uri && uri.valid_encoding?
  raise "#{label} must be a TCP or UDP URL with a host and port" unless match

  scheme, ipv6, host, port = match.captures
  port = validate.port(port.to_i, "#{label} port")
  if listener && scheme == "tcp" && (15888...15900).cover?(port)
    raise "#{label} TCP ports 15888..15899 are reserved for EasyTier RPC"
  end
  if ipv6
    raise "#{label} bracketed host must be a literal IPv6 address" unless ipv6.include?(":")

    host = "[#{IPAddr.new(validate.ip(ipv6, "#{label} host"))}]"
  elsif listener || host.match?(/\A[0-9.]+\z/)
    host = validate.ip(host, "#{label} host")
  else
    host = validate.hostname(host, "#{label} host").downcase
  end
  "#{scheme}://#{host}:#{port}"
end

peers = params[:peers].nil? ? [] : validate.list(params[:peers], "peers", allow_single: true) do |value, label|
  endpoint.call(value, label, false)
end
listeners = params[:listeners].nil? ? [] : validate.list(params[:listeners], "listeners", allow_single: true) do |value, label|
  endpoint.call(value, label, true)
end.sort
raise "easytier requires at least one peer or listener" if peers.empty? && listeners.empty?
port(:easytier_rpc, reserve: 15888..15899)
listener_ports = listeners.map { |uri| uri.rpartition(":").last.to_i }.uniq.sort
unless listener_ports.empty?
  port(:easytier, claim: listener_ports.length == 1 ? listener_ports.first : listener_ports)
end

allowed_options = %w[mtu latency_first disable_tcp_hole_punching disable_udp_hole_punching]
seen_options = {}
extras = validate.extra_lines(params[:extra_config]).map do |line|
  line = line.strip
  next line if line.empty? || line.start_with?("#")

  match = /\A([a-z_]+)[ \t]*=[ \t]*(true|false|0|[1-9][0-9]*)\z/.match(line)
  name, value = match.captures if match
  unless allowed_options.include?(name)
    raise "extra_config permits only mtu, latency_first, disable_tcp_hole_punching and disable_udp_hole_punching scalar assignments"
  end
  raise "extra_config contains duplicate #{name}" if seen_options[name]
  if name == "mtu" && !value.match?(/\A(?:true|false)\z/) && !(1280..9000).cover?(value.to_i)
    raise "extra_config mtu must be in 1280..9000"
  end

  seen_options[name] = true
  "#{name} = #{value}"
end

lines = [
  "# Managed by dotm (builtin/network/easytier)",
  "dhcp = #{dhcp}"
]
lines << "ipv4 = \"#{ipv4}\"" if ipv4
lines << "listeners = [#{listeners.map { |uri| "\"#{uri}\"" }.join(', ')}]"
lines.concat ["", "[network_identity]", "network_name = \"#{network}\""]
tail = peers.flat_map { |uri| ["", "[[peer]]", "uri = \"#{uri}\""] }
tail.concat [
  "", "[flags]", "enable_encryption = true", "private_mode = true",
  "relay_network_whitelist = \"#{network}\"", "enable_exit_node = false"
]
tail.concat(extras)
content = concat(lines.join("\n") + "\nnetwork_secret = ", key, "\n" + tail.join("\n") + "\n")

config_path = "/etc/easytier/dotm.toml"
dropin_path = "/etc/systemd/system/easytier.service.d/50-dotm-config.conf"
# The TOML encoder always emits a double-quoted basic string, so an empty key has one spelling.
check = %q(if /usr/bin/grep -qFx 'network_secret = ""' "$1"; then exit 1; fi; exec /usr/bin/easytier-core --check-config --config-file "$1")
packages params[:package] unless params[:package].nil?
file config_path, content: content, owner: "root", group: "root", mode: 0o600,
     validate: ["/bin/sh", "-ec", check, "sh", "%s"]

quiet_check = (check + " >/dev/null 2>&1").gsub(/[\\"]/) { |character| "\\#{character}" }
# EasyTier 2.6.4 requires a TCP RPC listener. An IPv6-only allowlist blocks its IPv4 clients.
systemd.dropin "easytier.service", "50-dotm-config.conf" do
  service "LoadCredential" => "easytier.toml:#{config_path}",
          "LimitCORE" => "0",
          "StandardOutput" => "null",
          "StandardError" => "null",
          "ExecStartPre" => ":/bin/sh -ec \"#{quiet_check}\" sh %d/easytier.toml",
          "ExecStart" => [
            "",
            "/usr/bin/env -i /usr/bin/easytier-core --disable-env-parsing " \
            "--rpc-portal=127.0.0.1:0 --rpc-portal-whitelist=::1/128 " \
            "--console-log-level=off --file-log-level=off --config-file %d/easytier.toml"
          ]
end
systemd.enable "easytier.service"
action "restart-easytier", watch: [config_path, dropin_path],
       on_install: :skip, command: ["/usr/bin/systemctl", "try-restart", "easytier.service"]
