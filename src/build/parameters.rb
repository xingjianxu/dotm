module Dotm
  class Context
    PARAM_TYPES = [:bool, :port, :integer, :string].freeze

    def param(name, required: false, default: UNSET, merge: nil, values: UNSET, type: UNSET, &fallback)
      kind = @module_origin ? "module" : "feature"
      raise EvaluationError, "param requires a symbol in a feature" unless @module_origin || (!@feature_calls.empty? && Symbol === name)
      raise EvaluationError, "module param requires a symbol" unless Symbol === name
      raise EvaluationError, "duplicate #{kind} parameter #{name.inspect}" if @provided_params.key?(name)
      raise EvaluationError, "merge is only available for module parameters" unless @module_origin || merge.nil?
      unless merge.nil? || merge == :by_key || merge == :set
        raise EvaluationError, "module parameter #{name.inspect}: merge must be :by_key or :set"
      end
      label = "parameter #{name.inspect}"
      raise EvaluationError, "#{label} cannot combine default: with a block" if fallback && !default.equal?(UNSET)
      unless type.equal?(UNSET)
        validate.enum(type, PARAM_TYPES, "#{label} type:")
        if merge == :by_key || (merge == :set && type == :bool)
          raise EvaluationError, "#{label} type: #{type.inspect} cannot use merge: #{merge.inspect}"
        end
      end

      site = source_location
      value = if @module_origin
        @evaluation.modules.parameter(@module_origin, @module_calls, name, merge, site, UNSET)
      else
        @arguments.fetch(name, UNSET)
      end
      provided = !value.equal?(UNSET)
      if provided && !default.equal?(UNSET) && merge
        # Eager collection defaults must have a valid shape even when overridden.
        parameter_default(name, default, merge, site)
      end
      unless provided
        default = fallback.call if fallback
        if default.equal?(UNSET)
          missing_parameter!(name) if required
          value = nil
        else
          value = parameter_default(name, default, merge, site)
        end
      end

      unless type.equal?(UNSET) || (!provided && default.equal?(UNSET))
        if merge == :set
          validate.list(value, label, uniq: false) { |item, at| check_parameter_type(type, item, at) }
        else
          check_parameter_type(type, value, label)
        end
      end
      validate.enum(value, values, label) unless values.equal?(UNSET)
      @provided_params[name] = provided
      params[name] = value
    end

    def param_provided?(name)
      unless Symbol === name && @provided_params.key?(name)
        raise EvaluationError, "param_provided? requires a declared parameter Symbol: #{name.inspect}"
      end

      @provided_params.fetch(name)
    end

    private

    def parameter_default(name, default, merge, site)
      if merge == :by_key && !(Hash === default && default.keys.all? { |key| String === key || Symbol === key })
        raise EvaluationError, "module parameter #{name.inspect}: default must be a map with string or symbol keys"
      end
      value = @secret_references.capture(default, secret_source(site))
      return value unless merge == :set

      @evaluation.modules.canonical_set(value, name.inspect, references: @secret_references)
    end

    def check_parameter_type(type, value, label)
      case type
      when :bool then validate.bool(value, label)
      when :port then validate.port(value, label)
      when :integer
        raise EvaluationError, "#{label} must be an integer" unless Integer === value
      when :string
        raise EvaluationError, "#{label} must be a string" unless String === value
      end
    end

    def missing_parameter!(name)
      raise EvaluationError, "missing required feature parameter #{name.inspect}" unless @module_origin

      sites = @module_calls.map { |call| @evaluation.format_location(call.site) }.uniq
      raise EvaluationError, "module #{@module_origin[:name].inspect}: missing required parameter #{name.inspect} (called at #{sites.join(', ')})"
    end
  end
end
