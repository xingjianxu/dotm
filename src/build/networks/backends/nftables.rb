module Dotm
  module Networks
    module Backends
      class Nftables
        def initialize(registry, evaluation)
          @registry = registry
          @evaluation = evaluation
        end

        def compile!
          fw = @registry.firewall
          return unless fw

          role = fw.effective_role(@registry)
          args = {role: role}

          if role == :gateway
            has_v4_fwd = fw.forwards.any? { |r| !r.ipv6 } || !fw.masquerades.empty?
            has_v6_fwd = fw.forwards.any?(&:ipv6)
            args[:input_policy] = fw.input_policy || (fw.allow_inputs.empty? ? :unmanaged : :drop)
            args[:forward_policy] = fw.forward_policy || (has_v4_fwd ? :drop : :accept)
            args[:ipv6_forward_policy] = fw.ipv6_forward_policy || (has_v6_fwd ? :drop : :unmanaged)
          end

          allow_input = build_allow_inputs(fw)
          args[:allow_input] = allow_input unless allow_input.empty?

          if role == :gateway
            source_nat = build_source_nat(fw)
            args[:source_nat] = source_nat unless source_nat.empty?

            forwards = build_forwards(fw, ipv6: false)
            args[:forward] = forwards unless forwards.empty?

            v6_forwards = build_forwards(fw, ipv6: true)
            args[:ipv6_forward] = v6_forwards unless v6_forwards.empty?

            port_forwards = build_port_forwards(fw)
            args[:port_forward] = port_forwards unless port_forwards.empty?

            mss = resolve_mss_clamp(fw)
            args[:mss_clamp] = mss unless mss.empty?
          end

          args[:extra_config] = fw.extra_config unless fw.extra_config.nil?

          site = fw.site
          call = ModuleCall.new(site, [], nil, nil, args, [site], true)
          @evaluation.modules.add("network/nftables", nil, call)
        end

        private

        def resolve_iface(ref, egress: false)
          if Symbol === ref
            egress ? @registry.egress_interface_for(ref) : @registry.interface_for(ref)
          else
            ref
          end
        end

        def build_allow_inputs(fw)
          result = {}
          fw.allow_inputs.each_with_index do |rule, index|
            key = rule.name || :"allow_input_#{index + 1}"
            entry = {protocol: rule.protocol, ports: rule.ports}
            entry[:interface] = resolve_iface(rule.interface) unless rule.interface.nil?
            entry[:source] = rule.source unless rule.source.nil?
            result[key] = entry
          end
          result
        end

        def build_source_nat(fw)
          result = {}
          fw.masquerades.each do |rule|
            in_iface = resolve_iface(rule.from)
            out_iface, target_dest, target_subnets = resolve_nat_target(rule.to)
            base_name = (rule.name || :"#{rule.from}_to_#{rule.to}").to_s

            if target_subnets && !target_subnets.empty? && rule.destination.nil?
              target_subnets.each_with_index do |subnet, idx|
                key = :"#{base_name}_#{idx + 1}"
                entry = {in_interface: in_iface, out_interface: out_iface, destination: subnet}
                entry[:source] = rule.source unless rule.source.nil?
                result[key] = entry
              end
            else
              key = rule.name || :"#{rule.from}_to_#{rule.to}"
              entry = {in_interface: in_iface, out_interface: out_iface}
              entry[:source] = rule.source unless rule.source.nil?
              dest = rule.destination || target_dest
              entry[:destination] = dest unless dest.nil?
              result[key] = entry
            end
          end
          result
        end

        def resolve_nat_target(target)
          if (endpoint = @registry.endpoints[target])
            return [@registry.interface_for(endpoint.via), endpoint.address, nil]
          end
          if (pppoe = @registry.resolve_pppoe(target))
            return [pppoe.ifname, nil, nil]
          end
          if (et = @registry.easytiers[target])
            return [et.interface, nil, et.all_subnets]
          end
          network = @registry.networks.fetch(target)
          [network.interface, nil, @registry.target_subnets(target)]
        end

        def build_forwards(fw, ipv6:)
          result = {}
          fw.forwards.select { |r| r.ipv6 == ipv6 }.each do |rule|
            key = rule.name || (ipv6 ? :"#{rule.from}_to_#{rule.to}_v6" : :"#{rule.from}_to_#{rule.to}")
            in_iface = resolve_iface(rule.from)
            out_iface = resolve_iface(rule.to, egress: true)
            entry = {in_interface: in_iface, out_interface: out_iface}
            if ipv6 && rule.destination
              entry[:destination] = rule.destination
              entry[:protocol] = rule.protocol
              entry[:ports] = rule.ports
            end
            result[key] = entry
          end
          result
        end

        def build_port_forwards(fw)
          result = {}
          fw.port_forwards.each_with_index do |rule, index|
            key = rule.name || :"port_forward_#{index + 1}"
            entry = {
              in_interface: resolve_iface(rule.from, egress: true),
              protocol: rule.protocol,
              port: rule.port,
              to_address: rule.to_address
            }
            entry[:to_port] = rule.to_port unless rule.to_port.nil?
            entry[:destination] = rule.destination unless rule.destination.nil?
            result[key] = entry
          end
          result
        end

        def resolve_mss_clamp(fw)
          return [] if fw.mss_clamp_disabled?

          explicit = fw.mss_clamp.map { |item| resolve_iface(item, egress: true) }
          (explicit + fw.auto_mss_clamp).uniq.sort
        end
      end
    end
  end
end
