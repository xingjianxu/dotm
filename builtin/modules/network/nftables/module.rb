scope :system

param :role, required: true, values: [:host, :gateway]
param :package, default: "nftables", values: ["nftables", nil]
param :loader, default: :systemd, values: [:systemd, :external]
param :input_policy, default: :unmanaged, values: [:unmanaged, :drop]
param :forward_policy, default: :accept, values: [:accept, :drop, :unmanaged]
param :ipv6_forward_policy, default: :unmanaged, values: [:unmanaged, :drop]
param :allow_input, merge: :by_key, default: {}
param :forward, merge: :by_key, default: {}
param :ipv6_forward, merge: :by_key, default: {}
param :source_nat, merge: :by_key, default: {}
param :port_forward, merge: :by_key, default: {}
param :local_redirect, merge: :by_key, default: {}
param :mss_clamp, merge: :set
param :extra_config

gateway = params[:role] == :gateway
unless gateway
  [:input_policy, :forward_policy, :ipv6_forward_policy, :forward, :ipv6_forward,
    :source_nat, :port_forward, :local_redirect, :mss_clamp].each do |name|
    raise "#{name}: requires role: :gateway" if param_provided?(name)
  end
end
filter_input = !gateway || params[:input_policy] == :drop
filter_forward = gateway && params[:forward_policy] != :unmanaged
restrict_forward = gateway && params[:forward_policy] == :drop
restrict_ipv6_forward = gateway && params[:ipv6_forward_policy] == :drop

entries = lambda do |name|
  validate.keyed_entries(params[name], name.to_s).sort_by(&:first).filter_map do |key, value|
    ["#{name} #{key.inspect}", value] unless value.nil?
  end
end

interface = lambda do |value, label|
  unless String === value && value.ascii_only? && value.match?(/\A[A-Za-z0-9_.-]{1,15}\z/) &&
      value != "." && value != ".."
    raise "#{label} must be a literal Linux interface name of 1 to 15 ASCII characters"
  end
  value
end
interface_list = lambda do |value, label, allow_single: true|
  validate.list(value, label, allow_single: allow_single) do |item, item_label|
    interface.call(item, item_label)
  end.sort
end

interface_match = lambda do |ingress, egress|
  "iifname \"#{ingress}\" oifname \"#{egress}\""
end

protocols = lambda do |value, label|
  validate.enum(value, [:tcp, :udp, :tcp_udp], label)
  value == :tcp_udp ? [:tcp, :udp] : [value]
end
port_match = lambda do |value, label|
  ports = validate.list(value, label, allow_single: true) do |item, item_label|
    validate.port(item, item_label)
  end.sort
  ports.size == 1 ? ports.first : "{ #{ports.join(', ')} }"
end
address = lambda do |value, label, ipv4: false, cidr: false|
  unless String === value
    raise "#{label} must be a literal IP address"
  end
  host, prefix = cidr ? value.split("/", 2) : [value, nil]
  ip = IPAddr.new(validate.ip(host, label))
  raise "#{label} requires IPv4" if ipv4 && !ip.ipv4?
  if prefix
    limit = ip.ipv4? ? 32 : 128
    unless prefix.match?(/\A(?:0|[1-9][0-9]{0,2})\z/) && prefix.to_i <= limit
      raise "#{label} has an invalid CIDR prefix"
    end
    ip.mask(prefix.to_i)
  else
    ip
  end
end
address_match = lambda do |field, network, prefix|
  family = network.ipv4? ? "ip" : "ip6"
  "#{family} #{field} #{network}#{"/#{network.prefix}" if prefix}"
end

input = entries.call(:allow_input).flat_map do |label, raw|
  raise "#{label}: requires input_policy: :drop in the gateway role" unless filter_input

  rule = validate.mapping(raw, [:protocol, :ports, :interface, :source], label, required: [:protocol, :ports])
  ports = port_match.call(rule[:ports], "#{label} ports")
  matches = []
  matches << "iifname \"#{interface.call(rule[:interface], "#{label} interface")}\"" unless rule[:interface].nil?
  unless rule[:source].nil?
    source = address.call(rule[:source], "#{label} source", cidr: true)
    matches << address_match.call("saddr", source, rule[:source].include?("/"))
  end
  protocols.call(rule[:protocol], "#{label} protocol").map do |protocol|
    [*matches, "#{protocol} dport #{ports} accept"].join(" ")
  end
end

forward_pairs = entries.call(:forward).flat_map do |label, raw|
  raise "#{label}: requires forward_policy: :drop" unless restrict_forward

  rule = validate.mapping(raw, [:interfaces, :in_interface, :out_interface], label)
  if rule.key?(:interfaces)
    if rule.key?(:in_interface) || rule.key?(:out_interface)
      raise "#{label}: interfaces is mutually exclusive with in_interface and out_interface"
    end

    group = interface_list.call(rule[:interfaces], "#{label} interfaces", allow_single: false)
    raise "#{label}: interfaces requires at least two distinct interfaces" if group.size < 2

    group.permutation(2).to_a
  else
    unless rule.key?(:in_interface) && rule.key?(:out_interface)
      raise "#{label} requires both in_interface and out_interface"
    end

    ingress = interface_list.call(rule[:in_interface], "#{label} in_interface")
    egress = interface_list.call(rule[:out_interface], "#{label} out_interface")
    raise "#{label} requires disjoint in_interface and out_interface sets" if ingress.intersect?(egress)

    ingress.product(egress)
  end
end.uniq.sort

ipv6_forward = entries.call(:ipv6_forward).flat_map do |label, raw|
  raise "#{label}: requires ipv6_forward_policy: :drop" unless restrict_ipv6_forward

  interfaces = [:in_interface, :out_interface]
  restrictions = [:destination, :protocol, :ports]
  rule = validate.mapping(raw, [*interfaces, *restrictions], label, required: interfaces)
  ingress = interface.call(rule[:in_interface], "#{label} in_interface")
  egress = interface.call(rule[:out_interface], "#{label} out_interface")
  raise "#{label} requires different in_interface and out_interface values" if ingress == egress

  match = "meta nfproto ipv6 #{interface_match.call(ingress, egress)}"
  next ["#{match} ct state new accept"] unless rule.keys.intersect?(restrictions)

  unless restrictions.all? { |key| rule.key?(key) }
    raise "#{label} requires destination, protocol and ports together"
  end
  destination = address.call(rule[:destination], "#{label} destination")
  raise "#{label} destination requires IPv6" unless destination.ipv6?
  raise "#{label} destination cannot be an IPv4-mapped address" if destination.ipv4_mapped?

  ports = port_match.call(rule[:ports], "#{label} ports")
  protocols.call(rule[:protocol], "#{label} protocol").map do |protocol|
    "#{match} ip6 daddr #{destination} #{protocol} dport #{ports} ct state new accept"
  end
end.uniq

nat_network = lambda do |value, label|
  next if value.nil?

  network = address.call(value, label, ipv4: true, cidr: true)
  network unless network.prefix.zero?
end
source_nat = entries.call(:source_nat).flat_map do |label, raw|
  rule = validate.mapping(raw, [:in_interface, :out_interface, :source, :destination, :snat_to], label,
    required: [:in_interface, :out_interface])
  ingress = interface_list.call(rule[:in_interface], "#{label} in_interface")
  egress = interface_list.call(rule[:out_interface], "#{label} out_interface")
  if ingress.intersect?(egress)
    raise "#{label} requires different in_interface and out_interface values"
  end

  source = nat_network.call(rule[:source], "#{label} source")
  destination = nat_network.call(rule[:destination], "#{label} destination")
  target = address.call(rule[:snat_to], "#{label} snat_to", ipv4: true) unless rule[:snat_to].nil?
  ingress.product(egress).map do |in_iface, out_iface|
    { label: label, ingress: in_iface, egress: out_iface, source: source, destination: destination, target: target }
  end
end
overlap = lambda do |left, right|
  left.nil? || right.nil? || left.include?(right) || right.include?(left)
end
source_nat.group_by { |rule| rule.values_at(:ingress, :egress) }.each_value do |rules|
  rules.combination(2).each do |left, right|
    if overlap.call(left[:source], right[:source]) && overlap.call(left[:destination], right[:destination])
      raise "#{left[:label]} and #{right[:label]} have overlapping source NAT matches"
    end
  end
end

port_forward = entries.call(:port_forward).flat_map do |label, raw|
  rule = validate.mapping(raw, [:in_interface, :protocol, :port, :destination, :to_address, :to_port], label,
    required: [:in_interface, :protocol, :port, :to_address])
  ingress = interface.call(rule[:in_interface], "#{label} in_interface")
  port = validate.port(rule[:port], "#{label} port")
  target_port = rule[:to_port].nil? ? port : validate.port(rule[:to_port], "#{label} to_port")
  destination = address.call(rule[:destination], "#{label} destination", ipv4: true) unless rule[:destination].nil?
  target = address.call(rule[:to_address], "#{label} to_address", ipv4: true)
  protocols.call(rule[:protocol], "#{label} protocol").map do |protocol|
    { label: label, ingress: ingress, protocol: protocol, port: port, destination: destination,
      target: target, target_port: target_port }
  end
end
port_forward.group_by { |rule| rule.values_at(:ingress, :protocol, :port) }.each_value do |rules|
  rules.combination(2).each do |left, right|
    if left[:destination].nil? || right[:destination].nil? || left[:destination] == right[:destination]
      raise "#{left[:label]} and #{right[:label]} have overlapping port forward matches"
    end
  end
end

redirects = validate.keyed_entries(params[:local_redirect], "local_redirect").sort.flat_map do |name, raw|
  next [] if raw.nil?

  label = "local_redirect #{name.inspect}"
  unless name.match?(/\A[a-z][a-z0-9_]{0,31}\z/)
    raise "#{label}: name must start with an ASCII lowercase letter and contain at most 32 lowercase letters, digits or underscores"
  end
  required = [:in_interface, :destination, :protocol, :port, :to_port]
  rule = validate.mapping(raw, [*required, :local_output], label, required: required)
  ingress = interface.call(rule[:in_interface], "#{label} in_interface")
  destination = address.call(rule[:destination], "#{label} destination", ipv4: true)
  port = validate.port(rule[:port], "#{label} port")
  target_port = validate.port(rule[:to_port], "#{label} to_port")
  raise "#{label} requires different port and to_port values" if port == target_port

  local_output = validate.bool(rule.fetch(:local_output, false), "#{label} local_output")
  protocols.call(rule[:protocol], "#{label} protocol").map do |protocol|
    { label: label, ingress: ingress, protocol: protocol, port: port,
      destination: destination, target_port: target_port, local_output: local_output }
  end
end

redirects.group_by { |rule| rule.values_at(:destination, :protocol, :port) }.each_value do |rules|
  rules.combination(2).each do |left, right|
    if left[:ingress] == right[:ingress] || (left[:local_output] && right[:local_output])
      raise "#{left[:label]} and #{right[:label]} have overlapping local redirect matches"
    end
  end
end
redirects.each do |rule|
  conflict = port_forward.find do |other|
    other.values_at(:ingress, :protocol, :port) == rule.values_at(:ingress, :protocol, :port) &&
      (other[:destination].nil? || other[:destination] == rule[:destination])
  end
  raise "#{rule[:label]} and #{conflict[:label]} have overlapping DNAT matches" if conflict
end

mss_clamp = params[:mss_clamp].nil? ? [] : interface_list.call(params[:mss_clamp], "mss_clamp")

include_file "local_redirect.rb" unless redirects.empty?

postrouting = []
prerouting = []
forward = forward_pairs.map do |ingress, egress|
  "meta nfproto ipv4 #{interface_match.call(ingress, egress)} ct state new accept"
end
source_nat.each do |rule|
  interfaces = interface_match.call(rule[:ingress], rule[:egress])
  source, destination = rule.values_at(:source, :destination)
  addresses = []
  addresses << address_match.call("saddr", source, source.prefix < 32) if source
  addresses << address_match.call("daddr", destination, destination.prefix < 32) if destination
  match = [interfaces, *addresses].join(" ")
  translation = rule[:target] ? "snat to #{rule[:target]}" : "masquerade"
  postrouting << "#{match} #{translation}"
  if restrict_forward
    forward_match = addresses.empty? ? "meta nfproto ipv4 #{match}" : match
    forward << "#{forward_match} ct state new accept"
  end
end
# Conntrack's DNAT status also covers translations performed by other tables.
dnat_label = 127
label_dnat = " ct label set #{dnat_label}" if restrict_forward
port_forward.each do |rule|
  ingress = "iifname \"#{rule[:ingress]}\""
  destination = rule[:destination]
  local_ip_match = " ip daddr #{destination}" if destination
  protocol, port, target, target_port = rule.values_at(:protocol, :port, :target, :target_port)
  prerouting << "#{ingress} fib daddr type local#{local_ip_match} #{protocol} dport #{port}#{label_dnat} dnat to #{target}:#{target_port}"
  if restrict_forward
    original_ip_match = " ct original ip daddr #{destination}" if destination
    forward << "#{ingress} ip daddr #{target} #{protocol} dport #{target_port} ct state new ct status dnat ct label #{dnat_label}#{original_ip_match} ct original proto-dst #{port} accept"
  end
end

extra = validate.extra_lines(params[:extra_config])
allowed_chains = []
allowed_chains << "inet dotm_filter input_extra" if filter_input
allowed_chains << "inet dotm_filter forward_extra" if filter_forward
allowed_chains.concat(["ip dotm_nat prerouting_extra", "ip dotm_nat postrouting_extra"]) if gateway
extra.each do |line|
  directive = line.strip
  unless directive.include?("\\")
    next if directive.empty? || directive.start_with?("#")
    # nft's quoted strings may span lines. End each string before processing the next line.
    if !directive.match?(/[;{}]/) && directive.match?(/\A(?:[^"#]|"[^"]*")*(?:#.*)?\z/)
      next if allowed_chains.any? { |chain| directive.start_with?("add rule #{chain} ") }
    end
  end
  raise "extra_config permits comments and single add rule statements for active extension chains"
end

# Recreate only the reserved tables in one transaction, including when the role changes.
cleanup = ["destroy table inet dotm_filter", "destroy table ip dotm_nat"]
lines = ["# Managed by dotm (builtin/network/nftables)", *cleanup]
chain = lambda do |name, hook, extension, rules|
  lines << "  chain #{extension} {}"
  lines << "  chain #{name} {"
  lines << "    #{hook}"
  lines.concat(rules.map { |rule| "    #{rule}" })
  lines << "  }"
end

if filter_input || filter_forward || restrict_ipv6_forward || !mss_clamp.empty?
  lines << "table inet dotm_filter {"
  unless mss_clamp.empty?
    lines << "  chain forward_mangle {"
    lines << "    type filter hook forward priority mangle; policy accept;"
    mss_clamp.each do |iface|
      lines << "    iifname \"#{iface}\" tcp flags syn / syn,rst tcp option maxseg size set rt mtu"
      lines << "    oifname \"#{iface}\" tcp flags syn / syn,rst tcp option maxseg size set rt mtu"
    end
    lines << "  }"
  end
  if filter_input
    chain.call("input", "type filter hook input priority filter; policy drop;", "input_extra", [
      'iifname "lo" accept',
      "ct state invalid drop",
      "ct state { established, related } accept",
      "ip protocol icmp accept",
      "meta nfproto ipv6 meta l4proto ipv6-icmp accept",
      *input,
      "jump input_extra"
    ])
  end
  if filter_forward
    rules = [
      "meta nfproto ipv4 ct state invalid drop",
      "meta nfproto ipv4 ct state { established, related } accept",
      *forward.uniq,
      "meta nfproto ipv4 jump forward_extra"
    ]
    rules << "meta nfproto ipv4 drop" if restrict_forward
    chain.call("forward", "type filter hook forward priority filter; policy accept;", "forward_extra", rules)
  end
  if restrict_ipv6_forward
    lines << "  chain ipv6_forward {"
    lines << "    type filter hook forward priority filter; policy accept;"
    lines << "    meta nfproto ipv6 ct state invalid drop"
    lines << "    meta nfproto ipv6 ct state { established, related } accept"
    lines.concat(ipv6_forward.map { |rule| "    #{rule}" })
    lines << "    meta nfproto ipv6 drop"
    lines << "  }"
  end
  lines << "}"
end
if gateway
  lines << "table ip dotm_nat {"
  chain.call("prerouting", "type nat hook prerouting priority dstnat; policy accept;", "prerouting_extra",
    [*prerouting, "jump prerouting_extra"])
  chain.call("postrouting", "type nat hook postrouting priority srcnat; policy accept;", "postrouting_extra",
    [*postrouting, "jump postrouting_extra"])
  lines.concat(local_redirect_chains(redirects, prefix: "local_redirect_")) unless redirects.empty?
  lines << "}"
end

packages params[:package] unless params[:package].nil?
native_loader = params[:loader] == :systemd
config = native_loader ? "/etc/nftables.conf" : "/etc/nftables.d/50-dotm.nft"
content = [*lines, *extra].join("\n") + "\n"
validator = ["/usr/bin/nft", "-c", "-f", "%s"]

if native_loader
  unit = "nftables.service"
  package_config config, package: params[:package], service: unit, content: content, validate: validator
  dropin = "50-dotm-config.conf"
  systemd.dropin unit, dropin do
    service "RemainAfterExit" => true, "ExecReload" => "/usr/bin/nft -f #{config}"
  end
  systemd.enable unit, reload_on: [config, "/etc/systemd/system/#{unit}.d/#{dropin}"]
else
  directory "/etc/nftables.d", owner: "root", group: "root", mode: 0o755
  file config, content: content, owner: "root", group: "root", mode: 0o644, validate: validator
end
