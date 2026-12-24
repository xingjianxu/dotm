module Dotm
  module Networks
    class BackendContext
      def initialize(registry, site)
        @registry = registry
        @site = site
        freeze
      end

      def net(name)
        @registry.net(name, @site)
      end
    end

    class Compiler
      def initialize(registry, evaluation)
        @registry = registry
        @evaluation = evaluation
      end

      def compile!
        Backends::NetworkManager.new(@registry, @evaluation).compile!
        Backends::Pppoe.new(@registry, @evaluation).compile!
        Backends::EasyTier.new(@registry, @evaluation).compile!
        Backends::Dnsmasq.new(@registry, @evaluation).compile!
        Backends::Sysctl.new(@registry, @evaluation).compile!
        Backends::Nftables.new(@registry, @evaluation).compile!
        Backends::Dae.new(@registry, @evaluation).compile!
        compile_custom_backends
      end

      private

      def compile_custom_backends
        @registry.custom_backends.each do |backend|
          args = backend.options.dup
          if backend.block
            computed = backend.block.call(BackendContext.new(@registry, backend.site))
            unless Hash === computed
              raise EvaluationError, "#{@registry.format_location(backend.site)}: backend block must return a Hash of module parameters"
            end
            args.merge!(computed)
          end
          call = ModuleCall.new(backend.site, [], nil, nil, args, [backend.site], true)
          @evaluation.modules.add(backend.module_path, nil, call)
        end
      end
    end
  end
end
