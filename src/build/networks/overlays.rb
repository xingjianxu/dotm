module Dotm
  module Networks
    class MeshDSL < Block
      def initialize(registry, context, et)
        super(registry, context)
        @et = et
      end

      def interface(value)
        site = statement_site(__method__, block_given?)
        validated = Networks.validate_interface(value, "#{loc(site)}: #{label} interface")
        @registry.check_frozen!([:easytier, @et.name, :interface], validated, site, "#{label} interface")
        set_scalar(:interface, validated, site, "interface")
      end

      def address(cidr)
        site = statement_site(__method__, block_given?)
        addr = Address.parse(cidr, "#{loc(site)}: #{label} address", family: :ipv4)
        @registry.check_frozen!([:easytier, @et.name, :address], addr, site, "#{label} address")
        set_scalar(:address, addr, site, "address")
      end

      def dhcp(value)
        site = statement_site(__method__, block_given?)
        unless value.equal?(true) || value.equal?(false)
          raise EvaluationError, "#{loc(site)}: #{label} dhcp must be true or false"
        end
        set_scalar(:dhcp, value, site, "dhcp")
      end

      def remote_subnet(*values)
        site = statement_site(__method__, block_given?)
        values.flatten.each do |cidr|
          addr = Address.parse(cidr, "#{loc(site)}: #{label} remote_subnet", family: :ipv4, route: true)
          @et.remote_subnets << addr.subnet unless @et.remote_subnets.include?(addr.subnet)
        end
      end

      def proxy_network(*values)
        site = statement_site(__method__, block_given?)
        values.flatten.each do |cidr|
          addr = Address.parse(cidr, "#{loc(site)}: #{label} proxy_network", family: :ipv4, route: true)
          @et.proxy_networks << addr.subnet unless @et.proxy_networks.include?(addr.subnet)
        end
      end

      private

      def loc(site) = @registry.format_location(site)
      def label = "#{@registry.mesh_label} #{@et.name.inspect}"

      def set_scalar(attr, value, site, field)
        previous_site = @et.public_send("#{attr}_site")
        if previous_site
          previous = @et.public_send(attr)
          if previous != value
            if field == "network_key_secret"
              raise EvaluationError, "#{loc(site)}: #{label} #{field} conflicts with declaration at #{loc(previous_site)}"
            end
            raise EvaluationError, "#{loc(site)}: #{label} #{field} conflicts with #{previous.inspect} at #{loc(previous_site)}"
          end
        end
        @et.public_send("#{attr}=", value)
        @et.public_send("#{attr}_site=", site)
      end

      def method_missing(method, *)
        if %i[network_name network_key_secret peer listen extra_config].include?(method)
          require_legacy_option!("#{label} #{method}", "network/easytier", @registry.source_location)
        end
        super
      end
    end

    class EasyTierDSL < MeshDSL
      def initialize(registry, context, et, secret_source, secret_references)
        super(registry, context, et)
        @secret_source = secret_source
        @secret_references = secret_references
      end

      def network_name(value)
        raise EvaluationError, "network_name does not accept a block" if block_given?
        set_scalar(:network_name, value, @registry.source_location, "network_name")
      end

      def network_key_secret(value)
        site = statement_site(__method__, block_given?)
        tagged = tag_secret(value, site)
        set_scalar(:network_key_secret, tagged, site, "network_key_secret")
      end

      def peer(*values)
        raise EvaluationError, "peer does not accept a block" if block_given?
        values.flatten.each { |uri| @et.peers << uri unless @et.peers.include?(uri) }
      end

      def listen(*values)
        raise EvaluationError, "listen does not accept a block" if block_given?
        values.flatten.each { |uri| @et.listeners << uri unless @et.listeners.include?(uri) }
      end

      def extra_config(value)
        raise EvaluationError, "extra_config does not accept a block" if block_given?
        set_scalar(:extra_config, value, @registry.source_location, "extra_config")
      end

      private

      def tag_secret(value, site)
        return value unless String === value

        src = @secret_source[:builtin] ? site.merge(workspace_callers: @secret_source[:workspace_callers]) : site
        SecretPath.copy(value, src, references: @secret_references)
      end
    end

    class ProxyTopologyDSL < Block
      NATIVE_OPTIONS = %i[policy fallback log_level geo_data geo_update routing_rules auto_config_kernel_parameter extra_config].freeze

      def initialize(registry, context, proxy)
        super(registry, context)
        @proxy = proxy
      end

      def lan(*values)
        add_interfaces(:lan, values, statement_site(__method__, block_given?))
      end

      def wan(*values)
        add_interfaces(:wan, values, statement_site(__method__, block_given?))
      end

      def direct(*values)
        raise EvaluationError, "direct does not accept a block" if block_given?
        values.flatten.each { |item| @proxy.direct << item unless @proxy.direct.include?(item) }
      end

      def dns(value)
        site = statement_site(__method__, block_given?)
        if @registry.dsl_v2? && value != :local
          raise EvaluationError, "#{loc(site)}: proxy #{@proxy.name.inspect} accepts dns :local under dsl 2. Configure native DNS with use_module \"network/dae\""
        end
        if @proxy.dns_site && @proxy.dns != value
          raise EvaluationError, "#{loc(site)}: proxy #{@proxy.name.inspect} dns conflicts with #{@proxy.dns.inspect} at #{loc(@proxy.dns_site)}"
        end
        @proxy.dns = value
        @proxy.dns_site = site
      end

      private

      def loc(site) = @registry.format_location(site)

      def add_interfaces(kind, values, site)
        options = @proxy.public_send(kind)
        values.flatten.each do |value|
          if @registry.dsl_v2? && !(Symbol === value)
            value = Networks.validate_interface(value, "#{loc(site)}: proxy #{@proxy.name.inspect} #{kind}", allow_loopback: true)
            if value == "auto"
              raise EvaluationError, "#{loc(site)}: proxy #{@proxy.name.inspect} #{kind} requires :auto for automatic WAN selection"
            end
          end
          options << value unless options.include?(value)
        end
      end

      def method_missing(method, *)
        if NATIVE_OPTIONS.include?(method) || %i[node_secrets subscription_secrets option].include?(method)
          require_legacy_option!("proxy #{@proxy.name.inspect} #{method}", "network/dae", @registry.source_location)
        end
        super
      end
    end

    class ProxyDSL < ProxyTopologyDSL
      def initialize(registry, context, proxy, secret_source, secret_references)
        super(registry, context, proxy)
        @secret_source = secret_source
        @secret_references = secret_references
      end

      def node_secrets(value)
        site = statement_site(__method__, block_given?)
        @proxy.node_secrets = tag_secret_list(value, site)
        @proxy.node_secrets_site = site
      end

      def subscription_secrets(value)
        site = statement_site(__method__, block_given?)
        @proxy.subscription_secrets = tag_secret_list(value, site)
        @proxy.subscription_secrets_site = site
      end

      def option(key, value)
        raise EvaluationError, "option does not accept a block" if block_given?
        @proxy.options[key] = value
      end

      NATIVE_OPTIONS.each do |field|
        define_method(field) do |value, &block|
          raise EvaluationError, "#{field} does not accept a block" if block
          option(field, value)
        end
      end

      private

      def tag_secret_list(value, site)
        src = @secret_source[:builtin] ? site.merge(workspace_callers: @secret_source[:workspace_callers]) : site
        if Array === value
          value.map { |item| String === item ? SecretPath.copy(item, src, references: @secret_references) : item }
        elsif String === value
          SecretPath.copy(value, src, references: @secret_references)
        else
          value
        end
      end
    end
  end
end
