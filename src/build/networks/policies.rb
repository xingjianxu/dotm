module Dotm
  module Networks
    class Policies
      def initialize(registry, evaluation)
        @registry = registry
        @evaluation = evaluation
      end

      def expand!
        expand_internet_via
        expand_default_mss_clamp
      end

      private

      def expand_internet_via
        @registry.networks.each_value do |lan|
          next unless lan.internet_via

          target_name = lan.internet_via
          site = lan.internet_via_site
          target_pppoe = @registry.resolve_pppoe(target_name)
          target_net = @registry.networks[target_name]
          unless target_pppoe || target_net
            raise EvaluationError, "#{Networks.format_location(@evaluation, site)}: network #{lan.name.inspect} internet_via references undeclared network #{target_name.inspect}"
          end

          fw = @registry.ensure_firewall!(site, explicit: false)
          # Avoid duplicating if the user explicitly declared the same masquerade rule.
          unless fw.masquerades.any? { |rule| rule.from == lan.name && rule.to == target_name && rule.source.nil? && rule.destination.nil? }
            fw.masquerades << MasqueradeRule.new(
              from: lan.name, to: target_name, source: nil, destination: nil,
              name: nil, site: site, auto: true
            )
          end

          # Default DNS upstream to PPPoE peer DNS when not explicitly configured.
          if target_pppoe && !@registry.dns.has_upstream? &&
              (@registry.dns.nameservers.nil? || @registry.dns.nameservers.empty?)
            @registry.dns.upstream_network = target_pppoe.name
            @registry.dns.upstream_site = site
            @registry.dns.upstream_inferred = true
          end

          # An explicit accept policy needs no implicit IPv6 whitelist entry.
          next if fw.ipv6_forward_policy == :accept

          # Enable IPv6 forwarding only when this LAN explicitly enables IPv6 (ra/PD/opt-in).
          wants_ipv6 = if !lan.internet_via_ipv6.nil?
            lan.internet_via_ipv6
          else
            !lan.ra.nil? ||
              (target_pppoe && target_pppoe.ipv6_enabled? && target_pppoe.delegates.any? { |d| d.target == lan.name })
          end
          if wants_ipv6 && (target_pppoe.nil? || target_pppoe.ipv6_enabled?)
            unless fw.forwards.any? { |rule| rule.ipv6 && rule.from == lan.name && rule.to == target_name && rule.destination.nil? }
              fw.forwards << ForwardRule.new(
                from: lan.name, to: target_name, ipv6: true,
                destination: nil, protocol: nil, ports: nil,
                name: nil, site: site, auto: true
              )
            end
          end
        end
      end

      def expand_default_mss_clamp
        fw = @registry.firewall
        return unless fw
        return if fw.mss_clamp_disabled?

        pppoe_ifaces = fw.masquerades.filter_map do |rule|
          pppoe = @registry.resolve_pppoe(rule.to)
          pppoe&.ifname
        end.uniq
        return if pppoe_ifaces.empty?

        fw.auto_mss_clamp.concat(pppoe_ifaces)
        fw.auto_mss_clamp.uniq!
      end
    end
  end
end
