module Dotm
  module BootDeclaration
    class Policy
      attr_reader :kernels, :parameters

      def initialize
        @kernels = []
        @parameters = []
      end

      def kernel(name)
        location = caller_locations(1, 1).first
        if block_given?
          raise EvaluationError, "#{location.path}:#{location.lineno}: boot kernel does not accept a block"
        end

        @kernels << [name, {path: location.path, line: location.lineno}]
        nil
      end

      def params(*values)
        if values.empty? || block_given?
          location = caller_locations(1, 1).first
          raise EvaluationError, "#{location.path}:#{location.lineno}: boot params requires parameters without a block"
        end

        @parameters.concat(values)
        nil
      end
    end

    def boot(**options, &block)
      site = source_location
      location = @evaluation.format_location(site)
      unless @entry.path.start_with?("hosts/") && site[:path] == @entry.path &&
          @feature_calls.empty? && !@module_origin && @user_override.nil? && !@system_override
        raise EvaluationError, "#{location}: boot requires a call in the host entry"
      end
      if @boot_site
        raise EvaluationError, "#{location}: boot already declared at #{@evaluation.format_location(@boot_site)}"
      end

      @boot_site = site
      if dsl_v2?
        unless options.empty? && block
          raise EvaluationError, "#{location}: use boot do ... end with kernel and params in DSL 2"
        end

        policy = Policy.new
        policy.instance_exec(&block)
        kernels = policy.kernels.empty? ? [[:standard, site]] : policy.kernels
        declare_arch_boot(kernels, policy.parameters, site)
      else
        if block
          raise EvaluationError, "#{location}: boot requires a call in the host entry"
        end

        declare_legacy_boot(site, **options)
      end
      nil
    end

    def installation_input(kind, value)
      unless @entry.builtin && @module_origin && !block_given?
        location = @evaluation.format_location(source_location)
        raise EvaluationError, "#{location}: installation_input is reserved for built-in modules"
      end

      case kind
      when :network_connections
        site = secret_source(source_location)
        @evaluation.record_install_connections(value) do |path|
          SecretPath.resolve_at(path, site, references: @secret_references).first
        end
      when :rust_toolchains
        @evaluation.record_install_rust(value, @module_origin[:user])
      else
        raise EvaluationError, "unsupported installation input #{kind.inspect}"
      end
      nil
    end

    private

    def declare_default_boot
      site = {path: @entry.path, line: 1}
      if dsl_v2?
        declare_arch_boot([[:standard, site]], [], site)
      else
        declare_boot(["linux"], [], site)
      end
    end

    def declare_arch_boot(kernels, parameters, site)
      previous = {}
      validate_boot_parameters(parameters, @evaluation.format_location(site), "params")
      names = kernels.map do |name, kernel_site|
        location = @evaluation.format_location(kernel_site)
        unless %i[standard lts desktop hardened].include?(name)
          raise EvaluationError, "#{location}: boot kernel requires :standard, :lts, :desktop or :hardened"
        end
        if previous.key?(name)
          raise EvaluationError, "#{location}: duplicate boot kernel #{name.inspect}, first declared at #{previous[name]}"
        end

        previous[name] = location
        @evaluation.resolve_resource(:kernel, name: name, site: kernel_site)
      end
      @evaluation.resolve_resource(:boot, name: :boot, site: site)
      declare_boot(names, parameters, site)
    end

    def declare_legacy_boot(site, bootloader: nil, kernels: [:linux], kernel_params: [])
      location = @evaluation.format_location(site)
      unless bootloader == :systemd_boot
        raise EvaluationError, "#{location}: boot bootloader: must be :systemd_boot"
      end

      supported = %i[linux linux_lts linux_zen linux_hardened]
      unless Array === kernels && !kernels.empty? && kernels.uniq == kernels &&
          kernels.all? { |kernel| supported.include?(kernel) }
        raise EvaluationError, "#{location}: boot kernels: requires an array of distinct :linux, :linux_lts, :linux_zen or :linux_hardened"
      end

      validate_boot_parameters(kernel_params, location, "kernel_params:")
      names = kernels.map { |kernel| kernel.to_s.tr("_", "-") }
      declare_boot(names, kernel_params, site)
    end

    def declare_boot(kernels, kernel_params, site)
      declare("boot", [], {bootloader: "systemd_boot", kernels: kernels, kernel_params: kernel_params},
        nil, nil, site)
      declare("packages", ["systemd", "mkinitcpio", *kernels], {}, nil, nil, site)
    end

    def validate_boot_parameters(parameters, location, option)
      unless Array === parameters
        raise EvaluationError, "#{location}: boot #{option} requires an array of strings"
      end

      parameter_bytes = parameters.sum do |parameter|
        unless String === parameter && parameter.ascii_only? &&
            /\A[A-Za-z0-9][A-Za-z0-9_.-]*(?:=[A-Za-z0-9_.,:\/@%+=-]+)?\z/.match?(parameter)
          raise EvaluationError, "#{location}: boot #{option} invalid parameter #{parameter.inspect}"
        end

        name = parameter.split("=", 2).first
        if %w[root rootflags rootfstype ro rw initrd].include?(name)
          raise EvaluationError, "#{location}: boot #{option} #{name} is managed by the boot configuration"
        end

        parameter.bytesize + 1
      end

      if parameter_bytes > Context::BOOT_KERNEL_PARAMS_MAX_BYTES
        label = option.delete_suffix(":")
        raise EvaluationError, "#{location}: boot #{label} exceeds #{Context::BOOT_KERNEL_PARAMS_MAX_BYTES} bytes including separators"
      end
    end
  end
end
