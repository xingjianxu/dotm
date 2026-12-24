scope :system

param :role, default: :dns, values: [:dns, :router]
param :package, default: "dnsmasq", values: ["dnsmasq", nil]
param :interfaces
param :upstreams
param :resolv_file
param :cache_size, default: 40960
param :forward_zones, merge: :by_key, default: {}
param :hosts, merge: :by_key, default: {}
param :pools, merge: :by_key, default: {}
param :dhcp_authoritative, default: false
param :domain
param :domain_search
param :extra_config

port :dnsmasq, fixed: 53

def interface_name(value, label)
  unless String === value && value.match?(/\A[A-Za-z0-9_.-]{1,15}\z/) && ![".", ".."].include?(value)
    raise "#{label} requires a literal Linux interface name"
  end
  value
end

def addresses(value, label)
  validate.list(value, label, allow_single: true) do |ip, field|
    IPAddr.new(validate.ip(ip, field)).to_s
  end
end

def dnsmasq_domain(value, label)
  validate.domain(value, label)
  if value.bytesize > 253 || value.split(".").any? { |part| part.bytesize > 63 }
    raise "#{label}: domain exceeds DNS length limits"
  end
  value.downcase
end

def dnsmasq_resolv_file(value)
  if String === value && value.ascii_only? && value.start_with?("/") && value.bytesize <= 4095
    components = value.delete_prefix("/").split("/", -1)
    literal = components.all? do |part|
      part.match?(/\A[A-Za-z0-9._-]{1,255}\z/) && ![".", ".."].include?(part)
    end
    return value if components.length >= 2 && literal
  end
  raise "resolv_file must be an absolute path with at least one literal directory and a file name"
end

lines = ["# Managed by dotm (builtin/network/dnsmasq)", "bind-dynamic"]
unless (cache_size = params[:cache_size]).nil?
  unless Integer === cache_size && (0..5_000_000).cover?(cache_size)
    raise "cache_size must be an integer in 0..5000000"
  end
  lines << "cache-size=#{cache_size}"
end

if params[:role] == :router
  raise "interfaces: use pools[].interface in the router role" if param_provided?(:interfaces)
  include_file "pools.rb"
  pools = validate.keyed_entries(params[:pools], "pools").compact.sort.map.with_index do |(name, raw), index|
    # This tag is longer than a Linux interface name, which dnsmasq also uses as a DHCP tag.
    dnsmasq_pool(raw, "pools #{name.inspect}", "dotmdnsmasqpool#{index + 1}")
  end
  raise "pools requires at least one address pool in the router role" if pools.empty?
  check_pool_conflicts(pools)
  if pools.any? { |p| p[:interface].nil? }
    lines << "local-service=net"
  else
    active_interfaces = pools.map { |p| p[:interface] }.uniq.sort
    active_interfaces.each { |iface| lines << "interface=#{iface}" }
    output :interfaces, active_interfaces
  end
  if validate.bool(params[:dhcp_authoritative], "dhcp_authoritative")
    lines << "dhcp-authoritative"
  end
  unless params[:domain].nil?
    domain_name = dnsmasq_domain(params[:domain], "domain")
    lines << "domain=#{domain_name}"
    output :domain, domain_name
  end
  unless params[:domain_search].nil?
    names = validate.list(params[:domain_search], "domain_search", allow_single: true) do |name, label|
      dnsmasq_domain(name, label)
    end
    lines << "dhcp-option=option:domain-search,#{names.join(',')}"
  end
  lines << "enable-ra" if pools.any? { |p| p[:ipv6] }
  pools.each { |pool| lines.concat(pool[:lines]) }
else
  [:pools, :dhcp_authoritative, :domain, :domain_search].each do |name|
    raise "#{name}: requires role: :router" if param_provided?(name)
  end
  names = params[:interfaces].nil? ? "lo" : params[:interfaces]
  active_interfaces = validate.list(names, "interfaces", allow_single: true) { |v, l| interface_name(v, l) }.sort
  active_interfaces.each do |iface|
    lines << "interface=#{iface}"
  end
  output :interfaces, active_interfaces
end

if !params[:resolv_file].nil?
  raise "resolv_file and upstreams are mutually exclusive" unless params[:upstreams].nil?
  lines << "resolv-file=#{dnsmasq_resolv_file(params[:resolv_file])}"
elsif !params[:upstreams].nil?
  lines << "no-resolv"
  addresses(params[:upstreams], "upstreams").each { |ip| lines << "server=#{ip}" }
end
[:forward_zones, :hosts].each do |name|
  entries = validate.keyed_entries(params[name], name.to_s)
  params[name].each_key do |domain|
    dnsmasq_domain(domain, name.to_s)
  end
  entries.sort.each do |domain, value|
    next if value.nil?
    ips = addresses(value, "#{name} #{domain.inspect}")
    if name == :forward_zones
      ips.each { |ip| lines << "server=/#{domain}/#{ip}" }
    else
      # A terminal dot distinguishes a numeric DNS name from an address or TTL.
      hostname = domain.match?(/\A[0-9.]+\z/) ? "#{domain}." : domain
      ips.sort.each { |ip| lines << "host-record=#{hostname},#{ip}" }
    end
  end
end

validate.extra_lines(params[:extra_config]).each do |line|
  line = line.strip
  unless line.empty? || line.start_with?("#") ||
      line.match?(/\A(?:log-queries(?:=(?:extra|proto))?|log-dhcp|(?:local-ttl|neg-ttl)=[A-Za-z0-9]+)\z/)
    raise "extra_config only accepts comments, log-queries, log-dhcp, local-ttl and neg-ttl"
  end
  lines << line
end

packages params[:package] if params[:package]
path = "/etc/dnsmasq.conf"
package_config path, package: params[:package], service: "dnsmasq.service", content: lines.join("\n") + "\n",
  validate: ["/usr/bin/dnsmasq", "--test", "-C", "%s"]
systemd.enable "dnsmasq.service", restart_on: [path]
