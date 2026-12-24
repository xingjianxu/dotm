module Dotm
  module Networks
    class Validator
      def initialize(registry, evaluation)
        @registry = registry
        @evaluation = evaluation
      end

      def validate!
        interfaces = {}
        @registry.networks.each do |name, network|
          validate_network(name, network, interfaces)
        end
      end

      private

      def loc(site)
        Networks.format_location(@evaluation, site)
      end

      def validate_network(name, network, interfaces)
        unless network.interface
          raise EvaluationError, "#{loc(network.site)}: network #{name.inspect} must specify an interface"
        end

        if (other = interfaces[network.interface])
          raise EvaluationError, "#{loc(network.interface_site)}: network #{name.inspect} shares interface #{network.interface.inspect} with #{other.name.inspect} (declared at #{loc(other.interface_site)})"
        end
        interfaces[network.interface] = network

        validate_addresses(name, network)
        validate_family(name, network, :ipv4)
        validate_family(name, network, :ipv6)
      end

      def validate_addresses(name, network)
        seen_cidrs = {}
        seen_names = {}
        primaries = {}

        network.addresses.each do |entry|
          cidr = entry.address.cidr
          if (previous = seen_cidrs[cidr])
            raise EvaluationError, "#{loc(entry.site)}: network #{name.inspect} repeats address #{cidr} (already declared at #{loc(previous)})"
          end
          seen_cidrs[cidr] = entry.site

          if entry.name
            if (previous = seen_names[entry.name])
              raise EvaluationError, "#{loc(entry.site)}: network #{name.inspect} repeats address name #{entry.name.inspect} (already declared at #{loc(previous)})"
            end
            seen_names[entry.name] = entry.site
          end

          if entry.primary
            family = entry.address.family
            if (previous = primaries[family])
              raise EvaluationError, "#{loc(entry.site)}: network #{name.inspect} declares multiple primary #{family} addresses (previous at #{loc(previous)})"
            end
            primaries[family] = entry.site
          end
        end
      end

      def validate_family(name, network, family)
        method = network.public_send("#{family}_method")
        gateway = network.public_send("#{family}_gateway")
        ignore_auto_dns = network.public_send("#{family}_ignore_auto_dns")
        route_metric = network.public_send("#{family}_route_metric")
        never_default = network.public_send("#{family}_never_default")
        addrs = network.addresses_for(family)
        routes = network.routes_for(family)

        if method == :disabled
          unless addrs.empty?
            raise EvaluationError, "#{loc(addrs.first.site)}: network #{name.inspect} cannot combine #{family} :disabled with #{family} address #{addrs.first.address.cidr}"
          end
          unless gateway.nil?
            raise EvaluationError, "#{loc(network.public_send("#{family}_gateway_site"))}: network #{name.inspect} cannot combine #{family} :disabled with gateway #{gateway}"
          end
          unless routes.empty?
            raise EvaluationError, "#{loc(routes.first.site)}: network #{name.inspect} cannot combine #{family} :disabled with #{family} route #{routes.first.to.cidr}"
          end
          unless ignore_auto_dns.nil? && route_metric.nil? && never_default.nil?
            raise EvaluationError, "#{loc(network.public_send("#{family}_method_site"))}: network #{name.inspect} #{family} :disabled accepts no additional fields"
          end
          return
        end

        effective_method = method || (addrs.empty? ? :auto : :manual)
        if effective_method == :auto
          unless addrs.empty?
            raise EvaluationError, "#{loc(addrs.first.site)}: network #{name.inspect} cannot combine #{family} :auto/:dhcp with static address #{addrs.first.address.cidr}"
          end
          unless gateway.nil?
            raise EvaluationError, "#{loc(network.public_send("#{family}_gateway_site"))}: network #{name.inspect} cannot combine #{family} :auto/:dhcp with gateway #{gateway}"
          end
        elsif effective_method == :manual && addrs.empty?
          raise EvaluationError, "#{loc(network.public_send("#{family}_method_site"))}: network #{name.inspect} #{family} :manual requires at least one #{family} address"
        end

        if !ignore_auto_dns.nil? && effective_method != :auto
          raise EvaluationError, "#{loc(network.public_send("#{family}_ignore_auto_dns_site"))}: network #{name.inspect} #{family} ignore_auto_dns requires :auto/:dhcp"
        end

        if never_default && gateway
          raise EvaluationError, "#{loc(network.public_send("#{family}_never_default_site"))}: network #{name.inspect} #{family} never_default conflicts with gateway"
        end

        if routes.any? { |route| route.to.prefix.zero? } && (never_default || gateway)
          route = routes.find { |item| item.to.prefix.zero? }
          raise EvaluationError, "#{loc(route.site)}: network #{name.inspect} #{family} default route conflicts with gateway or never_default"
        end
      end
    end
  end
end
