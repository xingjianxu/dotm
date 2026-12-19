scope :system

param :role, required: true, values: [:host, :gateway]
param :package, default: "nftables", values: ["nftables", nil]
param :loader, default: :systemd, values: [:systemd, :external]
param :input_policy, default: :unmanaged, values: [:unmanaged, :drop]
param :forward_policy, default: :drop, values: [:unmanaged, :drop]
param :allow_input, merge: :by_key, default: {}
param :source_nat, merge: :by_key, default: {}
param :port_forward, merge: :by_key, default: {}
param :local_redirect, merge: :by_key, default: {}
param :extra_config

gateway = params[:role] == :gateway
unless gateway
  [:input_policy, :forward_policy, :source_nat, :port_forward, :local_redirect].each do |name|
    raise "#{name}: requires role: :gateway" if param_provided?(name)
  end
end
filter_input = !gateway || params[:input_policy] == :drop
filter_forward = gateway && params[:forward_policy] == :drop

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
protocols = lambda do |value, label|
  validate.enum(value, [:tcp, :udp, :tcp_udp], label)
  value == :tcp_udp ? [:tcp, :udp] : [value]
end
address = lambda do |value, label, ipv4: false, cidr: false, require_cidr: false|
  unless String === value
    raise "#{label} must be a literal IP address#{' with a CIDR prefix' if require_cidr}"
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
  elsif require_cidr
    raise "#{label} requires a CIDR prefix"
  else
    ip
  end
end
source_match = lambda do |network, prefix|
  family = network.ipv4? ? "ip" : "ip6"
  "#{family} saddr #{network}#{"/#{network.prefix}" if prefix}"
end

input = entries.call(:allow_input).flat_map do |label, raw|
  raise "#{label}: requires input_policy: :drop in the gateway role" unless filter_input

  rule = validate.mapping(raw, [:protocol, :ports, :interface, :source], label, required: [:protocol, :ports])
  ports = validate.list(rule[:ports], "#{label} ports", allow_single: true) do |value, item_label|
    validate.port(value, item_label)
  end.sort
  port_match = ports.size == 1 ? ports.first : "{ #{ports.join(', ')} }"
  matches = []
  matches << "iifname \"#{interface.call(rule[:interface], "#{label} interface")}\"" unless rule[:interface].nil?
  unless rule[:source].nil?
    source = address.call(rule[:source], "#{label} source", cidr: true)
    matches << source_match.call(source, rule[:source].include?("/"))
  end
  protocols.call(rule[:protocol], "#{label} protocol").map do |protocol|
    [*matches, "#{protocol} dport #{port_match} accept"].join(" ")
  end
end

source_nat = entries.call(:source_nat).map do |label, raw|
  rule = validate.mapping(raw, [:in_interface, :out_interface, :source, :snat_to], label,
    required: [:in_interface, :out_interface, :source])
  ingress = interface.call(rule[:in_interface], "#{label} in_interface")
  egress = interface.call(rule[:out_interface], "#{label} out_interface")
  raise "#{label} requires different in_interface and out_interface values" if ingress == egress

  network = address.call(rule[:source], "#{label} source", ipv4: true, cidr: true, require_cidr: true)
  target = address.call(rule[:snat_to], "#{label} snat_to", ipv4: true) unless rule[:snat_to].nil?
  { label: label, ingress: ingress, egress: egress, network: network, target: target }
end
source_nat.group_by { |rule| rule.values_at(:ingress, :egress) }.each_value do |rules|
  rules.combination(2).each do |left, right|
    if left[:network].include?(right[:network]) || right[:network].include?(left[:network])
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
  rule = validate.mapping(raw, [*required, :local_output, :health_timeout], label, required: required)
  ingress = interface.call(rule[:in_interface], "#{label} in_interface")
  destination = address.call(rule[:destination], "#{label} destination", ipv4: true)
  port = validate.port(rule[:port], "#{label} port")
  target_port = validate.port(rule[:to_port], "#{label} to_port")
  raise "#{label} requires different port and to_port values" if port == target_port

  local_output = validate.bool(rule.fetch(:local_output, false), "#{label} local_output")
  timeout = rule[:health_timeout]
  unless timeout.nil? || (Integer === timeout && (1..86_400).cover?(timeout))
    raise "#{label} health_timeout must be an integer from 1 to 86400 seconds"
  end

  selected_protocols = protocols.call(rule[:protocol], "#{label} protocol")
  if timeout
    # A helper from the previous configuration cannot authorize a changed rule.
    signature = [ingress, destination, rule[:protocol], port, target_port, local_output, timeout].join("|")
    gate = "healthy_#{name}_#{Digest::SHA256.hexdigest(signature)[0, 16]}"
  end
  selected_protocols.map do |protocol|
    { name: name, label: label, ingress: ingress, protocol: protocol, port: port,
      destination: destination, target_port: target_port, local_output: local_output,
      timeout: timeout, gate: gate, declared_protocol: rule[:protocol] }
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

include_file "local_redirect.rb" if param_provided?(:local_redirect)
fixed_redirects, dynamic_redirects = redirects.partition { |rule| rule[:gate].nil? }

postrouting = []
prerouting = []
forward = []
source_nat.each do |rule|
  match = "iifname \"#{rule[:ingress]}\" oifname \"#{rule[:egress]}\" #{source_match.call(rule[:network], true)}"
  translation = rule[:target] ? "snat to #{rule[:target]}" : "masquerade"
  postrouting << "#{match} #{translation}"
  forward << "#{match} ct state new accept"
end
# Conntrack's DNAT status also covers translations performed by other tables.
dnat_label = 127
label_dnat = " ct label set #{dnat_label}" if filter_forward
port_forward.each do |rule|
  ingress = "iifname \"#{rule[:ingress]}\""
  destination = rule[:destination]
  local_ip_match = " ip daddr #{destination}" if destination
  original_ip_match = " ct original ip daddr #{destination}" if destination
  protocol, port, target, target_port = rule.values_at(:protocol, :port, :target, :target_port)
  prerouting << "#{ingress} fib daddr type local#{local_ip_match} #{protocol} dport #{port}#{label_dnat} dnat to #{target}:#{target_port}"
  forward << "#{ingress} ip daddr #{target} #{protocol} dport #{target_port} ct state new ct status dnat ct label #{dnat_label}#{original_ip_match} ct original proto-dst #{port} accept"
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

if filter_input || filter_forward
  lines << "table inet dotm_filter {"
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
    chain.call("forward", "type filter hook forward priority filter; policy accept;", "forward_extra", [
      "meta nfproto ipv4 ct state invalid drop",
      "meta nfproto ipv4 ct state { established, related } accept",
      *forward,
      "meta nfproto ipv4 jump forward_extra",
      "meta nfproto ipv4 drop"
    ])
  end
  lines << "}"
end
if gateway
  lines << "table ip dotm_nat {"
  chain.call("prerouting", "type nat hook prerouting priority dstnat; policy accept;", "prerouting_extra",
    [*prerouting, "jump prerouting_extra"])
  chain.call("postrouting", "type nat hook postrouting priority srcnat; policy accept;", "postrouting_extra",
    [*postrouting, "jump postrouting_extra"])
  lines.concat(local_redirect_chains(fixed_redirects, prefix: "local_redirect_")) unless fixed_redirects.empty?
  lines << "}"
end

packages params[:package] unless params[:package].nil?
native_loader = params[:loader] == :systemd
config = native_loader ? "/etc/nftables.conf" : "/etc/nftables.d/50-dotm.nft"
directory "/etc/nftables.d", owner: "root", group: "root", mode: 0o755 unless native_loader
file config, content: [*lines, *extra].join("\n") + "\n", owner: "root", group: "root", mode: 0o644,
  validate: ["/usr/bin/nft", "-c", "-f", "%s"]

if native_loader
  unit = "nftables.service"
  dropin = "50-dotm-config.conf"
  systemd.dropin unit, dropin do
    service "RemainAfterExit" => true, "ExecReload" => "/usr/bin/nft -f #{config}"
  end
  systemd.enable unit
  action "reload-nftables", watch: [config, "/etc/systemd/system/#{unit}.d/#{dropin}"],
    on_install: :skip, command: ["/usr/bin/systemctl", "reload", unit]
end

declare_local_redirects(dynamic_redirects) if param_provided?(:local_redirect)
