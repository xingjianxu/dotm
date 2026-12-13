def nm_connection_name(value, label)
  name = value.to_s if String === value || Symbol === value
  unless name&.ascii_only? && name.match?(/\A[A-Za-z0-9][A-Za-z0-9_.-]{0,63}\z/)
    raise "#{label} must be a connection name of 1 to 64 ASCII letters, digits, underscores, dots or hyphens, starting with a letter or digit"
  end
  name
end

def nm_interface(value, label)
  unless String === value && value.ascii_only? && value.match?(/\A[A-Za-z0-9_.-]{1,15}\z/) && !%w[. .. lo].include?(value)
    raise "#{label} must be a literal Linux interface name other than lo"
  end
  value
end

def nm_integer(value, range, label)
  unless Integer === value && range.cover?(value)
    raise "#{label} must be an integer in #{range}"
  end
  value
end

def nm_extensions(value, label)
  settings = {}
  validate.extra_lines(value, label).each do |line|
    line = line.strip
    next if line.empty? || line.start_with?("#")

    match = /\A(metered|autoconnect-retries)[ \t]*=[ \t]*(-?\d{1,10})\z/.match(line)
    raise "#{label} accepts only metered and autoconnect-retries settings" unless match

    key, input = match.captures
    raise "#{label} contains duplicate #{key}" if settings.key?(key)

    range = key == "metered" ? (0..2) : (-1..2147483647)
    settings[key] = nm_integer(input.to_i, range, "#{label} #{key}")
  end
  settings
end

def nm_uuid(name)
  bytes = Digest::SHA256.digest("https://github.com/xingjianxu/dotm/builtin/network/networkmanager\0#{name}").bytes.first(16)
  # RFC 9562 variant and version for a UUID derived from a custom hash.
  bytes[6] = 0x80 | (bytes[6] & 0x0f)
  bytes[8] = 0x80 | (bytes[8] & 0x3f)
  bytes.pack("C*").unpack1("H*").unpack("a8a4a4a4a12").join("-")
end

def nm_connection(name, raw, global_extra)
  label = "connections #{name.inspect}"
  common = [:type, :interface, :autoconnect, :autoconnect_priority, :activate, :ipv4, :ipv6, :extra_config]
  by_type = {
    ethernet: [],
    wifi: [:ssid, :security, :psk_secret, :hidden],
    bond: [:ports, :mode],
    vlan: [:parent, :vlan_id],
    bridge: [:ports, :stp]
  }
  values = validate.mapping(raw, common + by_type.values.flatten, label, required: [:type])
  type = validate.enum(values[:type], by_type.keys, "#{label} type")
  invalid = values.keys - common - by_type.fetch(type)
  raise "#{label} #{type.inspect} does not accept #{invalid.inspect}" unless invalid.empty?

  interface = values[:interface]
  unless type == :wifi && interface.nil?
    values[:interface] = nm_interface(interface, "#{label} interface")
  end
  values[:autoconnect] = validate.bool(values.fetch(:autoconnect, true), "#{label} autoconnect")
  values[:activate] = validate.bool(values.fetch(:activate, false), "#{label} activate")
  values[:autoconnect_priority] = nm_integer(values.fetch(:autoconnect_priority, 0), -999..999, "#{label} autoconnect_priority")
  values[:extra_config] = global_extra.merge(nm_extensions(values[:extra_config], "#{label} extra_config"))
  values[:uuid] = nm_uuid(name)

  case type
  when :wifi
    ssid = values[:ssid]
    unless String === ssid && ssid.valid_encoding? && (ssid.ascii_only? || ssid.encoding == Encoding::UTF_8) &&
        (1..32).cover?(ssid.bytesize) && !ssid.match?(/[[:cntrl:]]/)
      raise "#{label} ssid must be 1 to 32 UTF-8 bytes without control characters"
    end
    security = validate.enum(values.fetch(:security, :wpa_psk), [:wpa_psk, :open], "#{label} security")
    values[:hidden] = validate.bool(values.fetch(:hidden, false), "#{label} hidden")
    if security == :wpa_psk
      name_of_secret = validate.secret_name(values[:psk_secret], "#{label} psk_secret")
      values[:psk] = secret(name_of_secret, scope: :system, format: :nm_psk)
    elsif values.key?(:psk_secret)
      raise "#{label} psk_secret requires WPA-PSK"
    end
  when :bond, :bridge
    if values.key?(:ports) || type == :bond
      values[:ports] = validate.list(values[:ports], "#{label} ports", allow_single: true) do |port, field|
        nm_connection_name(port, field)
      end.sort
    end
    if type == :bond
      values[:mode] = validate.enum(values.fetch(:mode, :active_backup), [:active_backup, :lacp], "#{label} mode")
    else
      values[:stp] = validate.bool(values.fetch(:stp, true), "#{label} stp")
    end
  when :vlan
    values[:parent] = nm_connection_name(values[:parent], "#{label} parent")
    values[:vlan_id] = nm_integer(values[:vlan_id], 1..4094, "#{label} vlan_id")
  end
  values
end

def nm_ip(value, family, label)
  address = IPAddr.new(validate.ip(value, label))
  unless family == (address.ipv4? ? 4 : 6)
    raise "#{label} must be IPv#{family}"
  end
  address
end

def nm_cidr(value, family, label, route: false)
  match = /\A([^\/]+)\/(\d{1,3})\z/.match(value) if String === value && value.valid_encoding?
  raise "#{label} requires an IPv#{family} address with a CIDR prefix" unless match

  address = nm_ip(match[1], family, label)
  prefix = nm_integer(match[2].to_i, (route ? 0 : 1)..(family == 4 ? 32 : 128), "#{label} prefix")
  if route && address.mask(prefix) != address
    raise "#{label} must be a network address for its prefix"
  end
  "#{address}/#{prefix}"
end

def nm_route(value, family, label)
  route = validate.mapping(value, [:to, :via, :metric], label, required: [:to])
  destination = nm_cidr(route[:to], family, "#{label} to", route: true)
  if route.key?(:via)
    via = nm_ip(route[:via], family, "#{label} via").to_s
  end
  if route.key?(:metric)
    metric = nm_integer(route[:metric], 0..4294967295, "#{label} metric")
  end
  [destination, via, metric]
end

def nm_ip_section(raw, family, default, label)
  values = validate.mapping(raw, [:method, :addresses, :gateway, :dns, :ignore_auto_dns, :route_metric, :never_default, :routes], label)
  method = validate.enum(values.fetch(:method, default), [:auto, :manual, :disabled], "#{label} method")
  lines = ["[ipv#{family}]\n", "method=#{method}\n"]
  if method == :disabled
    raise "#{label} method :disabled accepts no additional fields" unless (values.keys - [:method]).empty?
    return lines
  end

  if method == :manual
    addresses = validate.list(values[:addresses], "#{label} addresses", allow_single: true) do |address, field|
      nm_cidr(address, family, field)
    end
    addresses.each_with_index { |address, i| lines << "address#{i + 1}=#{address}\n" }
    if values.key?(:gateway)
      lines << "gateway=#{nm_ip(values[:gateway], family, "#{label} gateway")}\n"
    end
  elsif values.key?(:addresses) || values.key?(:gateway)
    raise "#{label} addresses and gateway require method :manual"
  end

  if values.key?(:dns)
    addresses = validate.list(values[:dns], "#{label} dns", allow_single: true) do |address, field|
      nm_ip(address, family, field).to_s
    end
    lines << "dns=#{addresses.join(';')};\n"
  end
  if values.key?(:ignore_auto_dns)
    raise "#{label} ignore_auto_dns requires method :auto" unless method == :auto

    lines << "ignore-auto-dns=#{validate.bool(values[:ignore_auto_dns], "#{label} ignore_auto_dns")}\n"
  end
  if values.key?(:route_metric)
    lines << "route-metric=#{nm_integer(values[:route_metric], 0..4294967295, "#{label} route_metric")}\n"
  end
  if values.key?(:never_default)
    never_default = validate.bool(values[:never_default], "#{label} never_default")
    raise "#{label} never_default conflicts with gateway" if never_default && values.key?(:gateway)

    lines << "never-default=#{never_default}\n"
  end

  if values.key?(:routes)
    routes = validate.list(values[:routes], "#{label} routes", allow_single: true) do |route, field|
      nm_route(route, family, field)
    end
    if routes.any? { |destination, _, _| destination.end_with?("/0") } && (never_default || values.key?(:gateway))
      raise "#{label} default route conflicts with gateway or never_default"
    end
    routes.each_with_index do |(destination, via, metric), i|
      value = [destination, via, metric]
      value.pop while value.last.nil?
      lines << "route#{i + 1}=#{value.join(',')}\n"
    end
  end
  lines
end

def nm_render(name, profile, profiles, controller, vlan_parent)
  type = profile.fetch(:type)
  lines = ["# Managed by dotm (builtin/network/networkmanager)\n"]
  # Track the settings that control activation but are not NetworkManager properties.
  lines << "# dotm activate=true\n" if profile[:activate]
  if profile[:ports]
    lines << "# dotm ports=#{profile[:ports].join(',')}\n"
  end

  lines.concat(["\n[connection]\n", "id=#{name}\n", "uuid=#{profile[:uuid]}\n", "type=#{type}\n"])
  lines << "interface-name=#{profile[:interface]}\n" if profile[:interface]
  lines << "autoconnect=#{profile[:autoconnect]}\n"
  lines << "autoconnect-priority=#{profile[:autoconnect_priority]}\n"
  lines << "autoconnect-ports=1\n" if profile[:ports]
  if controller
    lines << "controller=#{controller[:uuid]}\n"
    lines << "port-type=#{controller[:type]}\n"
  end
  profile[:extra_config].sort.each { |key, value| lines << "#{key}=#{value}\n" }
  lines << "\n[#{type}]\n"
  case type
  when :wifi
    ssid = profile[:ssid]
    unless ssid.match?(/\A[\x20-\x7e]+\z/) && ssid == ssid.strip && !ssid.include?(";") && !ssid.include?("\\")
      ssid = ssid.bytes.join(";") + ";"
    end
    lines << "ssid=#{ssid}\n" << "mode=infrastructure\n" << "hidden=#{profile[:hidden]}\n"
    if profile[:psk]
      lines.concat(["\n[wifi-security]\n", "key-mgmt=wpa-psk\n", "proto=rsn;\n", "psk=", profile[:psk], "\n"])
    end
  when :bond
    mode = profile[:mode] == :lacp ? "802.3ad" : "active-backup"
    lines << "mode=#{mode}\n" << "miimon=100\n"
  when :bridge
    lines << "stp=#{profile[:stp]}\n"
  when :vlan
    lines << "id=#{profile[:vlan_id]}\n" << "parent=#{profiles.fetch(profile[:parent])[:uuid]}\n"
  end

  if controller
    if profile.key?(:ipv4) || profile.key?(:ipv6)
      raise "connections #{name.inspect}: controller ports cannot configure ipv4 or ipv6"
    end
  else
    default = vlan_parent ? :disabled : :auto
    {ipv4: 4, ipv6: 6}.each do |key, family|
      label = "connections #{name.inspect} #{key}"
      lines << "\n"
      lines.concat(nm_ip_section(profile.fetch(key, {}), family, default, label))
    end
  end
  concat(*lines)
end
