module Dotm
  module Networks
    class PppoeDSL < Block
      def initialize(registry, context, pppoe, secret_source, secret_references)
        super(registry, context)
        @pppoe = pppoe
        @secret_source = secret_source
        @secret_references = secret_references
      end

      def name(value)
        site = statement_site(__method__, block_given?)
        require_legacy_option!("pppoe name", "network/pppoe", site)
        set_scalar(:peer_name, value, site, "name")
      end

      def ifname(value)
        site = statement_site(__method__, block_given?)
        validated = Networks.validate_interface(value, "#{loc(site)}: pppoe #{@pppoe.name.inspect} ifname")
        @registry.check_frozen!([:pppoe, @pppoe.name, :ifname], validated, site, "pppoe #{@pppoe.name.inspect} ifname")
        set_scalar(:ifname, validated, site, "ifname")
      end

      def username(value)
        site = statement_site(__method__, block_given?)
        set_scalar(:username, value, site, "username")
      end

      def username_secret(value)
        site = statement_site(__method__, block_given?)
        tagged = tag_secret(value, site)
        set_scalar(:username_secret, tagged, site, "username_secret")
      end

      def password_secret(value)
        site = statement_site(__method__, block_given?)
        tagged = tag_secret(value, site)
        set_scalar(:password_secret, tagged, site, "password_secret")
      end

      %i[enabled restart_on_change persist default_route ipv6].each do |field|
        define_method(field) do |value, &block|
          raise EvaluationError, "#{field} does not accept a block" if block
          if field == :restart_on_change
            require_legacy_option!("pppoe #{field}", "network/pppoe", @registry.source_location)
          end
          set_bool(field, value, field.to_s)
        end
      end

      %i[mtu mru auth route_metric use_peer_dns extra_config].each do |field|
        define_method(field) do |value, &block|
          site = statement_site(field, block)
          require_legacy_option!("pppoe extra_config", "network/pppoe", site) if field == :extra_config
          set_scalar(field, value, site, field.to_s)
        end
      end

      def delegate(target, subnet_id:)
        site = statement_site(__method__, block_given?)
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
            if [:username, :username_secret, :password_secret].include?(attr)
              raise EvaluationError, "#{loc(site)}: pppoe #{@pppoe.name.inspect} #{field} conflicts with declaration at #{loc(previous_site)}"
            end
            raise EvaluationError, "#{loc(site)}: pppoe #{@pppoe.name.inspect} #{field} conflicts with #{previous.inspect} at #{loc(previous_site)}"
          end
        end
        @pppoe.public_send("#{attr}=", value)
        @pppoe.public_send("#{attr}_site=", site)
      end

      def set_bool(attr, value, field)
        site = @registry.source_location
        unless value.equal?(true) || value.equal?(false)
          raise EvaluationError, "#{loc(site)}: pppoe #{@pppoe.name.inspect} #{field} must be true or false"
        end
        set_scalar(attr, value, site, field)
      end
    end

    class NetworkDSL < Block
      def initialize(registry, context, network, secret_source, secret_references)
        super(registry, context)
        @network = network
        @secret_source = secret_source
        @secret_references = secret_references
      end

      def interface(value)
        site = statement_site(__method__, block_given?)
        iface = Networks.validate_interface(value, "#{loc(site)}: network #{@network.name.inspect} interface")
        if @network.interface && @network.interface != iface
          raise EvaluationError, "#{loc(site)}: network #{@network.name.inspect} interface #{iface.inspect} conflicts with #{@network.interface.inspect} at #{loc(@network.interface_site)}"
        end
        @registry.check_frozen!([:network, @network.name, :interface], iface, site, "network #{@network.name.inspect} interface")
        @network.interface = iface
        @network.interface_site = site
      end

      def address(cidr, name: nil, primary: false)
        site = statement_site(__method__, block_given?)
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
        site = statement_site(__method__, block_given?)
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
        site = statement_site(__method__, block_given?)
        label = "#{loc(site)}: network #{@network.name.inspect} ipv6"
        normalized = normalize_method(method, :ipv6, label)
        set_scalar(:ipv6_method, normalized, site, label)
        set_gateway(gateway, :ipv6, site, "#{label} gateway:") unless Context::UNSET.equal?(gateway)
        set_bool(:ipv6_ignore_auto_dns, ignore_auto_dns, site, "#{label} ignore_auto_dns:") unless Context::UNSET.equal?(ignore_auto_dns)
        set_route_metric(:ipv6_route_metric, route_metric, site, "#{label} route_metric:") unless Context::UNSET.equal?(route_metric)
        set_bool(:ipv6_never_default, never_default, site, "#{label} never_default:") unless Context::UNSET.equal?(never_default)
      end

      def gateway(value)
        site = statement_site(__method__, block_given?)
        label = "#{loc(site)}: network #{@network.name.inspect} gateway"
        ip, family = Networks.parse_ip(value, label)
        set_scalar(family == :ipv4 ? :ipv4_gateway : :ipv6_gateway, ip, site, label)
      end

      def route(to, via: nil, metric: nil)
        site = statement_site(__method__, block_given?)
        label = "#{loc(site)}: network #{@network.name.inspect} route"
        destination = Address.parse(to, "#{label} to", route: true)
        via_ip = Networks.parse_ip(via, "#{label} via:", family: destination.family).first unless via.nil?
        unless metric.nil? || (Integer === metric && (0..4_294_967_295).cover?(metric))
          raise EvaluationError, "#{label} metric: must be an integer in 0..4294967295"
        end
        @network.routes << RouteEntry.new(destination, via_ip, metric, site)
      end

      def dhcp(range = nil, lease: nil, start: nil, end: nil, gateway: nil, dns_servers: nil, &block)
        site = @registry.source_location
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
        DhcpDSL.new(@registry, @context, config).instance_eval(&block) if block
        config
      end

      def ra(mode, start: nil, end: nil)
        site = statement_site(__method__, block_given?)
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
        site = @registry.source_location
        label = "#{loc(site)}: network #{@network.name.inspect} pppoe"
        unless @network.kind == :wan
          raise EvaluationError, "#{label} can only be nested inside a wan block"
        end
        pppoe_name = name || @network.name
        entry = @registry.ensure_pppoe(pppoe_name, site, nested_in: @network.name)
        @registry.bind_pppoe(entry, @network.name, site)
        @network.pppoe = entry
        PppoeDSL.new(@registry, @context, entry, @secret_source, @secret_references).instance_eval(&block) if block
        entry
      end

      def autoconnect(value)
        site = statement_site(__method__, block_given?)
        set_bool(:autoconnect, value, site, "#{loc(site)}: network #{@network.name.inspect} autoconnect")
      end

      def autoconnect_priority(value)
        site = statement_site(__method__, block_given?)
        label = "#{loc(site)}: network #{@network.name.inspect} autoconnect_priority"
        unless Integer === value && (-999..999).cover?(value)
          raise EvaluationError, "#{label} must be an integer in -999..999"
        end
        set_scalar(:autoconnect_priority, value, site, label)
      end

      def activate(value)
        site = statement_site(__method__, block_given?)
        set_bool(:activate, value, site, "#{loc(site)}: network #{@network.name.inspect} activate")
      end

      def extra_config(value)
        site = statement_site(__method__, block_given?)
        require_legacy_option!("connection extra_config", "network/networkmanager", site)
        set_scalar(:extra_config, value, site, "#{loc(site)}: network #{@network.name.inspect} extra_config")
      end

      def internet_via(target, ipv6: nil)
        site = statement_site(__method__, block_given?)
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
  end
end
