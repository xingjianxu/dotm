module Dotm
  module Networks
    class DnsDSL
      def initialize(registry, evaluation)
        @registry = registry
        @evaluation = evaluation
      end

      def nameservers(*values)
        site = @evaluation.source_location
        label = "#{@registry.format_location(site)}: dns nameservers"
        flat = values.flatten
        if flat.empty?
          raise EvaluationError, "#{label} requires one or more IP addresses"
        end
        parsed = flat.map { |item| Networks.parse_ip(item, label).first }.uniq
        if parsed.length > 3
          raise EvaluationError, "#{label} accepts up to three distinct nameservers"
        end
        @registry.set_dns_nameservers(parsed, site)
      end
    end

    class NetworkDSL
      def initialize(registry, evaluation, network)
        @registry = registry
        @evaluation = evaluation
        @network = network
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
        unless name.nil?
          Networks.validate_name(name, "#{label} name:")
        end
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
        via_ip = unless via.nil?
          Networks.parse_ip(via, "#{label} via:", family: destination.family).first
        end
        unless metric.nil? || (Integer === metric && (0..4_294_967_295).cover?(metric))
          raise EvaluationError, "#{label} metric: must be an integer in 0..4294967295"
        end
        @network.routes << RouteEntry.new(destination, via_ip, metric, site)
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

      private

      def loc(site)
        @registry.format_location(site)
      end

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

    class DSL
      def initialize(registry, evaluation, block_site)
        @registry = registry
        @evaluation = evaluation
        @block_site = block_site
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

      private

      def declare_network(kind, name, interface:, autoconnect:, autoconnect_priority:, activate:, extra_config:, &block)
        site = @evaluation.source_location
        network = @registry.ensure_network(name, kind, site)
        dsl = NetworkDSL.new(@registry, @evaluation, network)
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
