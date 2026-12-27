module Dotm
  module Networks
    module Backends
      class NetworkManager
        def initialize(registry, evaluation)
          @registry = registry
          @evaluation = evaluation
        end

        def compile!
          return compile_intents if @registry.dsl_v2?

          connections = {}
          @registry.networks.keys.sort_by(&:to_s).each do |name|
            network = @registry.networks.fetch(name)
            connections[name] = build_connection(network)
          end

          arguments = {}
          arguments[:connections] = connections unless connections.empty?
          arguments[:static_nameservers] = @registry.dns.nameservers if @registry.dns.nameservers
          return if arguments.empty?

          site = @registry.networks.values.first&.site || @registry.dns.nameservers_site
          @registry.generate_module(:connections, name: :connections, arguments: arguments, sites: [site],
            legacy_module: "network/networkmanager")
        end

        private

        def compile_intents
          implementations = @registry.networks.sort_by { |name, _| name.to_s }.map do |name, network|
            @registry.generate_module(:connections, name: name, arguments: {connections: {name => build_connection(network)}},
              sites: network.sites + network.addresses.map(&:site) + network.routes.map(&:site), legacy_module: "network/networkmanager")
          end
          dns = @registry.dns
          if dns.nameservers
            implementations << @registry.generate_module(:host_dns, name: :host_dns,
              arguments: {static_nameservers: dns.nameservers}, sites: [dns.nameservers_site], legacy_module: "network/networkmanager")
          end
          implementations.first
        end

        def build_connection(network)
          conn = {type: :ethernet, interface: network.interface}
          conn[:autoconnect] = network.autoconnect unless network.autoconnect.nil?
          conn[:autoconnect_priority] = network.autoconnect_priority unless network.autoconnect_priority.nil?
          conn[:activate] = network.activate unless network.activate.nil?
          conn[:extra_config] = network.extra_config unless network.extra_config.nil?
          conn[:ipv4] = build_ip_section(network, :ipv4)
          conn[:ipv6] = build_ip_section(network, :ipv6)
          conn
        end

        def build_ip_section(network, family)
          method = network.public_send("#{family}_method")
          addrs = network.addresses_for(family)
          carrier = @registry.pppoe_carrier?(network)
          effective_method = method || (addrs.empty? ? (carrier ? :disabled : :auto) : :manual)
          return {method: :disabled} if effective_method == :disabled

          section = {method: effective_method}
          if effective_method == :manual
            ordered = order_addresses(addrs)
            section[:addresses] = ordered.map { |entry| entry.address.cidr }
            gateway = network.public_send("#{family}_gateway")
            section[:gateway] = gateway unless gateway.nil?
          else
            ignore_auto_dns = network.public_send("#{family}_ignore_auto_dns")
            section[:ignore_auto_dns] = ignore_auto_dns unless ignore_auto_dns.nil?
          end

          route_metric = network.public_send("#{family}_route_metric")
          section[:route_metric] = route_metric unless route_metric.nil?

          never_default = network.public_send("#{family}_never_default")
          section[:never_default] = never_default unless never_default.nil?

          routes = network.routes_for(family)
          unless routes.empty?
            section[:routes] = routes.map do |route|
              entry = {to: route.to.subnet}
              entry[:via] = route.via unless route.via.nil?
              entry[:metric] = route.metric unless route.metric.nil?
              entry
            end
          end
          section
        end

        def order_addresses(entries)
          primary = entries.find(&:primary)
          return entries unless primary

          [primary] + entries.reject { |entry| entry.equal?(primary) }
        end
      end
    end
  end
end
