module Dotm
  module Networks
    class DnsDSL
      def initialize(registry, evaluation)
        @registry = registry
        @evaluation = evaluation
      end

      def nameservers(*values)
        site = @evaluation.source_location
        label = "#{loc(site)}: dns nameservers"
        flat = values.flatten
        raise EvaluationError, "#{label} requires one or more IP addresses" if flat.empty?

        parsed = flat.map { |item| Networks.parse_ip(item, label).first }.uniq
        if parsed.length > 3
          raise EvaluationError, "#{label} accepts up to three distinct nameservers"
        end
        @registry.set_dns_nameservers(parsed, site)
      end

      def domain(value)
        site = @evaluation.source_location
        label = "#{loc(site)}: dns domain"
        check_domain(value, label)
        dns = @registry.dns
        if dns.domain && dns.domain != value.downcase
          raise EvaluationError, "#{label} conflicts with #{dns.domain.inspect} at #{loc(dns.domain_site)}"
        end
        dns.domain = value.downcase.freeze
        dns.domain_site = site
      end

      def search(*values)
        site = @evaluation.source_location
        label = "#{loc(site)}: dns search"
        flat = values.flatten
        raise EvaluationError, "#{label} requires one or more domain names" if flat.empty?

        domains = flat.map { |item| check_domain(item, label).downcase.freeze }.uniq
        dns = @registry.dns
        if dns.search && dns.search != domains
          raise EvaluationError, "#{label} conflicts with #{dns.search.inspect} at #{loc(dns.search_site)}"
        end
        dns.search = domains.freeze
        dns.search_site = site
      end

      def upstream(*values)
        site = @evaluation.source_location
        label = "#{loc(site)}: dns upstream"
        flat = values.flatten
        raise EvaluationError, "#{label} requires a network symbol or one or more IP addresses" if flat.empty?

        dns = @registry.dns
        if flat.length == 1 && Symbol === flat.first
          sym = Networks.validate_name(flat.first, label)
          if dns.upstream_ips
            raise EvaluationError, "#{label} conflicts with IP upstream at #{loc(dns.upstream_site)}"
          end
          if dns.upstream_network && dns.upstream_network != sym
            raise EvaluationError, "#{label} conflicts with #{dns.upstream_network.inspect} at #{loc(dns.upstream_site)}"
          end
          dns.upstream_network = sym
          dns.upstream_site = site
        else
          ips = flat.map { |item| Networks.parse_ip(item, label).first }.uniq
          if dns.upstream_network
            raise EvaluationError, "#{label} conflicts with network upstream #{dns.upstream_network.inspect} at #{loc(dns.upstream_site)}"
          end
          if dns.upstream_ips && dns.upstream_ips != ips
            raise EvaluationError, "#{label} conflicts with previous upstream at #{loc(dns.upstream_site)}"
          end
          dns.upstream_ips = ips.freeze
          dns.upstream_site = site
        end
      end

      def hosts(entries)
        site = @evaluation.source_location
        merge_domain_map(:hosts, entries, "#{loc(site)}: dns hosts", site)
      end

      def forward_zones(entries)
        site = @evaluation.source_location
        merge_domain_map(:forward_zones, entries, "#{loc(site)}: dns forward_zones", site)
      end

      private

      def loc(site) = @registry.format_location(site)

      def check_domain(value, label)
        unless String === value && value.ascii_only? &&
            value.match?(/\A[A-Za-z0-9](?:[A-Za-z0-9-]*[A-Za-z0-9])?(?:\.[A-Za-z0-9](?:[A-Za-z0-9-]*[A-Za-z0-9])?)*\z/) &&
            value.bytesize <= 253
          raise EvaluationError, "#{label} must be a valid ASCII domain name, got #{value.inspect}"
        end

        value
      end

      def merge_domain_map(kind, entries, label, site)
        target = @registry.dns.public_send(kind)
        sites = @registry.dns.record_sites
        raise EvaluationError, "#{label} must be a Hash" unless Hash === entries

        entries.each do |domain, value|
          key = check_domain(domain.to_s, "#{label} key").downcase
          list = Array === value ? value : [value]
          raise EvaluationError, "#{label}[#{key.inspect}] must not be empty" if list.empty?

          ips = list.map { |ip| Networks.parse_ip(ip, "#{label}[#{key.inspect}]").first }.uniq.freeze
          if target.key?(key) && target[key] != ips
            raise EvaluationError, "#{label}[#{key.inspect}] conflicts with previous declaration (#{loc(sites.fetch([kind, key]))})"
          end
          sites[[kind, key]] ||= site
          target[key] = ips
        end
      end
    end

    class DhcpDSL
      def initialize(registry, evaluation, dhcp)
        @registry = registry
        @evaluation = evaluation
        @dhcp = dhcp
      end

      def reservation(mac, address, hostname: nil)
        site = @evaluation.source_location
        label = "#{@registry.format_location(site)}: dhcp reservation"
        unless String === mac && mac.ascii_only? && mac.downcase.match?(/\A(?:[0-9a-f]{2}:){5}[0-9a-f]{2}\z/)
          raise EvaluationError, "#{label} MAC must be colon-separated hex (aa:bb:cc:dd:ee:ff), got #{mac.inspect}"
        end

        normalized_mac = mac.downcase.freeze
        addr = if Integer === address
          raise EvaluationError, "#{label} host offset must be >= 0" if address < 0

          address
        else
          Networks.parse_ip(address, "#{label} address", family: :ipv4).first
        end
        unless hostname.nil? || (String === hostname && hostname.ascii_only? && hostname.match?(/\A[A-Za-z0-9][A-Za-z0-9-]{0,62}\z/))
          raise EvaluationError, "#{label} hostname must be a single DNS label, got #{hostname.inspect}"
        end
        @dhcp.reservations << Reservation.new(normalized_mac, addr, hostname&.downcase&.freeze, site)
      end
    end

    class PppoeDSL
      def initialize(registry, evaluation, pppoe, secret_source, secret_references)
        @registry = registry
        @evaluation = evaluation
        @pppoe = pppoe
        @secret_source = secret_source
        @secret_references = secret_references
      end

      def name(value)
        site = @evaluation.source_location
        set_scalar(:peer_name, value, site, "name")
      end

      def ifname(value)
        site = @evaluation.source_location
        validated = Networks.validate_interface(value, "#{loc(site)}: pppoe #{@pppoe.name.inspect} ifname")
        @registry.check_frozen!([:pppoe, @pppoe.name, :ifname], validated, site, "pppoe #{@pppoe.name.inspect} ifname")
        set_scalar(:ifname, validated, site, "ifname")
      end

      def username(value)
        site = @evaluation.source_location
        set_scalar(:username, value, site, "username")
      end

      def username_secret(value)
        site = @evaluation.source_location
        tagged = tag_secret(value, site)
        set_scalar(:username_secret, tagged, site, "username_secret")
      end

      def password_secret(value)
        site = @evaluation.source_location
        tagged = tag_secret(value, site)
        set_scalar(:password_secret, tagged, site, "password_secret")
      end

      def enabled(value) = set_bool(:enabled, value, "enabled")
      def restart_on_change(value) = set_bool(:restart_on_change, value, "restart_on_change")
      def persist(value) = set_bool(:persist, value, "persist")
      def default_route(value) = set_bool(:default_route, value, "default_route")
      def ipv6(value) = set_bool(:ipv6, value, "ipv6")

      def mtu(value) = set_scalar(:mtu, value, @evaluation.source_location, "mtu")
      def mru(value) = set_scalar(:mru, value, @evaluation.source_location, "mru")
      def auth(value) = set_scalar(:auth, value, @evaluation.source_location, "auth")
      def route_metric(value) = set_scalar(:route_metric, value, @evaluation.source_location, "route_metric")
      def use_peer_dns(value) = set_scalar(:use_peer_dns, value, @evaluation.source_location, "use_peer_dns")
      def extra_config(value) = set_scalar(:extra_config, value, @evaluation.source_location, "extra_config")

      def delegate(target, subnet_id:)
        site = @evaluation.source_location
        label = "#{loc(site)}: pppoe #{@pppoe.name.inspect} delegate"
        Networks.validate_name(target, label)
        unless Integer === subnet_id && (0..4_294_967_295).cover?(subnet_id)
          raise EvaluationError, "#{label} subnet_id must be an integer in 0..4294967295"
        end
        @pppoe.delegates << DelegateEntry.new(target, subnet_id, site)
      end

      private

      def loc(site) = @registry.format_location(site)

      def tag_secret(value, site)
        return value unless String === value

        src = @secret_source[:builtin] ? site.merge(workspace_callers: @secret_source[:workspace_callers]) : site
        SecretPath.copy(value, src, references: @secret_references)
      end

      def set_scalar(attr, value, site, field)
        previous_site = @pppoe.public_send("#{attr}_site")
        if previous_site
          previous = @pppoe.public_send(attr)
          if previous != value
            raise EvaluationError, "#{loc(site)}: pppoe #{@pppoe.name.inspect} #{field} conflicts with #{previous.inspect} at #{loc(previous_site)}"
          end
        end
        @pppoe.public_send("#{attr}=", value)
        @pppoe.public_send("#{attr}_site=", site)
      end

      def set_bool(attr, value, field)
        site = @evaluation.source_location
        unless value.equal?(true) || value.equal?(false)
          raise EvaluationError, "#{loc(site)}: pppoe #{@pppoe.name.inspect} #{field} must be true or false"
        end
        set_scalar(attr, value, site, field)
      end
    end

    class NetworkDSL
      def initialize(registry, evaluation, network, secret_source, secret_references)
        @registry = registry
        @evaluation = evaluation
        @network = network
        @secret_source = secret_source
        @secret_references = secret_references
      end

      def interface(value)
        site = @evaluation.source_location
        iface = Networks.validate_interface(value, "#{loc(site)}: network #{@network.name.inspect} interface")
        if @network.interface && @network.interface != iface
          raise EvaluationError, "#{loc(site)}: network #{@network.name.inspect} interface #{iface.inspect} conflicts with #{@network.interface.inspect} at #{loc(@network.interface_site)}"
        end
        @registry.check_frozen!([:network, @network.name, :interface], iface, site, "network #{@network.name.inspect} interface")
        @network.interface = iface
        @network.interface_site = site
      end

      def address(cidr, name: nil, primary: false)
        site = @evaluation.source_location
        label = "#{loc(site)}: network #{@network.name.inspect} address"
        addr = Address.parse(cidr, label)
        Networks.validate_name(name, "#{label} name:") unless name.nil?
        unless primary.equal?(true) || primary.equal?(false)
          raise EvaluationError, "#{label} primary: must be true or false"
        end
        @network.addresses << AddressEntry.new(addr, name, primary, site)
        addr
      end

      def ipv4(method, gateway: Context::UNSET, ignore_auto_dns: Context::UNSET,
               route_metric: Context::UNSET, never_default: Context::UNSET)
        site = @evaluation.source_location
        label = "#{loc(site)}: network #{@network.name.inspect} ipv4"
        normalized = normalize_method(method, :ipv4, label)
        set_scalar(:ipv4_method, normalized, site, label)
        set_gateway(gateway, :ipv4, site, "#{label} gateway:") unless Context::UNSET.equal?(gateway)
        set_bool(:ipv4_ignore_auto_dns, ignore_auto_dns, site, "#{label} ignore_auto_dns:") unless Context::UNSET.equal?(ignore_auto_dns)
        set_route_metric(:ipv4_route_metric, route_metric, site, "#{label} route_metric:") unless Context::UNSET.equal?(route_metric)
        set_bool(:ipv4_never_default, never_default, site, "#{label} never_default:") unless Context::UNSET.equal?(never_default)
      end

      def ipv6(method, gateway: Context::UNSET, ignore_auto_dns: Context::UNSET,
               route_metric: Context::UNSET, never_default: Context::UNSET)
        site = @evaluation.source_location
        label = "#{loc(site)}: network #{@network.name.inspect} ipv6"
        normalized = normalize_method(method, :ipv6, label)
        set_scalar(:ipv6_method, normalized, site, label)
        set_gateway(gateway, :ipv6, site, "#{label} gateway:") unless Context::UNSET.equal?(gateway)
        set_bool(:ipv6_ignore_auto_dns, ignore_auto_dns, site, "#{label} ignore_auto_dns:") unless Context::UNSET.equal?(ignore_auto_dns)
        set_route_metric(:ipv6_route_metric, route_metric, site, "#{label} route_metric:") unless Context::UNSET.equal?(route_metric)
        set_bool(:ipv6_never_default, never_default, site, "#{label} never_default:") unless Context::UNSET.equal?(never_default)
      end

      def gateway(value)
        site = @evaluation.source_location
        label = "#{loc(site)}: network #{@network.name.inspect} gateway"
        ip, family = Networks.parse_ip(value, label)
        set_scalar(family == :ipv4 ? :ipv4_gateway : :ipv6_gateway, ip, site, label)
      end

      def route(to, via: nil, metric: nil)
        site = @evaluation.source_location
        label = "#{loc(site)}: network #{@network.name.inspect} route"
        destination = Address.parse(to, "#{label} to", route: true)
        via_ip = Networks.parse_ip(via, "#{label} via:", family: destination.family).first unless via.nil?
        unless metric.nil? || (Integer === metric && (0..4_294_967_295).cover?(metric))
          raise EvaluationError, "#{label} metric: must be an integer in 0..4294967295"
        end
        @network.routes << RouteEntry.new(destination, via_ip, metric, site)
      end

      def dhcp(range = nil, lease: nil, start: nil, end: nil, gateway: nil, dns_servers: nil, &block)
        site = @evaluation.source_location
        label = "#{loc(site)}: network #{@network.name.inspect} dhcp"
        if @network.kind == :wan
          raise EvaluationError, "#{label} is not supported on wan networks"
        end
        if @network.dhcp
          raise EvaluationError, "#{label} already declared at #{loc(@network.dhcp.site)}"
        end

        end_ip = binding.local_variable_get(:end)
        if range.nil? && (start.nil? || end_ip.nil?)
          raise EvaluationError, "#{label} requires either a host offset Range or start: and end: IPs"
        end
        if range && (start || end_ip)
          raise EvaluationError, "#{label} accepts either a host offset Range or start:/end:, not both"
        end
        if !range.nil? && !(Range === range && Integer === range.begin && Integer === range.end)
          raise EvaluationError, "#{label} range must be an Integer Range (e.g. 50..220)"
        end

        if range&.exclude_end?
          raise EvaluationError, "#{label} range #{range} is empty" if range.begin == range.end
          range = range.begin..(range.end - 1)
        end

        parsed_start = Networks.parse_ip(start, "#{label} start:", family: :ipv4).first unless start.nil?
        parsed_end = Networks.parse_ip(end_ip, "#{label} end:", family: :ipv4).first unless end_ip.nil?
        parsed_gw = Networks.parse_ip(gateway, "#{label} gateway:", family: :ipv4).first unless gateway.nil?
        parsed_dns = unless dns_servers.nil?
          list = Array === dns_servers ? dns_servers : [dns_servers]
          list.map { |ip| Networks.parse_ip(ip, "#{label} dns_servers:", family: :ipv4).first }.freeze
        end

        config = DhcpConfig.new(
          range: range, start_ip: parsed_start, end_ip: parsed_end,
          lease: lease, gateway: parsed_gw, dns_servers: parsed_dns, site: site
        )
        @network.dhcp = config
        DhcpDSL.new(@registry, @evaluation, config).instance_eval(&block) if block
        config
      end

      def ra(mode, start: nil, end: nil)
        site = @evaluation.source_location
        label = "#{loc(site)}: network #{@network.name.inspect} ra"
        if @network.kind == :wan
          raise EvaluationError, "#{label} is not supported on wan networks"
        end
        unless %i[only stateless stateful].include?(mode)
          raise EvaluationError, "#{label} mode must be :only, :stateless or :stateful, got #{mode.inspect}"
        end
        end_ip = binding.local_variable_get(:end)
        parsed_start = Networks.parse_ip(start, "#{label} start:", family: :ipv6).first unless start.nil?
        parsed_end = Networks.parse_ip(end_ip, "#{label} end:", family: :ipv6).first unless end_ip.nil?
        if @network.ra && @network.ra.mode != mode
          raise EvaluationError, "#{label} conflicts with #{loc(@network.ra.site)}"
        end
        @network.ra = RaConfig.new(mode, parsed_start, parsed_end, site)
      end

      def pppoe(name = nil, &block)
        site = @evaluation.source_location
        label = "#{loc(site)}: network #{@network.name.inspect} pppoe"
        unless @network.kind == :wan
          raise EvaluationError, "#{label} can only be nested inside a wan block"
        end
        pppoe_name = name || @network.name
        entry = @registry.ensure_pppoe(pppoe_name, site, nested_in: @network.name)
        @registry.bind_pppoe(entry, @network.name, site)
        @network.pppoe = entry
        PppoeDSL.new(@registry, @evaluation, entry, @secret_source, @secret_references).instance_eval(&block) if block
        entry
      end

      def autoconnect(value)
        site = @evaluation.source_location
        set_bool(:autoconnect, value, site, "#{loc(site)}: network #{@network.name.inspect} autoconnect")
      end

      def autoconnect_priority(value)
        site = @evaluation.source_location
        label = "#{loc(site)}: network #{@network.name.inspect} autoconnect_priority"
        unless Integer === value && (-999..999).cover?(value)
          raise EvaluationError, "#{label} must be an integer in -999..999"
        end
        set_scalar(:autoconnect_priority, value, site, label)
      end

      def activate(value)
        site = @evaluation.source_location
        set_bool(:activate, value, site, "#{loc(site)}: network #{@network.name.inspect} activate")
      end

      def extra_config(value)
        site = @evaluation.source_location
        set_scalar(:extra_config, value, site, "#{loc(site)}: network #{@network.name.inspect} extra_config")
      end

      def internet_via(target, ipv6: nil)
        site = @evaluation.source_location
        label = "#{loc(site)}: network #{@network.name.inspect} internet_via"
        unless @network.kind == :lan
          raise EvaluationError, "#{label} is only supported on lan networks"
        end
        Networks.validate_name(target, label)
        unless ipv6.nil? || ipv6.equal?(true) || ipv6.equal?(false)
          raise EvaluationError, "#{label} ipv6: must be true, false or nil"
        end
        if @network.internet_via && @network.internet_via != target
          raise EvaluationError, "#{label} conflicts with #{@network.internet_via.inspect} at #{loc(@network.internet_via_site)}"
        end
        @network.internet_via = target
        @network.internet_via_ipv6 = ipv6 unless ipv6.nil?
        @network.internet_via_site = site
      end

      private

      def loc(site) = @registry.format_location(site)

      def normalize_method(method, family, label)
        allowed = family == :ipv4 ? %i[dhcp auto manual disabled] : %i[auto manual disabled]
        unless allowed.include?(method)
          raise EvaluationError, "#{label} method must be one of #{allowed.inspect}, got #{method.inspect}"
        end

        method == :dhcp ? :auto : method
      end

      def set_scalar(attr, value, site, label)
        previous = @network.public_send(attr)
        previous_site = @network.public_send("#{attr}_site")
        if !previous.nil? && previous != value
          raise EvaluationError, "#{label} conflicts with #{previous.inspect} at #{loc(previous_site)}"
        end
        @network.public_send("#{attr}=", value)
        @network.public_send("#{attr}_site=", site)
      end

      def set_gateway(value, family, site, label)
        ip, = Networks.parse_ip(value, label, family: family)
        set_scalar(family == :ipv4 ? :ipv4_gateway : :ipv6_gateway, ip, site, label)
      end

      def set_bool(attr, value, site, label)
        unless value.equal?(true) || value.equal?(false)
          raise EvaluationError, "#{label} must be true or false"
        end
        set_scalar(attr, value, site, label)
      end

      def set_route_metric(attr, value, site, label)
        unless Integer === value && (0..4_294_967_295).cover?(value)
          raise EvaluationError, "#{label} must be an integer in 0..4294967295"
        end
        set_scalar(attr, value, site, label)
      end
    end

    class EasyTierDSL
      def initialize(registry, evaluation, et, secret_source, secret_references)
        @registry = registry
        @evaluation = evaluation
        @et = et
        @secret_source = secret_source
        @secret_references = secret_references
      end

      def interface(value)
        site = @evaluation.source_location
        validated = Networks.validate_interface(value, "#{loc(site)}: easytier #{@et.name.inspect} interface")
        @registry.check_frozen!([:easytier, @et.name, :interface], validated, site, "easytier #{@et.name.inspect} interface")
        set_scalar(:interface, validated, site, "interface")
      end

      def address(cidr)
        site = @evaluation.source_location
        addr = Address.parse(cidr, "#{loc(site)}: easytier #{@et.name.inspect} address", family: :ipv4)
        @registry.check_frozen!([:easytier, @et.name, :address], addr, site, "easytier #{@et.name.inspect} address")
        set_scalar(:address, addr, site, "address")
      end

      def dhcp(value)
        site = @evaluation.source_location
        unless value.equal?(true) || value.equal?(false)
          raise EvaluationError, "#{loc(site)}: easytier #{@et.name.inspect} dhcp must be true or false"
        end
        set_scalar(:dhcp, value, site, "dhcp")
      end

      def network_name(value)
        set_scalar(:network_name, value, @evaluation.source_location, "network_name")
      end

      def network_key_secret(value)
        site = @evaluation.source_location
        tagged = tag_secret(value, site)
        set_scalar(:network_key_secret, tagged, site, "network_key_secret")
      end

      def peer(*values)
        values.flatten.each { |uri| @et.peers << uri unless @et.peers.include?(uri) }
      end

      def listen(*values)
        values.flatten.each { |uri| @et.listeners << uri unless @et.listeners.include?(uri) }
      end

      def remote_subnet(*values)
        site = @evaluation.source_location
        values.flatten.each do |cidr|
          addr = Address.parse(cidr, "#{loc(site)}: easytier #{@et.name.inspect} remote_subnet", family: :ipv4, route: true)
          @et.remote_subnets << addr.subnet unless @et.remote_subnets.include?(addr.subnet)
        end
      end

      def proxy_network(*values)
        site = @evaluation.source_location
        values.flatten.each do |cidr|
          addr = Address.parse(cidr, "#{loc(site)}: easytier #{@et.name.inspect} proxy_network", family: :ipv4, route: true)
          @et.proxy_networks << addr.subnet unless @et.proxy_networks.include?(addr.subnet)
        end
      end

      def extra_config(value)
        set_scalar(:extra_config, value, @evaluation.source_location, "extra_config")
      end

      private

      def loc(site) = @registry.format_location(site)

      def tag_secret(value, site)
        return value unless String === value

        src = @secret_source[:builtin] ? site.merge(workspace_callers: @secret_source[:workspace_callers]) : site
        SecretPath.copy(value, src, references: @secret_references)
      end

      def set_scalar(attr, value, site, field)
        previous_site = @et.public_send("#{attr}_site")
        if previous_site
          previous = @et.public_send(attr)
          if previous != value
            raise EvaluationError, "#{loc(site)}: easytier #{@et.name.inspect} #{field} conflicts with #{previous.inspect} at #{loc(previous_site)}"
          end
        end
        @et.public_send("#{attr}=", value)
        @et.public_send("#{attr}_site=", site)
      end
    end

    class ProxyDSL
      def initialize(registry, evaluation, proxy, secret_source, secret_references)
        @registry = registry
        @evaluation = evaluation
        @proxy = proxy
        @secret_source = secret_source
        @secret_references = secret_references
      end

      def lan(*values)
        values.flatten.each { |item| @proxy.lan << item unless @proxy.lan.include?(item) }
      end

      def wan(*values)
        values.flatten.each { |item| @proxy.wan << item unless @proxy.wan.include?(item) }
      end

      def direct(*values)
        values.flatten.each { |item| @proxy.direct << item unless @proxy.direct.include?(item) }
      end

      def dns(value)
        site = @evaluation.source_location
        if @proxy.dns_site && @proxy.dns != value
          raise EvaluationError, "#{loc(site)}: proxy #{@proxy.name.inspect} dns conflicts with #{@proxy.dns.inspect} at #{loc(@proxy.dns_site)}"
        end
        @proxy.dns = value
        @proxy.dns_site = site
      end

      def node_secrets(value)
        site = @evaluation.source_location
        @proxy.node_secrets = tag_secret_list(value, site)
        @proxy.node_secrets_site = site
      end

      def subscription_secrets(value)
        site = @evaluation.source_location
        @proxy.subscription_secrets = tag_secret_list(value, site)
        @proxy.subscription_secrets_site = site
      end

      def option(key, value)
        @proxy.options[key] = value
      end

      def policy(value) = (@proxy.options[:policy] = value)
      def fallback(value) = (@proxy.options[:fallback] = value)
      def log_level(value) = (@proxy.options[:log_level] = value)
      def geo_data(value) = (@proxy.options[:geo_data] = value)
      def geo_update(value) = (@proxy.options[:geo_update] = value)
      def routing_rules(value) = (@proxy.options[:routing_rules] = value)
      def auto_config_kernel_parameter(value) = (@proxy.options[:auto_config_kernel_parameter] = value)
      def extra_config(value) = (@proxy.options[:extra_config] = value)

      private

      def loc(site) = @registry.format_location(site)

      def tag_secret_list(value, site)
        src = @secret_source[:builtin] ? site.merge(workspace_callers: @secret_source[:workspace_callers]) : site
        if Array === value
          value.map { |item| String === item ? SecretPath.copy(item, src, references: @secret_references) : item }
        elsif String === value
          SecretPath.copy(value, src, references: @secret_references)
        else
          value
        end
      end
    end

    class FirewallDSL
      def initialize(registry, evaluation, firewall)
        @registry = registry
        @evaluation = evaluation
        @firewall = firewall
        @validate = Dotm::Validator.new(evaluation)
      end

      def role(value)
        site = @evaluation.source_location
        unless %i[host gateway].include?(value)
          raise EvaluationError, "#{loc(site)}: firewall role must be :host or :gateway, got #{value.inspect}"
        end
        set_scalar(:role, value, site, "role")
      end

      def input_policy(value)
        site = @evaluation.source_location
        unless %i[unmanaged drop].include?(value)
          raise EvaluationError, "#{loc(site)}: firewall input_policy must be :unmanaged or :drop, got #{value.inspect}"
        end
        set_scalar(:input_policy, value, site, "input_policy")
      end

      def forward_policy(value)
        site = @evaluation.source_location
        unless %i[accept drop unmanaged].include?(value)
          raise EvaluationError, "#{loc(site)}: firewall forward_policy must be :accept, :drop or :unmanaged, got #{value.inspect}"
        end
        set_scalar(:forward_policy, value, site, "forward_policy")
      end

      def ipv6_forward_policy(value)
        site = @evaluation.source_location
        unless %i[accept drop unmanaged].include?(value)
          raise EvaluationError, "#{loc(site)}: firewall ipv6_forward_policy must be :accept, :drop or :unmanaged, got #{value.inspect}"
        end
        set_scalar(:ipv6_forward_policy, value, site, "ipv6_forward_policy")
      end

      def masquerade(from, to:, source: nil, destination: nil, name: nil)
        site = @evaluation.source_location
        label = "#{loc(site)}: firewall masquerade"
        Networks.validate_name(from, "#{label} from")
        Networks.validate_name(to, "#{label} to:")
        Networks.validate_name(name, "#{label} name:") unless name.nil?
        src = Address.parse(source, "#{label} source:", family: :ipv4, route: true).subnet unless source.nil?
        dest = if destination.nil?
          nil
        elsif destination.include?("/")
          Address.parse(destination, "#{label} destination:", family: :ipv4, route: true).subnet
        else
          Networks.parse_ip(destination, "#{label} destination:", family: :ipv4).first
        end
        @firewall.masquerades << MasqueradeRule.new(
          from: from, to: to, source: src, destination: dest,
          name: name, site: site, auto: false
        )
      end

      def forward(from, to:, ipv6: false, destination: Context::UNSET, protocol: Context::UNSET, ports: Context::UNSET, name: nil)
        site = @evaluation.source_location
        label = "#{loc(site)}: firewall forward"
        Networks.validate_name(from, "#{label} from")
        Networks.validate_name(to, "#{label} to:")
        Networks.validate_name(name, "#{label} name:") unless name.nil?
        unless ipv6.equal?(true) || ipv6.equal?(false)
          raise EvaluationError, "#{label} ipv6: must be true or false"
        end
        restrictions = [destination, protocol, ports]
        if restrictions.all? { |value| value.equal?(Context::UNSET) }
          protocol = ports = nil
        elsif !ipv6
          raise EvaluationError, "#{label} IPv4 only supports interface pairs; omit destination:, protocol: and ports:"
        elsif restrictions.any? { |value| value.equal?(Context::UNSET) || value.nil? }
          raise EvaluationError, "#{label} IPv6 requires destination, protocol and ports together"
        else
          dest = Networks.parse_ip(destination, "#{label} destination:", family: :ipv6).first
          check_service(protocol, ports, label)
        end
        @firewall.forwards << ForwardRule.new(
          from: from, to: to, ipv6: ipv6,
          destination: dest, protocol: protocol, ports: ports,
          name: name, site: site, auto: false
        )
      end

      def allow_input(name = nil, protocol:, ports:, interface: nil, source: nil)
        site = @evaluation.source_location
        label = "#{loc(site)}: firewall allow_input"
        Networks.validate_name(name, "#{label} name") unless name.nil?
        check_service(protocol, ports, label)
        @firewall.allow_inputs << AllowInputRule.new(
          name: name, protocol: protocol, ports: ports,
          interface: interface, source: source, site: site
        )
      end

      def port_forward(name = nil, from:, protocol:, port:, to_address:, to_port: nil, destination: nil)
        site = @evaluation.source_location
        label = "#{loc(site)}: firewall port_forward"
        Networks.validate_name(name, "#{label} name") unless name.nil?
        Networks.validate_name(from, "#{label} from:")
        @validate.enum(protocol, [:tcp, :udp, :tcp_udp], "#{label} protocol")
        @validate.port(port, "#{label} port")
        @validate.port(to_port, "#{label} to_port") unless to_port.nil?
        @firewall.port_forwards << PortForwardRule.new(
          name: name, from: from, protocol: protocol, port: port,
          to_address: to_address, to_port: to_port, destination: destination, site: site
        )
      end

      def mss_clamp(value)
        site = @evaluation.source_location
        @firewall.mss_clamp_site ||= site
        if value.nil? || value.equal?(false)
          @firewall.mss_clamp_disabled = true
          return
        end
        @firewall.mss_clamp_disabled = false
        items = Array === value ? value : [value]
        items.each do |item|
          if Symbol === item
            Networks.validate_name(item, "#{loc(site)}: firewall mss_clamp")
          else
            Networks.validate_interface(item, "#{loc(site)}: firewall mss_clamp")
          end
          @firewall.mss_clamp << item unless @firewall.mss_clamp.include?(item)
        end
      end

      def extra_config(value)
        set_scalar(:extra_config, value, @evaluation.source_location, "extra_config")
      end

      private

      def loc(site) = @registry.format_location(site)

      def check_service(protocol, ports, label)
        @validate.enum(protocol, [:tcp, :udp, :tcp_udp], "#{label} protocol")
        @validate.list(ports, "#{label} ports", allow_single: true) do |item, item_label|
          @validate.port(item, item_label)
        end
      end

      def set_scalar(attr, value, site, field)
        previous_site = @firewall.public_send("#{attr}_site")
        if previous_site
          previous = @firewall.public_send(attr)
          if previous != value
            raise EvaluationError, "#{loc(site)}: firewall #{field} conflicts with #{previous.inspect} at #{loc(previous_site)}"
          end
        end
        @firewall.public_send("#{attr}=", value)
        @firewall.public_send("#{attr}_site=", site)
      end
    end

    class DSL
      def initialize(registry, evaluation, block_site, secret_source: nil, secret_references: nil)
        @registry = registry
        @evaluation = evaluation
        @block_site = block_site
        @secret_source = secret_source || block_site
        @secret_references = secret_references
      end

      def router
        @registry.enable_router!(@evaluation.source_location)
      end

      def ethernet(name, interface: Context::UNSET, autoconnect: Context::UNSET,
                   autoconnect_priority: Context::UNSET, activate: Context::UNSET,
                   extra_config: Context::UNSET, &block)
        declare_network(:ethernet, name, interface: interface, autoconnect: autoconnect,
          autoconnect_priority: autoconnect_priority, activate: activate,
          extra_config: extra_config, &block)
      end

      def lan(name, interface: Context::UNSET, autoconnect: Context::UNSET,
              autoconnect_priority: Context::UNSET, activate: Context::UNSET,
              extra_config: Context::UNSET, &block)
        declare_network(:lan, name, interface: interface, autoconnect: autoconnect,
          autoconnect_priority: autoconnect_priority, activate: activate,
          extra_config: extra_config, &block)
      end

      def wan(name, interface: Context::UNSET, autoconnect: Context::UNSET,
              autoconnect_priority: Context::UNSET, activate: Context::UNSET,
              extra_config: Context::UNSET, &block)
        declare_network(:wan, name, interface: interface, autoconnect: autoconnect,
          autoconnect_priority: autoconnect_priority, activate: activate,
          extra_config: extra_config, &block)
      end

      def pppoe(name, over:, &block)
        site = @evaluation.source_location
        entry = @registry.ensure_pppoe(name, site)
        @registry.bind_pppoe(entry, over, site)
        PppoeDSL.new(@registry, @evaluation, entry, @secret_source, @secret_references).instance_eval(&block) if block
        entry
      end

      def endpoint(name, address, via:)
        site = @evaluation.source_location
        label = "#{@registry.format_location(site)}: endpoint #{name.inspect}"
        ip, family = Networks.parse_ip(address, label)
        @registry.add_endpoint(name, ip, family, via, site)
      end

      def dns(&block)
        site = @evaluation.source_location
        raise EvaluationError, "#{@registry.format_location(site)}: dns requires a block" unless block

        DnsDSL.new(@registry, @evaluation).instance_eval(&block)
      end

      def ddns(name, token_secret:, ipv4: nil, ipv6: nil, ttl: :auto, &block)
        site = @evaluation.source_location
        label = "#{@registry.format_location(site)}: ddns"
        Networks.validate_name(name, "#{label} name")
        label = "#{label} #{name.inspect}"
        raise EvaluationError, "#{label} accepts keyword arguments only" if block
        raise EvaluationError, "#{label} requires ipv4 or ipv6" if ipv4.nil? && ipv6.nil?

        validator = Dotm::Validator.new(@evaluation)
        options = {token_secret: ddns_token_secret(token_secret, site, label), ttl: ttl}
        {ipv4: ipv4, ipv6: ipv6}.each do |family, config|
          next if config.nil?

          family_label = "#{label} #{family}"
          source = validator.mapping(config, [:domains, :interface, :urls], family_label, required: [:domains])
          interface = source[:interface]
          if !interface.nil? && !(Symbol === interface)
            source[:interface] = Networks.validate_interface(interface, "#{family_label} interface")
          end
          options[family] = source
        end
        @registry.ddns_updates << DdnsUpdate.new(name, options, site)
      end

      def firewall(&block)
        site = @evaluation.source_location
        raise EvaluationError, "#{@registry.format_location(site)}: firewall requires a block" unless block

        fw = @registry.ensure_firewall!(site)
        FirewallDSL.new(@registry, @evaluation, fw).instance_eval(&block)
      end

      def easytier(name, &block)
        site = @evaluation.source_location
        entry = @registry.ensure_easytier(name, site)
        EasyTierDSL.new(@registry, @evaluation, entry, @secret_source, @secret_references).instance_eval(&block) if block
        entry
      end

      def proxy(name, module: nil, **options, &block)
        site = @evaluation.source_location
        mod_path = binding.local_variable_get(:module)
        entry = @registry.ensure_proxy(name, site, module_path: mod_path)
        entry.options.merge!(options)
        ProxyDSL.new(@registry, @evaluation, entry, @secret_source, @secret_references).instance_eval(&block) if block
        entry
      end

      def backend(module_path, **options, &block)
        site = @evaluation.source_location
        @registry.add_custom_backend(module_path, options, block, site)
      end

      private

      def ddns_token_secret(value, site, label)
        raise EvaluationError unless SecretPath.valid_reference?(value)

        source = if @secret_source[:builtin] && site[:path].start_with?("builtin/")
          site.merge(builtin: true, workspace_callers: @secret_source[:workspace_callers])
        else
          site
        end
        secret = SecretPath.copy(value, source, references: @secret_references)
        relative, origin = SecretPath.resolve_at(secret, source)
        SecretPath.with_sources("@/#{relative}", [origin])
      rescue EvaluationError
        raise EvaluationError, "#{label} token_secret must resolve to a relative .age path inside the workspace"
      end

      def declare_network(kind, name, interface:, autoconnect:, autoconnect_priority:, activate:, extra_config:, &block)
        site = @evaluation.source_location
        network = @registry.ensure_network(name, kind, site)
        dsl = NetworkDSL.new(@registry, @evaluation, network, @secret_source, @secret_references)
        dsl.interface(interface) unless Context::UNSET.equal?(interface)
        dsl.autoconnect(autoconnect) unless Context::UNSET.equal?(autoconnect)
        dsl.autoconnect_priority(autoconnect_priority) unless Context::UNSET.equal?(autoconnect_priority)
        dsl.activate(activate) unless Context::UNSET.equal?(activate)
        dsl.extra_config(extra_config) unless Context::UNSET.equal?(extra_config)
        dsl.instance_eval(&block) if block
        network
      end
    end
  end
end
