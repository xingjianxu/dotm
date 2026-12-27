module Dotm
  module Networks
    class Block
      include ContextQueries

      def initialize(registry, context)
        @registry = registry
        @context = context
      end

      # Keep ordinary Ruby parameter values and their source tracking intact.
      def params = super.dup.freeze

      private

      def statement_site(method, has_block)
        raise EvaluationError, "#{method} does not accept a block" if has_block

        @registry.source_location
      end

      def require_legacy_option!(option, module_name, site)
        return unless @registry.dsl_v2?

        raise EvaluationError, "#{@registry.format_location(site)}: #{option} belongs in use_module #{module_name.inspect} under dsl 2"
      end

      def method_missing(method, *)
        return super unless @registry.dsl_v2?

        site = @registry.source_location
        raise EvaluationError, "#{@registry.format_location(site)}: #{method} is unavailable inside this network block"
      end
    end

    class DSL < Block
      def initialize(registry, context, block_site, secret_source: nil, secret_references: nil)
        super(registry, context)
        @block_site = block_site
        @secret_source = secret_source || block_site
        @secret_references = secret_references
      end

      def router
        raise EvaluationError, "router does not accept a block" if block_given?
        @registry.enable_router!(@registry.source_location)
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

      def pppoe(name, over:, &block)
        site = @registry.source_location
        entry = @registry.ensure_pppoe(name, site)
        @registry.bind_pppoe(entry, over, site)
        PppoeDSL.new(@registry, @context, entry, @secret_source, @secret_references).instance_eval(&block) if block
        entry
      end

      def endpoint(name, address, via:)
        site = statement_site(__method__, block_given?)
        label = "#{@registry.format_location(site)}: endpoint #{name.inspect}"
        ip, family = Networks.parse_ip(address, label)
        @registry.add_endpoint(name, ip, family, via, site)
      end

      def dns(&block)
        site = @registry.source_location
        raise EvaluationError, "#{@registry.format_location(site)}: dns requires a block" unless block

        DnsDSL.new(@registry, @context).instance_eval(&block)
      end

      def ddns(name, token_secret: Context::UNSET, ipv4: nil, ipv6: nil, ttl: Context::UNSET, &block)
        site = @registry.source_location
        label = "#{@registry.format_location(site)}: ddns"
        Networks.validate_name(name, "#{label} name")
        label = "#{label} #{name.inspect}"
        raise EvaluationError, "#{label} accepts keyword arguments only" if block
        raise EvaluationError, "#{label} requires ipv4 or ipv6" if ipv4.nil? && ipv6.nil?

        validator = @context.validate
        options = {}
        if @registry.dsl_v2?
          unless token_secret.equal?(Context::UNSET) && ttl.equal?(Context::UNSET)
            raise EvaluationError, "#{label} accepts record and address options under dsl 2. Pass credentials: or updates: to use_module \"network/ddns-go\""
          end
        else
          raise ArgumentError, "missing keyword: :token_secret" if token_secret.equal?(Context::UNSET)

          options[:token_secret] = ddns_token_secret(token_secret, site, label)
          options[:ttl] = ttl.equal?(Context::UNSET) ? :auto : ttl
        end
        {ipv4: ipv4, ipv6: ipv6}.each do |family, config|
          next if config.nil?

          family_label = "#{label} #{family}"
          source = if @registry.dsl_v2?
            DdnsRecords.address_source(validator, config, family_label, logical_interfaces: true)
          else
            validator.mapping(config, [:domains, :interface, :urls], family_label, required: [:domains])
          end
          interface = source[:interface]
          if !interface.nil? && !(Symbol === interface)
            source[:interface] = Networks.validate_interface(interface, "#{family_label} interface")
          end
          options[family] = source
        end
        @registry.ddns_updates << DdnsUpdate.new(name, options, site)
      end

      def firewall(&block)
        site = @registry.source_location
        raise EvaluationError, "#{@registry.format_location(site)}: firewall requires a block" unless block

        fw = @registry.ensure_firewall!(site)
        FirewallDSL.new(@registry, @context, fw).instance_eval(&block)
      end

      def easytier(name, &block)
        site = @registry.source_location
        if @registry.dsl_v2?
          raise EvaluationError, "#{@registry.format_location(site)}: easytier moved to mesh under dsl 2. Pass software settings to use_module \"network/easytier\""
        end
        entry = @registry.ensure_easytier(name, site)
        EasyTierDSL.new(@registry, @context, entry, @secret_source, @secret_references).instance_eval(&block) if block
        entry
      end

      def mesh(name, &block)
        site = @registry.source_location
        unless @registry.dsl_v2?
          raise EvaluationError, "#{@registry.format_location(site)}: mesh requires dsl 2. Use easytier in an unversioned host"
        end

        entry = @registry.ensure_easytier(name, site)
        MeshDSL.new(@registry, @context, entry).instance_eval(&block) if block
        entry
      end

      def proxy(name, module: Context::UNSET, **options, &block)
        site = @registry.source_location
        mod_path = binding.local_variable_get(:module)
        if @registry.dsl_v2?
          unless mod_path.equal?(Context::UNSET) && options.empty?
            raise EvaluationError, "#{@registry.format_location(site)}: proxy module: and software options moved to use_module under dsl 2"
          end

          entry = @registry.ensure_proxy(name, site)
          ProxyTopologyDSL.new(@registry, @context, entry).instance_eval(&block) if block
          return entry
        end

        mod_path = nil if mod_path.equal?(Context::UNSET)
        entry = @registry.ensure_proxy(name, site, module_path: mod_path)
        entry.options.merge!(options)
        ProxyDSL.new(@registry, @context, entry, @secret_source, @secret_references).instance_eval(&block) if block
        entry
      end

      def backend(module_path, **options, &block)
        site = @registry.source_location
        if @registry.dsl_v2?
          raise EvaluationError, "#{@registry.format_location(site)}: backend moved to use_module under dsl 2. Pass topology from net(...)"
        end
        @registry.add_custom_backend(module_path, options, block, site)
      end

      private

      def ddns_token_secret(value, site, label)
        raise EvaluationError unless SecretPath.valid_reference?(value)

        source = if @secret_source[:builtin] && site[:path].start_with?("builtin/")
          site.merge(builtin: true, workspace_callers: @secret_source[:workspace_callers])
        else
          site
        end
        secret = SecretPath.copy(value, source, references: @secret_references)
        relative, origin = SecretPath.resolve_at(secret, source)
        SecretPath.with_sources("@/#{relative}", [origin])
      rescue EvaluationError
        raise EvaluationError, "#{label} token_secret must resolve to a relative .age path inside the workspace"
      end

      def declare_network(kind, name, interface:, autoconnect:, autoconnect_priority:, activate:, extra_config:, &block)
        site = @registry.source_location
        network = @registry.ensure_network(name, kind, site)
        dsl = NetworkDSL.new(@registry, @context, network, @secret_source, @secret_references)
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
