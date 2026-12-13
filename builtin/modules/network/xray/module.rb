scope :system

param :role, required: true, values: [:server, :client]
param :profile, default: :vless_reality, values: [:vless_reality]
param :port
param :listen
param :log_level, default: :warning, values: [:debug, :info, :warning, :error, :none]
param :sniffing, default: true
param :package, default: "xray-bin", values: ["xray-bin", "xray", nil]
param :extra_config, merge: :by_key, default: {}

param :socks_port
param :http_port
param :socks_udp
param :socks_udp_ip
param :tproxy_port
param :tproxy_listen
param :tproxy_network, default: :tcp_udp
param :tproxy_tag

param :server
param :server_name
param :dest
param :uuid
param :uuid_secret
param :private_key_secret
param :public_key
param :public_key_secret
param :short_id
param :short_id_secret
param :fingerprint
param :flow, default: :xtls_rprx_vision, values: [:xtls_rprx_vision, :none]

forbid = lambda do |keys, reason|
  keys.each do |key|
    raise "#{key} #{reason}" if param_provided?(key)
  end
end

validate_dest = lambda do |value, label|
  match = /\A(?:\[([^\]]+)\]|([^:\[\]]+)):([0-9]+)\z/.match(value) if value.is_a?(String)
  raise "#{label} must be in host:port format" unless match

  if match[1]
    validate.ip(match[1], "#{label} address")
  else
    validate.hostname(match[2], "#{label} host")
  end
  port_num = validate.port(match[3].to_i, "#{label} port")
  raise "#{label} port must be an integer in 1..65535" unless match[3] == port_num.to_s

  value
end

validate_uuid = lambda do |value, label|
  unless value.is_a?(String) &&
      value.match?(/\A[0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12}\z/)
    raise "#{label} must be a valid UUID"
  end
  value
end

validate_short_id = lambda do |value, label|
  unless value.is_a?(String) && value.match?(/\A(?:[0-9a-fA-F]{2}){0,8}\z/)
    raise "#{label} must be an even-length hexadecimal string of 0..16 characters"
  end
  value
end

validate_public_key = lambda do |value, label|
  unless value.is_a?(String) &&
      value.match?(/\A[A-Za-z0-9_-]{42}[AEIMQUYcgkosw048]\z/) &&
      (value.tr("-_", "+/") + "=").unpack1("m0").bytesize == 32
    raise "#{label} must be a valid Reality public key"
  end
  value
end

extra_config = validate.extra_json(params[:extra_config], "extra_config")
folded_keys = extra_config.keys.map { |key| key.downcase(:fold) }
unless folded_keys.uniq.length == folded_keys.length
  raise "extra_config has duplicate top-level keys ignoring case"
end
managed_keys = %w[inbounds outbounds] & folded_keys
unless managed_keys.empty?
  raise "extra_config cannot override managed top-level keys: #{managed_keys.join(', ')}"
end
if folded_keys.include?("log")
  raise "extra_config log must use lowercase" unless extra_config.key?("log")
  raise "extra_config log must be a Hash" unless extra_config["log"].is_a?(Hash)
end

role = params[:role]

sniffing_config = case params[:sniffing]
when true
  { "enabled" => true, "destOverride" => %w[http tls quic] }
when false
  { "enabled" => false }
else
  overrides = validate.list(params[:sniffing], "sniffing", allow_single: true) do |item, label|
    validate.enum(item, [:http, :tls, :quic, :fakedns], label)
  end
  { "enabled" => true, "destOverride" => overrides.map(&:to_s) }
end

listen = if param_provided?(:listen)
  validate.ip(params[:listen], "listen")
else
  role == :server ? "0.0.0.0" : "127.0.0.1"
end

inbounds = []
if role == :client
  port = param_provided?(:port) ? validate.port(params[:port], "port") : 443
  socks_port = if param_provided?(:socks_port)
    params[:socks_port].nil? ? nil : validate.port(params[:socks_port], "socks_port")
  else
    validate.port(port(:xray_socks), "socks_port")
  end

  http_port = if param_provided?(:http_port)
    params[:http_port].nil? ? nil : validate.port(params[:http_port], "http_port")
  elsif socks_port.nil?
    nil
  else
    validate.port(port(:xray_http), "http_port")
  end

  if socks_port.nil?
    forbid.call(%i[socks_udp socks_udp_ip], "requires socks_port")
  else
    socks_udp = if param_provided?(:socks_udp)
      validate.bool(params[:socks_udp], "socks_udp")
    else
      true
    end

    if socks_udp
      socks_udp_ip = if param_provided?(:socks_udp_ip)
        validate.ip(params[:socks_udp_ip], "socks_udp_ip")
      else
        listen
      end
    else
      forbid.call(%i[socks_udp_ip], "requires socks_udp: true")
    end
  end

  tproxy_port = if param_provided?(:tproxy_port) && !params[:tproxy_port].nil?
    validate.port(params[:tproxy_port], "tproxy_port")
  end

  if tproxy_port.nil?
    forbid.call(%i[tproxy_listen tproxy_network tproxy_tag], "requires tproxy_port")
  else
    tproxy_listen = param_provided?(:tproxy_listen) ? validate.ip(params[:tproxy_listen], "tproxy_listen") : "0.0.0.0"
    network = validate.enum(params[:tproxy_network], [:tcp, :udp, :tcp_udp], "tproxy_network")
    tproxy_network = network == :tcp_udp ? "tcp,udp" : network.to_s
    tproxy_tag = if param_provided?(:tproxy_tag)
      tag = params[:tproxy_tag]
      unless tag.is_a?(String) && !tag.empty? && !tag.match?(/[[:space:][:cntrl:]]/)
        raise "tproxy_tag must be a non-empty single-token string"
      end
      tag
    else
      "all-in"
    end
  end

  bindings = []
  unless http_port.nil?
    bindings << ["http_port", listen, http_port]
    inbounds << {
      "listen" => listen,
      "port" => http_port,
      "protocol" => "http",
      "settings" => {
        "auth" => "noauth",
        "udp" => false
      },
      "sniffing" => sniffing_config
    }
  end

  unless socks_port.nil?
    bindings << ["socks_port", listen, socks_port]
    socks_settings = {
      "auth" => "noauth",
      "udp" => socks_udp
    }
    socks_settings["ip"] = socks_udp_ip if socks_udp
    inbounds << {
      "listen" => listen,
      "port" => socks_port,
      "protocol" => "socks",
      "settings" => socks_settings,
      "sniffing" => sniffing_config
    }
  end

  unless tproxy_port.nil?
    bindings << ["tproxy_port", tproxy_listen, tproxy_port]
    inbounds << {
      "listen" => tproxy_listen,
      "port" => tproxy_port,
      "tag" => tproxy_tag,
      "protocol" => "dokodemo-door",
      "settings" => {
        "network" => tproxy_network,
        "followRedirect" => true
      },
      "streamSettings" => {
        "sockopt" => {
          "tproxy" => "tproxy"
        }
      },
      "sniffing" => sniffing_config
    }
  end

  if inbounds.empty?
    raise "client role requires at least one enabled inbound (http_port, socks_port, or tproxy_port)"
  end

  wildcard_v4 = IPAddr.new("0.0.0.0")
  wildcard_v6 = IPAddr.new("::")
  shared_ports = []
  bindings.combination(2) do |(label_a, ip_a, port_a), (label_b, ip_b, port_b)|
    next unless port_a == port_b
    addr_a = IPAddr.new(ip_a)
    addr_b = IPAddr.new(ip_b)
    addr_a = addr_a.native if addr_a.ipv4_mapped?
    addr_b = addr_b.native if addr_b.ipv4_mapped?
    overlaps = addr_a == addr_b ||
      addr_a == wildcard_v4 || addr_b == wildcard_v4 ||
      addr_a == wildcard_v6 || addr_b == wildcard_v6
    if overlaps
      raise "client inbound port conflict on port #{port_a} between #{label_a} (#{ip_a}) and #{label_b} (#{ip_b})"
    end
    shared_ports << port_a
  end

  if socks_port
    shared = shared_ports.include?(socks_port)
    if param_provided?(:socks_port)
      port(:xray_socks, claim: socks_port, shared: shared)
    else
      port(:xray_socks, default: 6464, shared: shared)
    end
  end
  if http_port
    shared = shared_ports.include?(http_port)
    if param_provided?(:http_port)
      port(:xray_http, claim: http_port, shared: shared)
    else
      port(:xray_http, default: 6465, shared: shared)
    end
  end
  port(:xray_tproxy, claim: tproxy_port, shared: shared_ports.include?(tproxy_port)) if tproxy_port
else
  forbid.call(
    %i[socks_port http_port socks_udp socks_udp_ip tproxy_port tproxy_listen tproxy_network tproxy_tag],
    "is only valid for role: :client"
  )
  if param_provided?(:port)
    port = validate.port(params[:port], "port")
    port(:xray_server, claim: port)
  else
    port = validate.port(port(:xray_server, default: 443), "port")
  end
end

server_names = if param_provided?(:server_name)
  validate.list(params[:server_name], "server_name", allow_single: true) { |name, label| validate.domain(name, label) }
else
  ["www.iqiyi.com", "iqiyi.com"]
end

flow = "xtls-rprx-vision" if params[:flow] == :xtls_rprx_vision

has_uuid = param_provided?(:uuid) && !params[:uuid].nil?
has_uuid_secret = param_provided?(:uuid_secret) && !params[:uuid_secret].nil?
if has_uuid && has_uuid_secret
  raise "specify only one of uuid and uuid_secret"
elsif !has_uuid && !has_uuid_secret
  raise "vless_reality requires uuid or uuid_secret"
end

has_short_id = param_provided?(:short_id) && !params[:short_id].nil?
has_short_id_secret = param_provided?(:short_id_secret) && !params[:short_id_secret].nil?
if has_short_id && has_short_id_secret
  raise "specify only one of short_id and short_id_secret"
end

if role == :server
  forbid.call(%i[server public_key public_key_secret fingerprint], "is only valid for role: :client")

  unless param_provided?(:private_key_secret) && !params[:private_key_secret].nil?
    raise "server role with profile: :vless_reality requires private_key_secret"
  end
  private_key = secret(validate.secret_name(params[:private_key_secret], "private_key_secret"), format: :json_string)

  uuids = if has_uuid_secret
    validate.list(params[:uuid_secret], "uuid_secret", allow_single: true) { |name, label| validate.secret_name(name, label) }
      .map { |name| secret(name, format: :json_string) }
  else
    validate.list(params[:uuid], "uuid", allow_single: true, &validate_uuid)
  end

  short_ids = if has_short_id_secret
    validate.list(params[:short_id_secret], "short_id_secret", allow_single: true) { |name, label| validate.secret_name(name, label) }
      .map { |name| secret(name, format: :json_string) }
  elsif has_short_id
    validate.list(params[:short_id], "short_id", allow_single: true, &validate_short_id)
  else
    [""]
  end

  dest = if param_provided?(:dest)
    validate_dest.call(params[:dest], "dest")
  else
    "#{server_names.first}:443"
  end

  clients = uuids.map do |id|
    entry = { "id" => id }
    entry["flow"] = flow if flow
    entry
  end

  inbounds << {
    "listen" => listen,
    "port" => port,
    "protocol" => "vless",
    "settings" => {
      "clients" => clients,
      "decryption" => "none"
    },
    "streamSettings" => {
      "network" => "tcp",
      "security" => "reality",
      "realitySettings" => {
        "dest" => dest,
        "serverNames" => server_names,
        "privateKey" => private_key,
        "shortIds" => short_ids
      }
    },
    "sniffing" => sniffing_config
  }

  outbound = {
    "protocol" => "freedom",
    "settings" => {},
    "tag" => "direct"
  }
else
  forbid.call(%i[dest private_key_secret], "is only valid for role: :server")

  unless param_provided?(:server) && !params[:server].nil?
    raise "client role requires server"
  end
  server_addr = validate.hostname(params[:server], "server")

  has_public_key = param_provided?(:public_key) && !params[:public_key].nil?
  has_public_key_secret = param_provided?(:public_key_secret) && !params[:public_key_secret].nil?
  if has_public_key && has_public_key_secret
    raise "specify only one of public_key and public_key_secret"
  elsif !has_public_key && !has_public_key_secret
    raise "client role with profile: :vless_reality requires public_key or public_key_secret"
  end
  public_key = if has_public_key_secret
    secret(validate.secret_name(params[:public_key_secret], "public_key_secret"), format: :json_string)
  else
    validate_public_key.call(params[:public_key], "public_key")
  end

  uuid = if has_uuid_secret
    secret(validate.secret_name(params[:uuid_secret], "uuid_secret"), format: :json_string)
  else
    validate_uuid.call(params[:uuid], "uuid")
  end

  short_id = if has_short_id_secret
    secret(validate.secret_name(params[:short_id_secret], "short_id_secret"), format: :json_string)
  elsif has_short_id
    validate_short_id.call(params[:short_id], "short_id")
  else
    ""
  end

  fingerprint = if param_provided?(:fingerprint)
    fp = params[:fingerprint]
    unless fp.is_a?(String) && !fp.empty? && !fp.match?(/[[:space:][:cntrl:]]/)
      raise "fingerprint must be a non-empty single-token string"
    end
    fp
  else
    "chrome"
  end

  user = { "id" => uuid }
  user["flow"] = flow if flow
  user["encryption"] = "none"

  outbound = {
    "protocol" => "vless",
    "settings" => {
      "vnext" => [
        {
          "address" => server_addr,
          "port" => port,
          "users" => [user]
        }
      ]
    },
    "streamSettings" => {
      "network" => "tcp",
      "security" => "reality",
      "realitySettings" => {
        "fingerprint" => fingerprint,
        "serverName" => server_names.first,
        "publicKey" => public_key,
        "shortId" => short_id
      }
    },
    "tag" => "proxy"
  }
end

config_object = {
  "log" => { "loglevel" => params[:log_level].to_s },
  "inbounds" => inbounds,
  "outbounds" => [outbound]
}
rendered_config = json_content(config_object, merge: extra_config.empty? ? nil : extra_config)

config_path = "/etc/xray/config.json"
dropin_path = "/etc/systemd/system/xray.service.d/50-dotm-config.conf"
xray_bin = "/usr/bin/xray"
redact_test_output = '>/dev/null 2>&1 || { echo "xray configuration test failed (details redacted)" >&2; exit 1; }'

aur_packages params[:package] unless params[:package].nil?
file config_path, content: rendered_config, owner: "root", group: "root", mode: 0o600,
     validate: ["/bin/sh", "-ec", %(exec #{xray_bin} run -test -format json -c stdin: < "$1"), "sh", "%s"]
systemd.dropin "xray.service", "50-dotm-config.conf" do
  service "LoadCredential" => "config.json:#{config_path}",
          "ExecStartPre" => "/bin/sh -ec '#{xray_bin} run -test -config \"$1\" #{redact_test_output}' sh %d/config.json",
          "ExecStart" => ["", "#{xray_bin} run -config %d/config.json"]
end
systemd.enable "xray.service"
action "restart-xray",
       watch: [config_path, dropin_path],
       on_install: :skip, command: [
         "/bin/sh", "-ec",
         "#{xray_bin} run -test -config #{config_path} #{redact_test_output}; /usr/bin/systemctl restart xray.service"
       ]
