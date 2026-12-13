module Dotm
  ModuleCall = Data.define(:site, :feature_calls, :parent, :parent_user, :arguments) do
    def host?
      parent.nil? && feature_calls.empty?
    end

    def origin
      {site: site, feature_calls: feature_calls, parent: parent}
    end
  end

  class Modules
    def initialize(evaluation)
      @evaluation = evaluation
      @calls = Hash.new { |hash, key| hash[key] = [] }
      @dependencies = {}
    end

    def add(name, user, call, explicit_for_user: nil)
      entry = resolve(name, call.site)
      analysis = @evaluation.unit_analysis(entry, "module", call.site, feature_calls: call.feature_calls)
      resolved_user = @evaluation.resolve_unit_user(
        "module", entry, analysis[:scope], user, call.site,
        explicit_for_user: explicit_for_user, feature_calls: call.feature_calls
      )
      @calls[[resolved_user, entry]] << call
    end

    def evaluate
      order = []
      active = {}
      @calls.keys.sort_by { |user, entry| [user ? 1 : 0, user.to_s, entry.name] }.each do |key|
        call = @calls.fetch(key).first
        visit(key, call.site, active, order)
      rescue EvaluationError => error
        raise if call.feature_calls.empty?

        sites = call.feature_calls.map { |feature| "  called at #{location(feature[:site])}" }
        raise EvaluationError, ([error.message] + sites).join("\n")
      end
      origins = {}
      order.reverse_each do |key|
        user, entry = key
        name = entry.name
        calls = @calls.fetch(key)
        parents = calls.filter_map { |call| origins.fetch([call.parent_user, call.parent]) if call.parent }
        origin = {
          name: name,
          user: user,
          calls: calls.map(&:origin),
          ancestor_calls: parents.flat_map { |parent| parent[:calls].flat_map { |call|
            [call[:site], *call[:feature_calls].map { |feature| feature[:site] }]
          } + parent[:ancestor_calls] }.uniq,
          module_ancestors: parents.flat_map { |parent| [parent[:name], *parent[:module_ancestors]] }.uniq.sort,
          feature_ancestors: (calls.flat_map { |call| call.feature_calls.map { |feature| feature[:name] } } +
            parents.flat_map { |parent| parent[:feature_ancestors] }).uniq.sort
        }
        origins[[user, name]] = origin
        begin
          analysis = @evaluation.unit_analysis(entry, "module")
          Context.new(@evaluation, entry, [], user, {},
            module_origin: origin, module_calls: calls, dependencies: @dependencies.fetch(key),
            unit_scope: analysis[:scope]).evaluate
        rescue StandardError, ScriptError => error
          sites = origin[:ancestor_calls] + calls.flat_map { |call| [call.site, *call.feature_calls.map { |feature| feature[:site] }] }
          raise error.exception(([error.message] + sites.uniq.map { |site| "  called at #{location(site)}" }).join("\n"))
        end
      end
    end

    def canonical_set(value, parameter)
      return nil if nil.equal?(value)

      items = Array === value ? value : [value]
      unless !items.empty? && (items.all? { |v| String === v } || items.all? { |v| Symbol === v })
        raise EvaluationError, "#{parameter} requires a nonempty list of strings or symbols of one type"
      end
      items.uniq.sort
    end

    def parameter(origin, calls, name, merge, site, unset)
      entries = calls.filter_map do |call|
        [call.arguments.fetch(name), call] if call.arguments.key?(name)
      end
      return unset if entries.empty?
      return select(origin, name.inspect, entries, merge) unless merge == :by_key

      values = {}
      entries.each do |value, call|
        unless Hash === value && value.keys.all? { |key| String === key || Symbol === key }
          raise EvaluationError, "#{location(call.site)}: module #{origin[:name].inspect} parameter #{name.inspect} requires a map with string or symbol keys (#{location(site)})"
        end
        value.each { |key, item| (values[key] ||= []) << [item, call] }
      end
      values.keys.sort_by { |key| [key.class.name, key.to_s] }.to_h do |key|
        [key, select(origin, "#{name.inspect}[#{key.inspect}]", values.fetch(key))]
      end
    end

    private

    def select(origin, parameter, entries, merge = nil)
      host_values = entries.select { |_, call| call.host? }
      candidates = host_values.empty? ? entries : host_values
      if merge == :set
        candidates = candidates.map { |value, call| [canonical_set(value, parameter), call] }
      end
      value = candidates.first.first
      if candidates.any? { |other, _| !value.eql?(other) }
        sites = candidates.map { |_, call| location(call.site) }.uniq
        raise EvaluationError, "module #{origin[:name].inspect} (target user #{origin[:user].inspect}): conflicting parameter #{parameter} at #{sites.join(', ')}"
      end
      value
    end

    def resolve(name, site)
      @evaluation.module_entry(name)
    rescue EvaluationError => error
      raise EvaluationError, "#{location(site)}: #{error.message}"
    end

    def visit(key, site, active, order)
      if active.key?(key)
        sites = active.values.drop(active.keys.index(key)) + [site]
        raise EvaluationError, "module cycle: #{sites.map { |item| location(item) }.join(' -> ')} (#{key.last.name.inspect})"
      end
      return if @dependencies.key?(key)

      user, entry = key
      active[key] = site
      analysis = @evaluation.unit_analysis(entry, "module")
      @dependencies[key] = analysis[:dependencies]
      @dependencies[key].each do |line, child|
        child_site = {path: entry.path, line: line}
        child_entry = resolve(child, child_site)
        child_analysis = @evaluation.unit_analysis(child_entry, "module", child_site)
        child_user = @evaluation.resolve_unit_user("module", child_entry, child_analysis[:scope], user, child_site)
        visit([child_user, child_entry], child_site, active, order)
      end
      active.delete(key)
      order << key
    rescue EvaluationError, SyntaxError => error
      raise EvaluationError, "#{location(site)}: #{error.message}"
    end

    def location(site)
      @evaluation.format_location(site)
    end
  end
end
