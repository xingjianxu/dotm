def pool_address(value, family, label)
  ip = IPAddr.new(validate.ip(value, label))
  raise "#{label} requires IPv#{family}" unless family == (ip.ipv4? ? 4 : 6)
  ip
end

def pool_subnet(value, family, label)
  addr, bits = value.split("/", 2) if String === value
  unless bits && bits.match?(/\A(?:0|[1-9][0-9]?)\z/) && (family == 4 ? bits.to_i <= 32 : bits == "64")
    raise "#{label} requires an IPv#{family} network with #{family == 4 ? 'a CIDR prefix' : 'prefix /64'}"
  end
  ip = pool_address(addr, family, label)
  net = ip.mask(bits.to_i)
  raise "#{label} has nonzero host bits" unless ip == net
  if family == 6 && (net.to_i.zero? || net.link_local? || IPAddr.new("ff00::/8").include?(net))
    raise "#{label} requires a unicast IPv6 LAN prefix"
  end
  net
end

def pool_range(raw, net, family, label)
  first = pool_address(raw[:start], family, "#{label} start")
  last = pool_address(raw[:end], family, "#{label} end")
  unless net.include?(first) && net.include?(last) && first <= last
    raise "#{label} needs an ordered start and end inside #{net}/#{net.prefix}"
  end
  if family == 4 && net.prefix <= 30 && (first == net || last == net.to_range.last)
    raise "#{label} includes the network or broadcast address"
  end
  first..last
end

def ipv4_pool(value, iface, label, lines)
  raw = validate.mapping(value, [:subnet, :start, :end, :reservations], label, required: [:subnet, :start, :end])
  net = pool_subnet(raw[:subnet], 4, "#{label} subnet")
  range = pool_range(raw, net, 4, label)
  tag = "tag:#{iface}" if iface
  lines << "dhcp-range=#{[tag, range.begin, range.end, net.netmask].compact.join(',')}"
  bindings = validate.keyed_entries(raw.fetch(:reservations, {}), "#{label} reservations").sort.to_h do |mac, value|
    raise "#{label} reservations: invalid MAC #{mac.inspect}" unless mac.match?(/\A(?:[0-9a-f]{2}:){5}[0-9a-f]{2}\z/)
    ip = pool_address(value, 4, "#{label} reservations #{mac}")
    unless net.include?(ip) && (net.prefix > 30 || (ip != net && ip != net.to_range.last))
      raise "#{label} reservation #{ip} must be usable in #{net}/#{net.prefix}"
    end
    lines << "dhcp-host=#{[tag, mac, ip].compact.join(',')}"
    [mac, ip]
  end
  { range: range, subnet: net, reservations: bindings }
end

def ipv6_pool(value, iface, label, lines)
  raw = validate.mapping(value, [:prefix, :mode, :start, :end], label, required: [:prefix, :mode])
  mode = validate.enum(raw[:mode], [:ra_only, :stateless, :stateful], "#{label} mode")
  dynamic = raw[:prefix] == :interface
  net = dynamic ? IPAddr.new("::/64") : pool_subnet(raw[:prefix], 6, "#{label} prefix")
  tag = "tag:#{iface}" if iface
  parts = [tag].compact
  if mode == :stateful
    range = pool_range(raw, net, 6, label)
    raise "#{label} start is the subnet-router anycast address" if range.begin == net
    parts.concat([range.begin, range.end])
  else
    raise "#{label}: start and end require mode: :stateful" if raw.key?(:start) || raw.key?(:end)
    range = net.to_range
    parts << net
  end
  parts << "constructor:#{iface || '*'}" if dynamic
  parts << "ra-only" if mode == :ra_only
  parts << "ra-stateless" if mode == :stateless
  lines << "dhcp-range=#{parts.join(',')},64"
  offsets = (range.begin.to_i - net.to_i)..(range.end.to_i - net.to_i)
  { range: offsets, prefix: dynamic ? :interface : net }
end

def dnsmasq_pool(value, label)
  raw = validate.mapping(value, [:interface, :ipv4, :ipv6], label)
  iface = raw[:interface]
  iface = nil if iface == :"*"
  unless iface.nil?
    interface_name(iface, "#{label} interface")
    # dnsmasq also uses these tags for DHCP protocol and client state.
    if %w[known known-othernet bootp dhcpv6 cpewan-id].include?(iface)
      raise "#{label} interface conflicts with a built-in dnsmasq DHCP tag"
    end
  end
  raise "#{label} requires ipv4 or ipv6" unless raw.key?(:ipv4) || raw.key?(:ipv6)
  lines = []
  ipv4 = ipv4_pool(raw[:ipv4], iface, "#{label} ipv4", lines) if raw.key?(:ipv4)
  ipv6 = ipv6_pool(raw[:ipv6], iface, "#{label} ipv6", lines) if raw.key?(:ipv6)
  { label: label, interface: iface, ipv4: ipv4, ipv6: ipv6, lines: lines }
end

def check_pool_conflicts(pools)
  # RA for a fixed prefix follows the link subnet, ignoring DHCP range tags.
  fixed = pools.find { |pool| pool[:interface] && pool[:ipv6] && pool[:ipv6][:prefix] != :interface }
  if fixed
    other = pools.find { |pool| pool[:interface] != fixed[:interface] }
    if other
      raise "#{fixed[:label]}: fixed IPv6 prefix on #{fixed[:interface].inspect} requires every pool to use that interface; " \
        "#{other[:label]} listens on #{other[:interface] || 'all interfaces'}"
    end
  end

  reserved = {}
  pools.each do |pool|
    next unless pool[:ipv4]
    pool[:ipv4][:reservations].each_value do |ip|
      raise "#{pool[:label]} repeats reserved address #{ip} from #{reserved[ip]}" if reserved.key?(ip)
      reserved[ip] = pool[:label]
    end
  end

  pools.combination(2) do |a, b|
    next if a[:interface] && b[:interface] && a[:interface] != b[:interface]
    [:ipv4, :ipv6].each do |family|
      left, right = a[family], b[family]
      next unless left && right
      if family == :ipv4
        if (left[:subnet].include?(right[:subnet]) || right[:subnet].include?(left[:subnet])) &&
            !(left[:reservations].keys & right[:reservations].keys).empty?
          raise "#{a[:label]} and #{b[:label]} have conflicting MAC reservations"
        end
      elsif left[:prefix] != :interface && right[:prefix] != :interface && left[:prefix] != right[:prefix]
        next
      end
      if left[:range].begin <= right[:range].end && right[:range].begin <= left[:range].end
        raise "#{a[:label]} and #{b[:label]} have overlapping #{family} ranges"
      end
    end
  end
end
