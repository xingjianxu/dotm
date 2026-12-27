module Dotm
  module Networks
    module Backends
      class Nftables
        attr_reader :implementation

        def initialize(registry, evaluation)
          @registry = registry
          @evaluation = evaluation
          @rules = {}
          @sites = {}
          @rule_candidates = []
          @snapshots = {masquerades: [], forwards: [], allow_inputs: [], port_forwards: []}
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

          build_allow_inputs(fw)
          if role == :gateway
            build_source_nat(fw)
            build_forwards(fw)
            build_port_forwards(fw)
            mss = resolve_mss_clamp(fw)
            args[:mss_clamp] = mss unless mss.empty?
          end

          args.merge!(@rules)
          args[:extra_config] = fw.extra_config unless fw.extra_config.nil?

          @implementation = @registry.generate_module(:firewall, name: :firewall, arguments: args,
            sites: fw.sites, legacy_module: "network/nftables", dependency: !@registry.explicit_firewall?)
          @rule_candidates.each do |kind, key, entry, site, auto|
            @registry.generate_module(:firewall, name: :firewall, arguments: {kind => {key => entry}},
              sites: [site], legacy_module: "network/nftables", dependency: auto)
          end

          # Report the generated call before any per-host use_module overrides.
          @snapshots.merge(
            role: role, input_policy: role == :host ? :drop : args[:input_policy],
            forward_policy: args[:forward_policy], ipv6_forward_policy: args[:ipv6_forward_policy],
            mss_clamp: args.fetch(:mss_clamp, [])
          )
        end

        private

        def add_rule(kind, key, rule, entry)
          if @registry.dsl_v2?
            @rule_candidates << [kind, key, entry, rule.site, rule.respond_to?(:auto) && rule.auto]
          else
            table = (@rules[kind] ||= {})
            if table.key?(key)
              return if table[key] == entry

              previous = @registry.format_location(@sites.fetch([kind, key]))
              hint = [:allow_input, :port_forward].include?(kind) ? "distinct positional names" : "distinct name: values"
              raise EvaluationError, "#{@registry.format_location(rule.site)}: firewall #{kind} key #{key.inspect} conflicts with #{previous}; use #{hint}"
            end

            table[key] = entry
            @sites[[kind, key]] = rule.site
          end
          details = entry.merge(name: key, site: @registry.format_location(rule.site))
          case kind
          when :forward, :ipv6_forward
            @snapshots[:forwards] << details.merge(from: rule.from, to: rule.to, ipv6: rule.ipv6, auto: rule.auto, destination: rule.destination)
          when :source_nat
            @snapshots[:masquerades] << details.merge(from: rule.from, to: rule.to, auto: rule.auto,
              source: rule.source, destination: entry[:destination])
          when :allow_input
            @snapshots[:allow_inputs] << details
          when :port_forward
            @snapshots[:port_forwards] << details.merge(from: rule.from)
          end
        end

        def resolve_iface(ref, egress: false)
          if Symbol === ref
            egress ? @registry.egress_interface_for(ref) : @registry.interface_for(ref)
          else
            ref
          end
        end

        def build_allow_inputs(fw)
          fw.allow_inputs.each_with_index do |rule, index|
            key = rule.name || :"allow_input_#{index + 1}"
            entry = {protocol: rule.protocol, ports: rule.ports}
            entry[:interface] = resolve_iface(rule.interface) unless rule.interface.nil?
            entry[:source] = rule.source unless rule.source.nil?
            add_rule(:allow_input, key, rule, entry)
          end
        end

        def build_source_nat(fw)
          fw.masquerades.each do |rule|
            in_iface = resolve_iface(rule.from)
            out_iface, target_dest, target_subnets = resolve_nat_target(rule.to)
            base_name = (rule.name || :"#{rule.from}_to_#{rule.to}").to_s

            if target_subnets && !target_subnets.empty? && rule.destination.nil?
              target_subnets.each_with_index do |subnet, idx|
                key = :"#{base_name}_#{idx + 1}"
                entry = {in_interface: in_iface, out_interface: out_iface, destination: subnet}
                entry[:source] = rule.source unless rule.source.nil?
                add_rule(:source_nat, key, rule, entry)
              end
            else
              key = rule.name || :"#{rule.from}_to_#{rule.to}"
              entry = {in_interface: in_iface, out_interface: out_iface}
              entry[:source] = rule.source unless rule.source.nil?
              dest = rule.destination || target_dest
              entry[:destination] = dest unless dest.nil?
              add_rule(:source_nat, key, rule, entry)
            end
          end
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

        def build_forwards(fw)
          fw.forwards.each do |rule|
            ipv6 = rule.ipv6
            key = rule.name || (ipv6 ? :"#{rule.from}_to_#{rule.to}_v6" : :"#{rule.from}_to_#{rule.to}")
            in_iface = resolve_iface(rule.from)
            out_iface = resolve_iface(rule.to, egress: true)
            entry = {in_interface: in_iface, out_interface: out_iface}
            if ipv6 && rule.destination
              entry[:destination] = rule.destination
              entry[:protocol] = rule.protocol
              entry[:ports] = rule.ports
            end
            add_rule(ipv6 ? :ipv6_forward : :forward, key, rule, entry)
          end
        end

        def build_port_forwards(fw)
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
            add_rule(:port_forward, key, rule, entry)
          end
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
