module Dotm
  module Networks
    class AddressesView
      def initialize(named, all, network_name, site)
        @named = named.freeze
        @all = all.freeze
        @network_name = network_name
        @site = site
        freeze
      end

      def [](name)
        key = name.is_a?(String) ? name.to_sym : name
        unless @named.key?(key)
          raise EvaluationError, "#{@site}: network #{@network_name.inspect} has no named address #{name.inspect}"
        end

        @named.fetch(key)
      end

      def keys
        @named.keys.freeze
      end

      def to_a
        @all.dup.freeze
      end

      def respond_to_missing?(method, include_private = false)
        @named.key?(method) || super
      end

      def method_missing(method, *args, &block)
        if args.empty? && !block && @named.key?(method)
          @named.fetch(method)
        else
          super
        end
      end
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

      def ipv4
        addr = @network.primary_address(:ipv4)
        @registry.record_read([:network, @network.name, :ipv4], addr, @site)
      end

      def ipv6
        addr = @network.primary_address(:ipv6)
        @registry.record_read([:network, @network.name, :ipv6], addr, @site)
      end

      def addresses
        named = @network.named_addresses
        all = @network.addresses.map(&:address)
        @registry.record_read([:network, @network.name, :named_addresses], named.dup.freeze, @site)
        AddressesView.new(named, all, @network.name, location)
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

    class Registry
      attr_reader :networks, :endpoints, :dns

      def initialize(evaluation)
        @evaluation = evaluation
        @networks = {}
        @endpoints = {}
        @dns = DnsConfig.new
        @frozen_reads = {}
        @declared = false
      end

      def declared?
        @declared
      end

      def apply(site:, &block)
        @declared = true
        DSL.new(self, @evaluation, site).instance_eval(&block)
        nil
      end

      def ensure_network(name, kind, site)
        Networks.validate_name(name, "#{format_location(site)}: network name")
        if @endpoints.key?(name)
          existing = @endpoints.fetch(name)
          raise EvaluationError, "#{format_location(site)}: #{name.inspect} is already declared as an endpoint at #{format_location(existing.site)}"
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

      def add_endpoint(name, address, family, via, site)
        Networks.validate_name(name, "#{format_location(site)}: endpoint name")
        Networks.validate_name(via, "#{format_location(site)}: endpoint #{name.inspect} via:")
        if @networks.key?(name)
          existing = @networks.fetch(name)
          raise EvaluationError, "#{format_location(site)}: #{name.inspect} is already declared as a #{existing.kind} network at #{format_location(existing.site)}"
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

        raise EvaluationError, "#{format_location(site)}: #{label} changed after being read via net() at #{format_location(record[:site])} (was #{record[:value].inspect}, now #{new_value.inspect})"
      end

      def resolve!
        return unless @declared

        @networks.each do |name, network|
          check_frozen!([:network, name, :interface], network.interface, network.interface_site || network.site, "network #{name.inspect} interface")
          check_frozen!([:network, name, :ipv4], network.primary_address(:ipv4), network.site, "network #{name.inspect} primary ipv4 address")
          check_frozen!([:network, name, :ipv6], network.primary_address(:ipv6), network.site, "network #{name.inspect} primary ipv6 address")
          check_frozen!([:network, name, :named_addresses], network.named_addresses.freeze, network.site, "network #{name.inspect} named addresses")
        end

        @endpoints.each do |name, endpoint|
          unless @networks.key?(endpoint.via)
            raise EvaluationError, "#{format_location(endpoint.site)}: endpoint #{name.inspect} references undeclared network via: #{endpoint.via.inspect}"
          end
        end
      end

      def validate!
        return unless @declared

        Validator.new(self, @evaluation).validate!
      end

      def compile!
        return unless @declared

        Compiler.new(self, @evaluation).compile!
      end

      def format_location(site)
        Networks.format_location(@evaluation, site)
      end
    end
  end
end
