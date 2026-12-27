module Dotm
  class PortRegistry
    Declaration = Data.define(:kind, :value, :site)
    PORT_NUMBERS = 1..65535

    def initialize(evaluation)
      @evaluation = evaluation
      @global = {}
      @hosts = Hash.new { |hosts, host| hosts[host] = {} }
      @catalog_closed = false
      @overrides = {}
      @candidate_overrides = {}
      @candidates = {}
      @defaults = {}
      @bindings = {}
      @claims = Hash.new { |claims, name| claims[name] = {} }
      @reads = {}
    end

    def self.validate_host(host)
      unless String === host && !host.empty? && !host.include?("/") &&
          !host.include?("\0") && ![".", ".."].include?(host)
        raise EvaluationError, "invalid port host name: #{host.inspect}"
      end
    end

    def read(name, site, host: Context::UNSET)
      validate_name(name, site)
      unless Context::UNSET.equal?(host)
        self.class.validate_host(host)
        if host != @evaluation.host
          declaration = catalog_override(name, host)
          unless declaration
            raise EvaluationError, "#{location(site)}: port #{name.inspect} for host #{host.inspect} must be defined in ports.rb"
          end
          return declaration.value.dup
        end
      end

      declaration = @bindings[name] || override_for(name) || @candidate_overrides[name] || @defaults[name] || @candidates[name]
      raise EvaluationError, "#{location(site)}: port #{name.inspect} is not registered" unless declaration

      value = declaration.value
      check_frozen(name, value, site)
      @reads[name] ||= [value, site, declaration.site]
      Range === value ? value.to_a : value.dup
    end

    def close_catalog!
      @catalog_closed = true
    end

    def ensure_catalog_open!
      raise EvaluationError, "ports.rb catalog is closed" if @catalog_closed
    end

    def override(name, value, site, catalog: false, host: nil)
      ensure_catalog_open! if catalog
      declaration = normalize(name, :override, value, site)
      layer = catalog ? (host ? @hosts[host] : @global) : @overrides
      previous = layer[name]
      check_frozen(name, declaration.value, site) unless catalog
      if previous && !same_ports?(previous.value, declaration.value)
        conflict(name, "override", previous, declaration)
      end
      unless catalog
        binding = @bindings[name]
        check_override(name, binding, declaration) if binding
      end
      layer[name] ||= declaration
      declaration.value.dup
    end

    def candidate(name, kind, value, site)
      candidates = kind == :override ? @candidate_overrides : @candidates
      candidates[name] ||= normalize(name, kind, value, site)
    rescue EvaluationError
      nil
    end

    def register(name, kind, value, shared, site)
      declaration = normalize(name, kind, value, site)
      override = override_for(name)
      binding = @bindings[name]
      if kind == :default
        previous = @defaults[name]
        if !override && previous && !same_ports?(previous.value, declaration.value)
          conflict(name, "default", previous, declaration)
        end
        resolved = binding || override || declaration
        check_frozen(name, resolved.value, site)
        @defaults[name] ||= declaration
      else
        check_override(name, declaration, override) if override
        if binding && (!same_ports?(binding.value, declaration.value) ||
            (binding.kind != kind && [binding.kind, kind].include?(:reserve)))
          conflict(name, "#{kind} and #{binding.kind}", binding, declaration)
        end
        check_frozen(name, declaration.value, site)
        @bindings[name] = declaration if !binding || (kind == :fixed && binding.kind == :claim)
        resolved = declaration
      end
      @claims[name][site] = @claims[name].fetch(site, true) && shared
      @reads[name] ||= [resolved.value, site, resolved.site]
      resolved.value.dup
    end

    def finalize!(check_conflicts: true)
      definitions = @global.merge(@hosts.fetch(@evaluation.host, {})).merge(@overrides)
      if check_conflicts
        @reads.each do |name, (value, site)|
          actual = @bindings[name] || definitions[name] || @defaults[name]
          unless actual
            candidate = @candidate_overrides[name] || @candidates.fetch(name)
            raise EvaluationError, "port #{name.inspect} first read at #{location(site)} as #{value.inspect}, but its declaration at #{location(candidate.site)} did not execute"
          end
          check_frozen(name, actual.value, actual.site)
        end
      end
      occupied = {}
      (definitions.keys | @claims.keys).sort.map do |name|
        claims = @claims.fetch(name, {})
        declaration = @bindings[name] || definitions[name] || @defaults.fetch(name)
        status = case @bindings[name]&.kind
        when :fixed then "fixed"
        when :reserve then "reserved"
        else claims.empty? ? "defined" : "active"
        end
        shared = !claims.empty? && claims.values.all?
        if check_conflicts && !claims.empty?
          numbers(declaration.value).each do |number|
            previous = occupied[number]
            if previous && !(previous[1] && shared)
              other, _, site = previous
              raise EvaluationError, "port #{number} conflict: #{other.inspect} at #{location(site)} and #{name.inspect} at #{location(declaration.site)}"
            end
            occupied[number] ||= [name, shared, declaration.site]
          end
        end
        {
          name: name.to_s, status: status, value: export_value(declaration.value),
          shared: shared, source: declaration.site, claims: claims.keys.sort_by { |site| site.values_at(:path, :line) }
        }
      end
    end

    private

    def catalog_override(name, host)
      @hosts.fetch(host, nil)&.[](name) || @global[name]
    end

    def override_for(name)
      @overrides[name] || catalog_override(name, @evaluation.host)
    end

    def validate_name(name, site)
      unless Symbol === name && /\A[a-z][a-z0-9_]{0,63}\z/.match?(name.to_s)
        raise EvaluationError, "#{location(site)}: invalid port name #{name.inspect}; expected a lowercase Symbol of 1 to 64 characters"
      end
    end

    def normalize(name, kind, value, site)
      validate_name(name, site)
      if kind == :reserve && Range === value
        first = value.begin
        last = value.end
        if Integer === first && Integer === last
          last -= 1 if value.exclude_end?
          return Declaration.new(kind, first..last, site) if first <= last && port_number?(first) && port_number?(last)
        end
      elsif Array === value
        return Declaration.new(kind, value.uniq.sort, site) if !value.empty? && value.all? { |port| port_number?(port) }
      elsif port_number?(value)
        return Declaration.new(kind, value, site)
      end
      allowed = "an integer or a nonempty array of integers"
      allowed += " or a bounded nonempty integer range" if kind == :reserve
      raise EvaluationError, "#{location(site)}: port #{name.inspect} #{kind} requires #{allowed} in 1..65535"
    end

    def port_number?(value)
      Integer === value && PORT_NUMBERS.cover?(value)
    end

    def numbers(value)
      Integer === value ? [value] : value
    end

    def same_ports?(left, right)
      left == right || numbers(left).to_a == numbers(right).to_a
    end

    def check_override(name, binding, override)
      if binding.kind == :reserve || !same_ports?(binding.value, override.value)
        conflict(name, "#{binding.kind} and override", binding, override)
      end
    end

    def check_frozen(name, value, site)
      read = @reads[name]
      if read && !same_ports?(read[0], value)
        raise EvaluationError, "#{location(site)}: port #{name.inspect} is frozen at #{read[0].inspect} by its first read at #{location(read[1])}; cannot change it to #{value.inspect}. Value from #{location(read[2])}. Place overrides before the first read, e.g. port #{name.inspect}, #{value.inspect} in the host or ports.rb"
      end
    end

    def conflict(name, kind, left, right)
      raise EvaluationError, "port #{name.inspect} #{kind} conflict: #{left.value.inspect} at #{location(left.site)} and #{right.value.inspect} at #{location(right.site)}"
    end

    def location(site)
      @evaluation.format_location(site)
    end

    def export_value(value)
      case value
      when Integer then {kind: "single", port: value}
      when Array then {kind: "list", ports: value}
      when Range then {kind: "range", start: value.begin, end: value.end}
      end
    end
  end

  class PortsBlock
    def self.apply(receiver, overrides, block)
      if overrides.empty? == block.nil?
        raise EvaluationError, "ports requires keyword overrides or a block"
      end

      block ? receiver.instance_eval(&block) : receiver.ports(**overrides)
    end

    def initialize(evaluation, catalog: false, host: nil)
      @evaluation = evaluation
      @catalog = catalog
      @host = host
    end

    def port(name, value)
      raise EvaluationError, "port does not accept a block" if block_given?
      @evaluation.ports.override(name, value, @evaluation.source_location, catalog: @catalog, host: @host)
    end

    def ports(**overrides, &block)
      raise EvaluationError, "ports in a ports block requires keyword overrides" if overrides.empty? || block

      overrides.each { |name, value| port(name, value) }
    end
  end

  class PortsCatalog < PortsBlock
    def initialize(evaluation, host = nil)
      super(evaluation, catalog: true, host: host)
    end

    def ports(**overrides, &block)
      @evaluation.ports.ensure_catalog_open!
      PortsBlock.apply(PortsBlock.new(@evaluation, catalog: true, host: @host), overrides, block)
    end

    def for_host(host, &block)
      @evaluation.ports.ensure_catalog_open!
      raise EvaluationError, "for_host cannot be nested in ports.rb" if @host
      raise EvaluationError, "for_host requires a block" unless block

      PortRegistry.validate_host(host)
      PortsCatalog.new(@evaluation, host).instance_eval(&block)
    end
  end
end
