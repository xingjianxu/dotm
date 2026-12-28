module Dotm
  module Networks
    module Backends
      class Dae
        def initialize(registry, evaluation)
          @registry = registry
          @evaluation = evaluation
        end

        def compile!
          @registry.proxies.to_h do |name, proxy|
            implementation = if proxy.module_path
              compile_custom(proxy)
            else
              compile_builtin_dae(proxy)
            end
            [name, implementation]
          end
        end

        private

        def compile_builtin_dae(proxy)
          args = proxy.options.dup
          lan_ifaces = resolve_ifaces(proxy.lan)
          wan_ifaces = resolve_wan(proxy.wan)

          args[:lan_interface] = lan_ifaces.length == 1 ? lan_ifaces.first : lan_ifaces unless lan_ifaces.empty?
          unless wan_ifaces.nil? || wan_ifaces.empty?
            args[:wan_interface] = wan_ifaces.length == 1 ? wan_ifaces.first : wan_ifaces
          end

          direct_hash = (args[:direct] || {}).dup
          cidrs = expand_direct_cidrs(proxy.direct)
          unless cidrs.empty?
            existing = direct_hash[:cidrs]
            combined = (Array(existing) + cidrs).uniq.sort
            direct_hash[:cidrs] = combined
          end
          args[:direct] = direct_hash unless direct_hash.empty?

          unless proxy.dns.nil?
            args[:dns] = if proxy.dns == :local
              {
                upstreams: {local: "udp://127.0.0.1:53"},
                request: {fallback: :local}
              }
            else
              proxy.dns
            end
          end

          args[:node_secrets] = proxy.node_secrets unless proxy.node_secrets.nil?
          args[:subscription_secrets] = proxy.subscription_secrets unless proxy.subscription_secrets.nil?

          @registry.generate_module(:proxy, name: proxy.name, arguments: args, sites: proxy.sites, legacy_module: "network/dae")
        end

        def compile_custom(proxy)
          args = proxy.options.dup
          lan_ifaces = resolve_ifaces(proxy.lan)
          wan_ifaces = resolve_wan(proxy.wan)
          cidrs = expand_direct_cidrs(proxy.direct)

          args[:lan_interfaces] = lan_ifaces unless lan_ifaces.empty? || args.key?(:lan_interfaces)
          args[:wan_interfaces] = wan_ifaces unless wan_ifaces.nil? || wan_ifaces.empty? || args.key?(:wan_interfaces)
          args[:direct_cidrs] = cidrs unless cidrs.empty? || args.key?(:direct_cidrs)
          args[:dns] = proxy.dns unless proxy.dns.nil? || args.key?(:dns)
          args[:node_secrets] = proxy.node_secrets unless proxy.node_secrets.nil?
          args[:subscription_secrets] = proxy.subscription_secrets unless proxy.subscription_secrets.nil?

          @registry.generate_module(:proxy, name: proxy.name, arguments: args, sites: proxy.sites, legacy_module: proxy.module_path)
        end

        def resolve_ifaces(items)
          items.map { |item| Symbol === item ? @registry.egress_interface_for(item) : item }.compact.uniq
        end

        def resolve_wan(items)
          return nil if items.empty?

          items.map do |item|
            if item == :auto
              :auto
            elsif Symbol === item
              @registry.egress_interface_for(item)
            else
              item
            end
          end.compact.uniq
        end

        def expand_direct_cidrs(items)
          items.flat_map do |item|
            if Symbol === item
              subnets = @registry.target_subnets(item)
              if subnets && !subnets.empty?
                subnets
              elsif (net = @registry.networks[item])
                net.addresses.map { |entry| entry.address.subnet }
              else
                []
              end
            else
              [item]
            end
          end.uniq.sort
        end
      end
    end
  end
end
