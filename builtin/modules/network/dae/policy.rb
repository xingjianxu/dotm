def dae_routing_options(direct, proxy)
  kinds = %i[domains geosite geoip cidrs]
  routes = {direct: direct, proxy: proxy}.to_h do |outbound, value|
    options = validate.mapping(value, kinds, outbound.to_s)
    lists = kinds.to_h do |kind|
      values = options[kind]
      next [kind, []] if values.nil?

      names = validate.list(values, "#{outbound}.#{kind}", allow_single: true) do |item, label|
        case kind
        when :domains then dae_domain(item, label).downcase
        when :cidrs then dae_cidr(item, label)
        else dae_geo_category(item, label, kind).downcase
        end
      end
      [kind, names.sort]
    end
    [outbound, lists]
  end

  kinds.each do |kind|
    overlap = routes.fetch(:direct).fetch(kind) & routes.fetch(:proxy).fetch(kind)
    unless overlap.empty?
      raise "direct.#{kind} and proxy.#{kind} must not overlap: #{overlap.join(', ')}"
    end
  end
  routes
end

def dae_cidr(value, label)
  unless String === value && value.ascii_only? && (match = /\A([^\/]+)\/(\d{1,3})\z/.match(value))
    raise "#{label} requires an IPv4 or IPv6 CIDR network"
  end

  ip_text, prefix_text = match.captures
  ip = IPAddr.new(validate.ip(ip_text, label))
  max_prefix = ip.ipv4? ? 32 : 128
  prefix = prefix_text.to_i
  unless prefix_text.match?(/\A(?:0|[1-9][0-9]{0,2})\z/) && prefix <= max_prefix
    raise "#{label} prefix must be in 0..#{max_prefix}"
  end
  network = ip.mask(prefix)
  raise "#{label} must use the network address" unless network == ip

  "#{network}/#{prefix}"
end

def dae_structured_routing(routes, geo_files, check_geo_matchers: false, &record_geo_reference)
  domains = routes.filter_map do |outbound, options|
    names = options.fetch(:domains)
    next if names.empty?

    arguments = names.map { |domain| "suffix: '#{domain}'" }.join(", ")
    "domain(#{arguments}) -> #{outbound}"
  end
  geo_rules = {geosite: "domain", geoip: "dip"}.flat_map do |kind, matcher|
    routes.flat_map do |outbound, options|
      options.fetch(kind).map { |category| "#{matcher}(#{kind}:#{category}) -> #{outbound}" }
    end
  end
  cidr_rules = routes.filter_map do |outbound, options|
    cidrs = options.fetch(:cidrs)
    next if cidrs.empty?

    arguments = cidrs.map { |cidr| cidr.include?(":") ? "'#{cidr}'" : cidr }.join(", ")
    "dip(#{arguments}) -> #{outbound}"
  end
  domains + dae_rules(geo_rules, "structured routing", %w[direct proxy], geo_files,
                     check_geo_matchers: check_geo_matchers, &record_geo_reference) + cidr_rules
end

def dae_domain(value, label)
  domain = validate.domain(value, label)
  if domain.bytesize > 253 || domain.split(".").any? { |part| part.bytesize > 63 }
    raise "#{label} exceeds DNS length limits"
  end

  domain
end

def dae_geo_category(value, label, kind)
  unless String === value && value.ascii_only? && value.match?(/\A[A-Za-z0-9_.!@-]+\z/)
    raise "#{label} requires a valid #{kind} category"
  end

  value
end

def dae_rules(value, label, outbounds, geo_files, phase: :traffic, upstreams: [], check_geo_matchers: false, &record_geo_reference)
  identifier = /[A-Za-z_][A-Za-z0-9_]*/
  quoted = /"[^"\\{};#]*"|'[^'\\{};#]*'/
  literal = %r{(?:#{quoted}|[A-Za-z0-9_.!/@+*?=-]+)}
  argument = /(?:#{identifier}[ \t]*:[ \t]*)?#{literal}/
  matcher = /!?(?!(?:include|fallback)[ \t]*\()#{identifier}[ \t]*\([ \t]*(?:#{argument}(?:[ \t]*,[ \t]*#{argument})*)?[ \t]*\)/
  rule = /\A(#{matcher}(?:[ \t]*&&[ \t]*#{matcher})*)[ \t]*->[ \t]*(#{identifier})\z/
  tagged_argument = /#{quoted}|(#{identifier})[ \t]*:[ \t]*(#{literal})/
  geo_matchers = case phase
  when :request then {"qname" => "geosite"}
  when :response then {"qname" => "geosite", "ip" => "geoip"}
  else {"domain" => "geosite", "ip" => "geoip", "dip" => "geoip"}
  end

  validate.extra_lines(value, label).each_with_index.filter_map do |source, index|
    line = source.strip
    next if line.empty? || line.start_with?("#")

    site = "#{label} line #{index + 1}"
    clauses = rule.match(line)
    unless clauses
      raise "#{site} must be a single dae rule in the form matcher(...) -> outbound"
    end
    predicate, outbound = clauses.captures
    raise "#{site} has unknown outbound #{outbound.inspect}" unless outbounds.include?(outbound)

    predicate = predicate.gsub(matcher) do |call|
      prefix, arguments = call.split("(", 2)
      function = prefix.strip.delete_prefix("!")
      arguments = arguments.delete_suffix(")")
      if phase == :response && function == "upstream"
        tags = arguments.split(",", -1).map { |tag| dae_unquote(tag.strip) }
        if tags.empty? || (tags - upstreams).any?
          raise "#{site} has unknown upstream in upstream(...); use tags declared in dns upstreams"
        end
      end

      # Match whole quoted tokens first, so an argument such as 'geoip:cn'
      # inside another literal never changes the selected data file.
      arguments = arguments.gsub(tagged_argument) do |token|
        key, argument_text = Regexp.last_match.captures
        raise "#{site} does not accept ext: data paths" if key == "ext"
        next token unless %w[geoip geosite].include?(key)

        category = dae_geo_category(dae_unquote(argument_text), site, key)
        filename = geo_files[key]
        if (filename || check_geo_matchers) && geo_matchers[function] != key
          source_label = filename ? "custom geo_data" : "loyalsoldier geo_data"
          raise "#{site} does not support #{key}: with #{function}(...) and #{source_label}"
        end
        record_geo_reference&.call
        next token unless filename

        "ext:'assets/#{filename}:#{category}'"
      end
      "#{prefix}(#{arguments})"
    end
    "#{predicate} -> #{outbound}"
  end
end

def dae_unquote(value)
  value.start_with?("'", '"') ? value[1...-1] : value
end

def dae_dns_options(value)
  return {} if value.nil?

  dns = validate.mapping(value, %i[bind upstreams request response], "dns")
  if dns[:bind]
    keys = %i[address port protocol]
    bind = validate.mapping(dns[:bind], keys, "dns bind", required: keys)
    dns[:bind] = {
      address: IPAddr.new(validate.ip(bind[:address], "dns bind address")).to_s,
      port: validate.port(bind[:port], "dns bind port"),
      protocol: validate.enum(bind[:protocol], %i[tcp udp tcp_udp], "dns bind protocol")
    }
  elsif dns.key?(:bind) && !dns[:bind].nil?
    raise "dns bind must be a mapping or nil"
  end
  dns
end

def dae_dns(dns, geo_files, check_geo_matchers: false, &record_geo_reference)
  upstreams = validate.keyed_entries(dns.fetch(:upstreams, {}), "dns upstreams", case_insensitive: false)
  upstream_lines = upstreams.sort.map do |name, url|
    unless name.match?(/\A[A-Za-z_][A-Za-z0-9_]*\z/) && !%w[asis accept reject].include?(name)
      raise "dns upstreams require distinct tags other than asis, accept, or reject"
    end
    dae_dns_url(url, "dns upstream #{name.inspect}")
    "        #{name}: '#{url}'\n"
  end

  lines = ["\ndns {\n"]
  if (bind = dns[:bind])
    address = bind[:address]
    address = "[#{address}]" if address.include?(":")
    lines << "    bind: '#{bind[:protocol].to_s.tr('_', '+')}://#{address}:#{bind[:port]}'\n"
  end
  unless upstream_lines.empty?
    lines.concat(["    upstream {\n", *upstream_lines, "    }\n"])
  end
  lines << "    routing {\n"
  {request: :asis, response: :accept}.each do |phase, default|
    label = "dns #{phase}"
    options = validate.mapping(dns.fetch(phase, {}), %i[rules fallback], label)
    outbounds = [default.to_s, "reject", *upstreams.keys]
    fallback = options.fetch(:fallback, default)
    unless (String === fallback || Symbol === fallback) && outbounds.include?(fallback.to_s)
      raise "#{label} fallback must match a named upstream or one of #{outbounds.first(2).join(', ')}"
    end

    lines << "        #{phase} {\n"
    rules = dae_rules(options[:rules], "#{label} rules", outbounds, geo_files,
                      phase: phase, upstreams: upstreams.keys, check_geo_matchers: check_geo_matchers,
                      &record_geo_reference)
    rules.each do |rule|
      lines << "            #{rule}\n"
    end
    lines << "            fallback: #{fallback}\n        }\n"
  end
  lines.concat(["    }\n", "}\n"])
end

def dae_dns_url(value, label)
  endpoint = %r{\A(udp|tcp|tcp\+udp|tls|quic|https|h3|http3)://(\[[0-9a-fA-F:.]+\]|[A-Za-z0-9.-]+)(?::([0-9]{1,5}))?(/[A-Za-z0-9._~!$&()*+,=:@/%-]*)?\z}
  parsed = endpoint.match(value) if String === value && value.ascii_only?
  raise "#{label} must be a supported DNS upstream URI" unless parsed

  scheme, host, port, path = parsed.captures
  if path && (!%w[https h3 http3].include?(scheme) || path.match?(/%(?![0-9A-Fa-f]{2})/))
    raise "#{label} only permits an optional URI path for HTTPS and HTTP/3"
  end
  if host.start_with?("[")
    ip = host[1...-1]
    raise "#{label} requires IPv6 inside brackets" unless ip.include?(":")

    validate.ip(ip, label)
  elsif host.match?(/\A[0-9.]+\z/) && host.include?(".")
    validate.ip(host, label)
  else
    validate.domain(host.delete_suffix("."), label)
  end
  validate.port(port.to_i, label) if port
end
