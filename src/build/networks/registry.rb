module Dotm
  module Networks
    class AddressesView
      def initialize(registry, network, site)
        @registry = registry
        @network = network
        @network_name = network.name
        @site = site
        freeze
      end

      def named
        @registry.record_read([:network, @network_name, :named_addresses], @network.named_addresses.freeze, @site)
      end
      private :named

      def [](name)
        key = name.is_a?(String) ? name.to_sym : name
        unless named.key?(key)
          raise EvaluationError, "#{@registry.format_location(@site)}: network #{@network_name.inspect} has no named address #{name.inspect}"
        end

        named.fetch(key)
      end

      def keys
        named.keys.freeze
      end

      def to_a
        @registry.record_read([:network, @network_name, :addresses], @network.addresses.map(&:address).freeze, @site)
      end

      def respond_to_missing?(method, include_private = false)
        named.key?(method) || super
      end

      def method_missing(method, *args, &block)
        if args.empty? && !block && named.key?(method)
          named.fetch(method)
        else
          super
        end
      end
    end

    class PppoeView
      def initialize(registry, pppoe, site)
        @registry = registry
        @pppoe = pppoe
        @site = site
        freeze
      end

      def name = @pppoe.name
      def interface = @registry.record_read([:pppoe, @pppoe.name, :ifname], @pppoe.ifname.freeze, @site)
      def ifname = interface
      def over = @registry.record_read([:pppoe, @pppoe.name, :over], @pppoe.over, @site)
      def ipv6? = @registry.record_read([:pppoe, @pppoe.name, :ipv6], @pppoe.ipv6_enabled?, @site)
    end

    class NetView
      def initialize(registry, network, site)
        @registry = registry
        @network = network
        @site = site
        freeze
      end

      def name = @network.name
      def kind = @network.kind

      def interface
        value = @network.interface
        unless value
          raise EvaluationError, "#{location}: network #{@network.name.inspect} does not declare an interface"
        end

        @registry.record_read([:network, @network.name, :interface], value, @site)
      end

      def ifname
        value = @registry.resolve_pppoe(name)&.ifname || interface
        @registry.record_read([:network, name, :ifname], value.freeze, @site)
      end

      def pppoe
        peer = @registry.resolve_pppoe(name)
        @registry.record_read([:network, name, :pppoe], peer&.name, @site)
        PppoeView.new(@registry, peer, @site) if peer
      end

      def ipv4
        addr = @network.primary_address(:ipv4)
        @registry.record_read([:network, @network.name, :ipv4], addr, @site)
      end

      def ipv6
        addr = @network.primary_address(:ipv6)
        @registry.record_read([:network, @network.name, :ipv6], addr, @site)
      end

      def addresses
        AddressesView.new(@registry, @network, @site)
      end

      private

      def location = @registry.format_location(@site)
    end

    class EndpointView
      def initialize(registry, endpoint, site)
        @registry = registry
        @endpoint = endpoint
        @site = site
        freeze
      end

      def name = @endpoint.name
      def family = @endpoint.family

      def address
        @registry.record_read([:endpoint, @endpoint.name, :address], @endpoint.address, @site)
      end

      def via
        @registry.record_read([:endpoint, @endpoint.name, :via], @endpoint.via, @site)
      end
    end

    class EasyTierView
      def initialize(registry, et, site)
        @registry = registry
        @et = et
        @site = site
        freeze
      end

      def name = @et.name

      def interface
        value = @et.interface
        unless value
          raise EvaluationError, "#{@registry.format_location(@site)}: #{@registry.mesh_label} #{@et.name.inspect} does not declare an interface"
        end

        @registry.record_read([:easytier, @et.name, :interface], value, @site)
      end

      def ipv4
        @registry.record_read([:easytier, @et.name, :address], @et.address, @site)
      end

      def remote_subnets
        @registry.record_read([:easytier, @et.name, :remote_subnets], @et.remote_subnets.dup.freeze, @site)
      end

      def subnets
        @registry.record_read([:easytier, @et.name, :subnets], @et.all_subnets, @site)
      end
    end

    class Registry
      attr_reader :networks, :pppoes, :easytiers, :proxies, :custom_backends, :endpoints, :dns, :ddns_updates,
        :router_site, :firewall, :connection_implementation

      def initialize(evaluation)
        @evaluation = evaluation
        @networks = {}
        @pppoes = {}
        @easytiers = {}
        @proxies = {}
        @custom_backends = []
        @endpoints = {}
        @dns = DnsConfig.new
        @ddns_updates = []
        @firewall = nil
        @frozen_reads = {}
        @declared = false
        @router = false
        @router_site = nil
      end

      def declared? = @declared
      def router? = @router
      def dsl_v2? = @evaluation.dsl_v2?

      def mesh_label = dsl_v2? ? "mesh" : "easytier"

      def generate_module(capability, name:, arguments:, sites:, legacy_module:, dependency: false)
        if dsl_v2?
          sites = sites.compact.uniq
          feature_calls = sites.flat_map { |site| site.fetch(:network_feature_calls, []) }.uniq
          locations = sites.map { |site| site.reject { |key, _| key == :network_feature_calls } }
          implementation = @evaluation.generate_module(
            capability, name: name, arguments: arguments, sites: locations, dependency: dependency,
            feature_calls: feature_calls
          )
          @connection_implementation = implementation if [:connections, :host_dns].include?(capability)
          implementation
        else
          site = sites.first
          call = ModuleCall.new(site, [], nil, nil, arguments, [site], true)
          @evaluation.modules.add(legacy_module, nil, call)
          legacy_module
        end
      end

      def ensure_easytier(name, site)
        Networks.validate_name(name, "#{format_location(site)}: #{mesh_label} name")
        if @networks.key?(name) || @pppoes.key?(name) || @endpoints.key?(name)
          raise EvaluationError, "#{format_location(site)}: #{name.inspect} is already declared as another network or endpoint"
        end
        if (existing = @easytiers[name])
          existing.sites << site
          existing
        else
          @easytiers[name] = EasyTier.new(name, site)
        end
      end

      def ensure_proxy(name, site, module_path: nil)
        Networks.validate_name(name, "#{format_location(site)}: proxy name")
        if (existing = @proxies[name])
          if module_path && existing.module_path && existing.module_path != module_path
            raise EvaluationError, "#{format_location(site)}: proxy #{name.inspect} module #{module_path.inspect} conflicts with #{existing.module_path.inspect}"
          end
          existing.module_path = module_path if module_path
          existing.sites << site
          existing
        else
          @proxies[name] = ProxyConfig.new(name, site, module_path: module_path)
        end
      end

      def add_custom_backend(module_path, options, block, site)
        unless String === module_path && module_path.start_with?("@/")
          raise EvaluationError, "#{format_location(site)}: backend module must be a workspace module starting with \"@/\", got #{module_path.inspect}"
        end
        @custom_backends << CustomBackend.new(module_path, options, block, site)
      end

      def ensure_firewall!(site, explicit: true)
        @explicit_firewall ||= explicit
        if @firewall
          @firewall.sites << site
          @firewall
        else
          @firewall = FirewallConfig.new(site)
        end
      end

      def explicit_firewall? = @explicit_firewall

      def router_mode?
        @router || !@pppoes.empty? || @networks.values.any? { |net| net.dhcp || net.ra || net.internet_via }
      end

      def interface_for(name)
        if (network = @networks[name])
          network.interface
        elsif (pppoe = @pppoes[name])
          pppoe.ifname
        elsif (et = @easytiers[name])
          et.interface
        elsif (endpoint = @endpoints[name])
          interface_for(endpoint.via)
        end
      end

      def egress_interface_for(name)
        if (pppoe = resolve_pppoe(name))
          pppoe.ifname
        elsif (network = @networks[name])
          network.interface
        elsif (et = @easytiers[name])
          et.interface
        elsif (endpoint = @endpoints[name])
          interface_for(endpoint.via)
        end
      end

      def target_subnets(name)
        return @easytiers.fetch(name).all_subnets if @easytiers.key?(name)

        nil
      end

      def ipv6_routing?
        return false unless router_mode?

        @pppoes.values.any?(&:ipv6_enabled?) ||
          @networks.values.any? { |net| net.ra || !net.addresses_for(:ipv6).empty? }
      end

      def pool_site
        pool = @networks.values.find { |net| net.dhcp || net.ra }
        (pool&.dhcp || pool&.ra)&.site
      end

      def dnsmasq_site
        @dns.upstream_site || @dns.domain_site || @dns.search_site || @dns.record_sites.values.first || pool_site
      end

      def needs_dnsmasq? = !dnsmasq_site.nil?

      def enable_router!(site)
        @router = true
        @router_site ||= site
      end

      def source_location
        site = @evaluation.source_location
        if dsl_v2? && @active_feature_calls&.any?
          site.merge(network_feature_calls: @active_feature_calls)
        else
          site
        end
      end

      def apply(context:, site:, secret_source: nil, secret_references: nil, feature_calls: [], &block)
        @declared = true
        previous_calls = @active_feature_calls
        @active_feature_calls = feature_calls
        DSL.new(self, context, site, secret_source: secret_source || site, secret_references: secret_references).instance_eval(&block)
        nil
      ensure
        @active_feature_calls = previous_calls
      end

      def ensure_network(name, kind, site)
        Networks.validate_name(name, "#{format_location(site)}: network name")
        reject_easytier_collision(name, site)
        if @endpoints.key?(name)
          existing = @endpoints.fetch(name)
          raise EvaluationError, "#{format_location(site)}: #{name.inspect} is already declared as an endpoint at #{format_location(existing.site)}"
        end
        if (existing_pppoe = @pppoes[name]) && existing_pppoe.over != name
          raise EvaluationError, "#{format_location(site)}: #{name.inspect} is already declared as a pppoe network at #{format_location(existing_pppoe.site)}"
        end

        existing = @networks[name]
        if existing
          if existing.kind != kind
            raise EvaluationError, "#{format_location(site)}: network #{name.inspect} is declared as #{kind.inspect}, conflicts with #{existing.kind.inspect} at #{format_location(existing.site)}"
          end
          existing.sites << site
          existing
        else
          @networks[name] = Network.new(name, kind, site)
        end
      end

      def ensure_pppoe(name, site, nested_in: nil)
        Networks.validate_name(name, "#{format_location(site)}: pppoe name")
        reject_easytier_collision(name, site)
        if @endpoints.key?(name)
          existing = @endpoints.fetch(name)
          raise EvaluationError, "#{format_location(site)}: #{name.inspect} is already declared as an endpoint at #{format_location(existing.site)}"
        end
        if nested_in != name && @networks.key?(name) && @networks.fetch(name).pppoe&.name != name
          existing = @networks.fetch(name)
          raise EvaluationError, "#{format_location(site)}: #{name.inspect} is already declared as a #{existing.kind} network at #{format_location(existing.site)}"
        end

        existing = @pppoes[name]
        if existing
          existing.sites << site
          existing
        else
          @pppoes[name] = Pppoe.new(name, site)
        end
      end

      def bind_pppoe(entry, over, site)
        Networks.validate_name(over, "#{format_location(site)}: pppoe #{entry.name.inspect} over:")
        if entry.over && entry.over != over
          raise EvaluationError, "#{format_location(site)}: pppoe #{entry.name.inspect} over: #{over.inspect} conflicts with #{entry.over.inspect} at #{format_location(entry.over_site)}"
        end
        entry.over = over
        entry.over_site ||= site
      end

      def resolve_pppoe(name)
        @pppoes[name] || @networks[name]&.pppoe || @pppoes.values.find { |peer| peer.over == name }
      end

      def dns_upstream_points_to?(pppoe)
        return false unless @dns.upstream_network

        resolved = resolve_pppoe(@dns.upstream_network)
        resolved&.equal?(pppoe) || false
      end

      def pppoe_carrier?(network)
        @pppoes.values.any? { |pppoe| pppoe.over == network.name }
      end

      def reject_easytier_collision(name, site)
        if (existing = @easytiers[name])
          kind = dsl_v2? ? "a mesh" : "an easytier"
          raise EvaluationError, "#{format_location(site)}: #{name.inspect} is already declared as #{kind} at #{format_location(existing.site)}"
        end
      end

      def add_endpoint(name, address, family, via, site)
        reject_easytier_collision(name, site)
        Networks.validate_name(name, "#{format_location(site)}: endpoint name")
        Networks.validate_name(via, "#{format_location(site)}: endpoint #{name.inspect} via:")
        if @networks.key?(name)
          existing = @networks.fetch(name)
          raise EvaluationError, "#{format_location(site)}: #{name.inspect} is already declared as a #{existing.kind} network at #{format_location(existing.site)}"
        end
        if @pppoes.key?(name)
          existing = @pppoes.fetch(name)
          raise EvaluationError, "#{format_location(site)}: #{name.inspect} is already declared as a pppoe network at #{format_location(existing.site)}"
        end
        if (existing = @endpoints[name])
          if existing.address != address || existing.via != via
            raise EvaluationError, "#{format_location(site)}: endpoint #{name.inspect} conflicts with previous declaration at #{format_location(existing.site)}"
          end
          return existing
        end

        @endpoints[name] = Endpoint.new(name, address, family, via, site)
      end

      def set_dns_nameservers(addresses, site)
        if @dns.nameservers && @dns.nameservers != addresses
          raise EvaluationError, "#{format_location(site)}: dns nameservers conflicts with previous declaration at #{format_location(@dns.nameservers_site)}"
        end
        @dns.nameservers = addresses.freeze
        @dns.nameservers_site = site
      end

      def net(name, site)
        Networks.validate_name(name, "#{format_location(site)}: net()")
        if (network = @networks[name])
          NetView.new(self, network, site)
        elsif (pppoe = @pppoes[name])
          PppoeView.new(self, pppoe, site)
        elsif (et = @easytiers[name])
          EasyTierView.new(self, et, site)
        elsif (endpoint = @endpoints[name])
          EndpointView.new(self, endpoint, site)
        else
          raise EvaluationError, "#{format_location(site)}: network or endpoint #{name.inspect} is not declared"
        end
      end

      def record_read(key, value, site)
        @frozen_reads[key] ||= {value: value, site: site}
        value
      end

      def check_frozen!(key, new_value, site, label)
        record = @frozen_reads[key]
        return unless record
        return if record[:value] == new_value

        raise EvaluationError, "#{diagnostic_location(site)}: #{label} changed after being read via net() at #{diagnostic_location(record[:site])} (was #{record[:value].inspect}, now #{new_value.inspect})"
      end

      def resolve!
        return unless @declared

        @pppoes.each do |name, pppoe|
          if pppoe.over
            carrier = @networks[pppoe.over]
            unless carrier
              raise EvaluationError, "#{diagnostic_location(pppoe.over_site || pppoe.site)}: pppoe #{name.inspect} references undeclared carrier network over: #{pppoe.over.inspect}"
            end
            carrier.pppoe = pppoe
          end
          check_frozen!([:pppoe, name, :ifname], pppoe.ifname, pppoe.ifname_site || pppoe.site, "pppoe #{name.inspect} ifname")
          check_frozen!([:pppoe, name, :ipv6], pppoe.ipv6_enabled?, pppoe.ipv6_site || pppoe.site, "pppoe #{name.inspect} ipv6")
          check_frozen!([:pppoe, name, :over], pppoe.over, pppoe.over_site || pppoe.site, "pppoe #{name.inspect} over")
        end

        @networks.each do |name, network|
          peer = network.pppoe
          check_frozen!([:network, name, :ifname], peer&.ifname || network.interface, peer&.ifname_site || peer&.over_site || network.interface_site, "network #{name.inspect} ifname")
          check_frozen!([:network, name, :pppoe], peer&.name, peer&.over_site, "network #{name.inspect} pppoe")
          check_frozen!([:network, name, :addresses], network.addresses.map(&:address), network.addresses.last&.site, "network #{name.inspect} addresses")
          check_frozen!([:network, name, :interface], network.interface, network.interface_site || network.site, "network #{name.inspect} interface")
          check_frozen!([:network, name, :ipv4], network.primary_address(:ipv4), network.site, "network #{name.inspect} primary ipv4 address")
          check_frozen!([:network, name, :ipv6], network.primary_address(:ipv6), network.site, "network #{name.inspect} primary ipv6 address")
          check_frozen!([:network, name, :named_addresses], network.named_addresses.freeze, network.addresses.reverse_each.find(&:name)&.site, "network #{name.inspect} named addresses")
        end

        @easytiers.each do |name, et|
          label = "#{mesh_label} #{name.inspect}"
          check_frozen!([:easytier, name, :interface], et.interface, et.interface_site || et.site, "#{label} interface")
          check_frozen!([:easytier, name, :address], et.address, et.address_site || et.site, "#{label} address")
          check_frozen!([:easytier, name, :remote_subnets], et.remote_subnets.freeze, et.site, "#{label} remote_subnets")
          check_frozen!([:easytier, name, :subnets], et.all_subnets, et.site, "#{label} subnets")
        end

        @endpoints.each do |name, endpoint|
          unless @networks.key?(endpoint.via) || @pppoes.key?(endpoint.via) || @easytiers.key?(endpoint.via)
            raise EvaluationError, "#{diagnostic_location(endpoint.site)}: endpoint #{name.inspect} references undeclared network via: #{endpoint.via.inspect}"
          end
        end
      end

      def validate!
        return unless @declared

        Policies.new(self).expand!
        Validator.new(self).validate!
      end

      def compile!
        return unless @declared

        @compiler = Compiler.new(self, @evaluation)
        @compiler.compile!
      end

      def snapshot
        return nil unless @declared

        (@compiler || Compiler.new(self, @evaluation)).snapshot
      end

      def format_location(site)
        site ? @evaluation.format_location(site) : "networks"
      end

      # Delayed checks run after feature expansion has left the Ruby call stack.
      # Keep the plain path:line in snapshots.
      def diagnostic_location(site)
        location = format_location(site)
        calls = site&.dig(:network_feature_calls)
        return location unless calls

        callers = calls.reverse_each.map { |call| format_location(call[:site]) }
        "#{location} (called at #{callers.join(' <- ')})"
      end
    end
  end
end
