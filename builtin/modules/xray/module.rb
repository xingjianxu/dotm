require "ipaddr"
require "json"

scope :system

unspecified = Object.new.freeze
secret_ref = Data.define(:name)

param :role, required: true
param :profile, default: :vless_reality
param :port, default: 443
param :listen, default: unspecified
param :log_level, default: "warning"
param :sniffing, default: true
param :package, default: "xray-bin"

param :socks_port, default: unspecified
param :http_port, default: unspecified
param :socks_udp, default: unspecified
param :socks_udp_ip, default: unspecified
param :tproxy_port, default: unspecified
param :tproxy_listen, default: unspecified
param :tproxy_network, default: unspecified
param :tproxy_tag, default: unspecified

param :server, default: unspecified
param :server_name, default: unspecified
param :dest, default: unspecified
param :uuid, default: unspecified
param :uuid_secret, default: unspecified
param :private_key_secret, default: unspecified
param :public_key, default: unspecified
param :public_key_secret, default: unspecified
param :short_id, default: unspecified
param :short_id_secret, default: unspecified
param :fingerprint, default: unspecified
param :flow, default: unspecified

specified = lambda { |key| !params[key].equal?(unspecified) }

forbid = lambda do |keys, reason|
  keys.each do |key|
    raise "#{key} #{reason}" if specified.call(key)
  end
end

validate_port = lambda do |value, label|
  unless value.is_a?(Integer) && (1..65535).cover?(value)
    raise "#{label} must be an integer in 1..65535"
  end
  value
end

validate_ip = lambda do |value, label|
  unless value.is_a?(String) && !value.empty? && !value.match?(/[[:space:][:cntrl:]\/%]/)
    raise "#{label} must be a literal IPv4 or IPv6 address"
  end
  begin
    IPAddr.new(value)
  rescue IPAddr::Error
    raise "#{label} must be a literal IPv4 or IPv6 address"
  end
  value
end

validate_host = lambda do |value, label|
  unless value.is_a?(String) && !value.empty? && !value.match?(/[[:space:][:cntrl:]\/\\]/)
    raise "#{label} must be a non-empty hostname or IP address"
  end
  value
end

validate_domain = lambda do |value, label|
  unless value.is_a?(String) &&
      value.match?(/\A[A-Za-z0-9](?:[A-Za-z0-9-]*[A-Za-z0-9])?(?:\.[A-Za-z0-9](?:[A-Za-z0-9-]*[A-Za-z0-9])?)*\z/)
    raise "#{label} must be a valid domain name"
  end
  value
end

validate_dest = lambda do |value, label|
  unless value.is_a?(String) && !value.empty? && !value.match?(/[[:space:][:cntrl:]\/\\]/)
    raise "#{label} must be in host:port format"
  end
  match = value.match(/\A(?:\[([^\]]+)\]|([^:\[\]]+)):([0-9]+)\z/)
  raise "#{label} must be in host:port format" unless match
  host_part = match[1] || match[2]
  port_num = match[3].to_i
  if match[1]
    validate_ip.call(host_part, "#{label} address")
  else
    validate_host.call(host_part, "#{label} host")
  end
  unless match[3] == port_num.to_s && (1..65535).cover?(port_num)
    raise "#{label} port must be an integer in 1..65535"
  end
  value
end

validate_secret_name = lambda do |value, label|
  unless value.is_a?(String) && !value.empty? && !value.include?("/") &&
      !value.include?("\0") && ![".", ".."].include?(value)
    raise "#{label} must be a single valid secret item name"
  end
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

normalize_list = lambda do |value, label, allow_multiple:, &validator|
  items = if allow_multiple && value.is_a?(Array)
    raise "#{label} must be a nonempty array" if value.empty?
    value
  elsif value.is_a?(String)
    [value]
  elsif allow_multiple
    raise "#{label} must be a string or nonempty array of strings"
  else
    raise "#{label} must be a single string"
  end
  items.each_with_index.map { |item, index| validator.call(item, "#{label} entry #{index + 1}") }.uniq
end

role = params[:role]
unless [:server, :client].include?(role)
  raise "role must be :server or :client"
end

profile = params[:profile]
profiles = {}

port = validate_port.call(params[:port], "port")

log_level = params[:log_level]
unless %w[debug info warning error none].include?(log_level)
  raise "log_level must be one of debug, info, warning, error, none"
end

package = params[:package]
unless package.nil? || %w[xray-bin xray].include?(package)
  raise 'package must be "xray-bin", "xray", or nil'
end

sniffing_param = params[:sniffing]
sniffing_config = if sniffing_param == true
  { "enabled" => true, "destOverride" => %w[http tls quic] }
elsif sniffing_param == false
  { "enabled" => false }
elsif sniffing_param.is_a?(Array) && !sniffing_param.empty? &&
    sniffing_param.all? { |item| %w[http tls quic fakedns].include?(item) }
  { "enabled" => true, "destOverride" => sniffing_param.uniq }
else
  raise "sniffing must be true, false, or a nonempty array of http, tls, quic, fakedns"
end

listen = if specified.call(:listen)
  validate_ip.call(params[:listen], "listen")
else
  role == :server ? "0.0.0.0" : "127.0.0.1"
end

inbounds = []
if role == :client
  socks_port = if specified.call(:socks_port)
    params[:socks_port].nil? ? nil : validate_port.call(params[:socks_port], "socks_port")
  else
    6464
  end

  http_port = if specified.call(:http_port)
    params[:http_port].nil? ? nil : validate_port.call(params[:http_port], "http_port")
  elsif socks_port.nil?
    nil
  elsif socks_port >= 65535
    raise "socks_port is 65535, so default http_port (socks_port + 1) exceeds 65535; specify http_port explicitly or pass http_port: nil"
  else
    socks_port + 1
  end

  if socks_port.nil?
    forbid.call(%i[socks_udp socks_udp_ip], "requires socks_port")
  else
    socks_udp = if specified.call(:socks_udp)
      unless params[:socks_udp] == true || params[:socks_udp] == false
        raise "socks_udp must be true or false"
      end
      params[:socks_udp]
    else
      true
    end

    if socks_udp
      socks_udp_ip = if specified.call(:socks_udp_ip)
        validate_ip.call(params[:socks_udp_ip], "socks_udp_ip")
      else
        listen
      end
    else
      forbid.call(%i[socks_udp_ip], "requires socks_udp: true")
    end
  end

  tproxy_port = if specified.call(:tproxy_port)
    params[:tproxy_port].nil? ? nil : validate_port.call(params[:tproxy_port], "tproxy_port")
  end

  if tproxy_port.nil?
    forbid.call(%i[tproxy_listen tproxy_network tproxy_tag], "requires tproxy_port")
  else
    tproxy_listen = specified.call(:tproxy_listen) ? validate_ip.call(params[:tproxy_listen], "tproxy_listen") : "0.0.0.0"
    tproxy_network = if specified.call(:tproxy_network)
      unless %w[tcp udp tcp,udp].include?(params[:tproxy_network])
        raise 'tproxy_network must be "tcp", "udp", or "tcp,udp"'
      end
      params[:tproxy_network]
    else
      "tcp,udp"
    end
    tproxy_tag = if specified.call(:tproxy_tag)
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
  bindings.combination(2) do |(label_a, ip_a, port_a), (label_b, ip_b, port_b)|
    next unless port_a == port_b
    addr_a = IPAddr.new(ip_a)
    addr_b = IPAddr.new(ip_b)
    addr_a = addr_a.native if addr_a.ipv4_mapped?
    addr_b = addr_b.native if addr_b.ipv4_mapped?
    overlaps = addr_a == addr_b ||
      addr_a == wildcard_v6 || addr_b == wildcard_v6 ||
      (addr_a == wildcard_v4 && addr_b.ipv4?) ||
      (addr_b == wildcard_v4 && addr_a.ipv4?)
    if overlaps
      raise "client inbound port conflict on port #{port_a} between #{label_a} (#{ip_a}) and #{label_b} (#{ip_b})"
    end
  end
else
  forbid.call(
    %i[socks_port http_port socks_udp socks_udp_ip tproxy_port tproxy_listen tproxy_network tproxy_tag],
    "is only valid for role: :client"
  )
end

profiles[:vless_reality] = lambda do
  server_names = if specified.call(:server_name)
    normalize_list.call(params[:server_name], "server_name", allow_multiple: true, &validate_domain)
  else
    ["www.iqiyi.com", "iqiyi.com"]
  end

  flow = if specified.call(:flow)
    val = params[:flow]
    unless val.is_a?(String) && (val.empty? || val == "xtls-rprx-vision")
      raise 'flow must be "xtls-rprx-vision" or "" for profile: :vless_reality'
    end
    val
  else
    "xtls-rprx-vision"
  end

  has_uuid = specified.call(:uuid) && !params[:uuid].nil?
  has_uuid_secret = specified.call(:uuid_secret) && !params[:uuid_secret].nil?
  if has_uuid && has_uuid_secret
    raise "specify only one of uuid and uuid_secret"
  elsif !has_uuid && !has_uuid_secret
    raise "vless_reality requires uuid or uuid_secret"
  end

  has_short_id = specified.call(:short_id) && !params[:short_id].nil?
  has_short_id_secret = specified.call(:short_id_secret) && !params[:short_id_secret].nil?
  if has_short_id && has_short_id_secret
    raise "specify only one of short_id and short_id_secret"
  end

  if role == :server
    forbid.call(%i[server public_key public_key_secret fingerprint], "is only valid for role: :client")

    unless specified.call(:private_key_secret) && !params[:private_key_secret].nil?
      raise "server role with profile: :vless_reality requires private_key_secret"
    end
    private_key = secret_ref.new(validate_secret_name.call(params[:private_key_secret], "private_key_secret"))

    uuids = if has_uuid_secret
      normalize_list.call(params[:uuid_secret], "uuid_secret", allow_multiple: true, &validate_secret_name)
        .map { |name| secret_ref.new(name) }
    else
      normalize_list.call(params[:uuid], "uuid", allow_multiple: true, &validate_uuid)
    end

    short_ids = if has_short_id_secret
      normalize_list.call(params[:short_id_secret], "short_id_secret", allow_multiple: true, &validate_secret_name)
        .map { |name| secret_ref.new(name) }
    elsif has_short_id
      normalize_list.call(params[:short_id], "short_id", allow_multiple: true, &validate_short_id)
    else
      [""]
    end

    dest = if specified.call(:dest)
      validate_dest.call(params[:dest], "dest")
    else
      "#{server_names.first}:443"
    end

    clients = uuids.map do |id|
      entry = { "id" => id }
      entry["flow"] = flow unless flow.empty?
      entry
    end

    server_inbound = {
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

    server_outbound = {
      "protocol" => "freedom",
      "settings" => {},
      "tag" => "direct"
    }

    [[server_inbound], [server_outbound]]
  else
    forbid.call(%i[dest private_key_secret], "is only valid for role: :server")

    unless specified.call(:server) && !params[:server].nil?
      raise "client role requires server"
    end
    server_addr = validate_host.call(params[:server], "server")

    has_public_key = specified.call(:public_key) && !params[:public_key].nil?
    has_public_key_secret = specified.call(:public_key_secret) && !params[:public_key_secret].nil?
    if has_public_key && has_public_key_secret
      raise "specify only one of public_key and public_key_secret"
    elsif !has_public_key && !has_public_key_secret
      raise "client role with profile: :vless_reality requires public_key or public_key_secret"
    end
    public_key = if has_public_key_secret
      secret_ref.new(validate_secret_name.call(params[:public_key_secret], "public_key_secret"))
    else
      validate_public_key.call(params[:public_key], "public_key")
    end

    uuid_val = if has_uuid_secret
      secret_ref.new(validate_secret_name.call(params[:uuid_secret], "uuid_secret"))
    else
      validate_uuid.call(params[:uuid], "uuid")
    end

    short_id_val = if has_short_id_secret
      secret_ref.new(validate_secret_name.call(params[:short_id_secret], "short_id_secret"))
    elsif has_short_id
      validate_short_id.call(params[:short_id], "short_id")
    else
      ""
    end

    fingerprint = if specified.call(:fingerprint)
      fp = params[:fingerprint]
      unless fp.is_a?(String) && !fp.empty? && !fp.match?(/[[:space:][:cntrl:]]/)
        raise "fingerprint must be a non-empty single-token string"
      end
      fp
    else
      "chrome"
    end

    user = { "id" => uuid_val }
    user["flow"] = flow unless flow.empty?
    user["encryption"] = "none"

    client_outbound = {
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
          "shortId" => short_id_val
        }
      },
      "tag" => "proxy"
    }

    [inbounds, [client_outbound]]
  end
end

builder = profiles[profile]
unless builder
  raise "profile must be one of: #{profiles.keys.map(&:inspect).join(', ')}"
end

final_inbounds, final_outbounds = builder.call
config_object = {
  "log" => {
    "loglevel" => log_level
  },
  "inbounds" => final_inbounds,
  "outbounds" => final_outbounds
}

emit_json = nil
emit_json = lambda do |value, indent, parts|
  if value.is_a?(Hash)
    if value.empty?
      parts << "{}"
    else
      parts << "{\n"
      value.each_with_index do |(k, v), idx|
        parts << ("  " * (indent + 1)) << JSON.generate(k.to_s) << ": "
        emit_json.call(v, indent + 1, parts)
        parts << (idx + 1 < value.length ? ",\n" : "\n")
      end
      parts << ("  " * indent) << "}"
    end
  elsif value.is_a?(Array)
    if value.empty?
      parts << "[]"
    else
      parts << "[\n"
      value.each_with_index do |item, idx|
        parts << ("  " * (indent + 1))
        emit_json.call(item, indent + 1, parts)
        parts << (idx + 1 < value.length ? ",\n" : "\n")
      end
      parts << ("  " * indent) << "]"
    end
  elsif value.is_a?(secret_ref)
    parts << secret(value.name, format: :json_string)
  else
    parts << JSON.generate(value)
  end
end

parts = []
emit_json.call(config_object, 0, parts)
parts << "\n"
rendered_config = concat(*parts)

config_path = "/etc/xray/config.json"
dropin_path = "/etc/systemd/system/xray.service.d/50-dotm-config.conf"
redact_test_output = '>/dev/null 2>&1 || { echo "xray configuration test failed (details redacted)" >&2; exit 1; }'

aur_packages package unless package.nil?
file config_path, content: rendered_config, owner: "root", group: "root", mode: 0o600
systemd.dropin "xray.service", "50-dotm-config.conf" do
  service "LoadCredential" => "config.json:#{config_path}",
          "ExecStartPre" => "/bin/sh -ec '/usr/bin/xray run -test -config \"$1\" #{redact_test_output}' sh %d/config.json",
          "ExecStart" => ["", "/usr/bin/xray run -config %d/config.json"]
end
systemd.enable "xray.service"
action "restart-xray",
       watch: [config_path, dropin_path],
       command: [
         "/bin/sh", "-ec",
         "/usr/bin/xray run -test -config #{config_path} #{redact_test_output}; /usr/bin/systemctl restart xray.service"
       ]
