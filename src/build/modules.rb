module Dotm
  ModuleCall = Data.define(:site, :feature_calls, :parent, :parent_user, :arguments, :workspace_callers, :generated) do
    def host?
      !generated && parent.nil? && feature_calls.empty?
    end

    def origin
      {site: site, feature_calls: feature_calls, parent: parent}
    end
  end

  class Modules
    # Only these built-in parameters denote ciphertext. A field name denotes
    # the secret inside one :by_key entry, never arbitrary nested values.
    SECRET_PARAMETERS = {
      "builtin/ai/codex" => {api_key_secret: :path, chatgpt_auth_secret: :path},
      "builtin/ai/pi" => {providers: "api_key_secret"},
      "builtin/dev/gh" => {credentials: "token_secret"},
      "builtin/dev/git" => {credentials: "token_secret"},
      "builtin/network/dae" => {node_secrets: :path_list, subscription_secrets: :path_list},
      "builtin/network/ddns-go" => {updates: "token_secret", credentials: :path},
      "builtin/network/easytier" => {network_key_secret: :path},
      "builtin/network/imnulogin" => {credentials_secret: :path, site_secret: :path},
      "builtin/network/networkmanager" => {connections: "psk_secret"},
      "builtin/network/pppoe" => {username_secret: :path, password_secret: :path},
      "builtin/system/users" => {users: "identity_secret"},
      "builtin/network/xray" => {private_key_secret: :path, public_key_secret: :path,
        uuid_secret: :path_list, short_id_secret: :path_list}
    }.freeze

    def initialize(evaluation)
      @evaluation = evaluation
      @calls = Hash.new { |hash, key| hash[key] = [] }
      @dependencies = {}
      @children = Hash.new { |hash, key| hash[key] = [] }
      @pending_callers = Hash.new { |hash, key| hash[key] = {} }
      @outputs = Hash.new { |hash, key| hash[key] = {} }
      @output_sites = Hash.new { |hash, key| hash[key] = {} }
    end

    def register_output(user, entry, name, value, site)
      key = [user, entry]
      if @outputs[key].key?(name)
        previous = @output_sites[key].fetch(name)
        raise EvaluationError, "#{location(site)}: duplicate output #{name.inspect} for module #{entry.name.inspect} (already declared at #{location(previous)})"
      end
      @outputs[key][name] = value
      @output_sites[key][name] = site
    end

    def direct?(id, user)
      @calls.any? do |(account, entry), calls|
        account == user && entry.builtin && entry.name == "builtin/#{id}" && calls.any?(&:host?)
      end
    end

    def add(name, user, call, explicit_for_user: nil)
      entry = resolve(name, call.site)
      analysis = @evaluation.unit_analysis(entry, "module", call.site, feature_calls: call.feature_calls)
      resolved_user = @evaluation.resolve_unit_user(
        "module", entry, analysis[:scope], user, call.site,
        explicit_for_user: explicit_for_user, feature_calls: call.feature_calls
      )
      # Arch DSL 2 keeps the compatibility parameters of system/base, but
      # resolves their original calls together with system/sysctl and routing.
      forwarded = call.arguments.slice(*Sysctl.forwarded_parameters(entry, @evaluation.dsl_v2?))
      unless forwarded.empty?
        writer = resolve(Sysctl::MODULE, call.site)
        @calls[[nil, writer]] << call.with(arguments: forwarded)
        call = call.with(arguments: call.arguments.except(*forwarded.keys))
      end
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

      unless @evaluation.dsl_v2?
        names = @dependencies.keys.map { |_, entry| entry.name }
        if names.include?("builtin/system/base") && names.include?("builtin/#{Sysctl::MODULE}")
          raise EvaluationError, "system/base and system/sysctl both manage #{Sysctl::PATH}; use system/base sysctl: on an unversioned host"
        end
      end

      origins = {}
      schedule(order) { |key| evaluate_instance(key, origins) }
    end

    def canonical_set(value, parameter, references: nil)
      return nil if nil.equal?(value)

      items = Array === value ? value : [value]
      unless !items.empty? && (items.all? { |v| String === v } || items.all? { |v| Symbol === v } || items.all? { |v| Integer === v })
        raise EvaluationError, "#{parameter} requires a nonempty list of strings, symbols or integers of one type"
      end
      SecretPath.unique(items, references: references).sort
    end

    def parameter(origin, calls, name, merge, site, unset)
      entries = calls.filter_map do |call|
        [call.arguments.fetch(name), call] if call.arguments.key?(name)
      end
      return unset if entries.empty?

      shape = SECRET_PARAMETERS[origin[:name]]&.fetch(name, nil)
      return select(origin, name.inspect, preferred(entries, origin, name), merge, shape) unless merge == :by_key

      sysctl = origin[:name] == "builtin/#{Sysctl::MODULE}" && name == :sysctl
      values = {}
      entries.each do |value, call|
        unless Hash === value && value.keys.all? { |key| String === key || Symbol === key }
          raise EvaluationError, "#{location(call.site)}: module #{origin[:name].inspect} parameter #{name.inspect} requires a map with string or symbol keys (#{location(site)})"
        end
        if sysctl
          Sysctl.merge_keys(value, location(call.site)).each do |key, (path, item)|
            (values[key] ||= []) << [item, call, path]
          end
        else
          value.each { |key, item| (values[key] ||= []) << [item, call, key] }
        end
      end
      values.keys.sort_by { |key| [key.class.name, key.to_s] }.to_h do |key|
        candidates = preferred(values.fetch(key), origin, name)
        if sysctl && candidates.map(&:last).uniq.size > 1
          sites = candidates.map { |_, call| location(call.site) }.uniq.join(", ")
          raise EvaluationError, "module #{origin[:name].inspect}: conflicting sysctl spellings for #{key.inspect} at #{sites}"
        end
        merged_key = combine_sources(candidates.map(&:last))
        [merged_key, select(origin, "#{name.inspect}[#{key.inspect}]", candidates, nil, shape)]
      end
    end

    private

    # A max heap of DFS postorder indices keeps the existing reverse-postorder
    # tie-break even when a producer releases a higher priority consumer.
    class ReadyModules
      def initialize
        @heap = []
      end

      def push(index)
        child = @heap.length
        while child > 0
          parent = (child - 1) / 2
          break if @heap[parent] >= index

          @heap[child] = @heap[parent]
          child = parent
        end
        @heap[child] = index
      end

      def pop
        first = @heap.first
        last = @heap.pop
        return first if @heap.empty?

        parent = 0
        while (child = parent * 2 + 1) < @heap.length
          child += 1 if child + 1 < @heap.length && @heap[child + 1] > @heap[child]
          break if last >= @heap[child]

          @heap[parent] = @heap[child]
          parent = child
        end
        @heap[parent] = last
        first
      end
    end

    def schedule(order)
      priority = order.each_with_index.to_h
      ready = ReadyModules.new
      evaluated = {}
      consumers = Hash.new { |hash, key| hash[key] = [] }
      pending = {}

      # A parent can introduce output references while it is evaluated. Inspect
      # arguments once, after the last static caller has supplied its values.
      collect = lambda do |key|
        producers = output_dependencies(key).reject { |producer| evaluated.key?(producer) }
        pending[key] = producers.length
        producers.each { |producer| consumers[producer] << key }
        ready.push(priority.fetch(key)) if producers.empty?
      end
      @dependencies.each_key { |key| collect.call(key) if @pending_callers[key].empty? }

      while (index = ready.pop)
        key = order.fetch(index)
        yield key
        evaluated[key] = true
        consumers.delete(key)&.each do |consumer|
          pending[consumer] -= 1
          ready.push(priority.fetch(consumer)) if pending[consumer].zero?
        end
        @children[key].each do |child|
          @pending_callers[child].delete(key)
          collect.call(child) if @pending_callers[child].empty?
        end
      end

      raise_dependency_cycle(order - evaluated.keys, evaluated) if evaluated.size != order.size
    end

    def output_dependencies(key)
      call_output_refs(key).map do |ref|
        producer = ref.producer_key
        unless @dependencies.key?(producer)
          scope = ref.user.nil? ? "" : " (target user #{ref.user.inspect})"
          raise EvaluationError, "#{location(ref.site)}: module #{ref.entry.name.inspect}#{scope} is not enabled on this host (needed for output #{ref.key.inspect})"
        end
        if producer == key
          raise EvaluationError, "#{location(ref.site)}: module output cycle: #{key.last.name.inspect} references its own output #{ref.key.inspect} (target user #{ref.user.inspect})"
        end
        producer
      end.uniq
    end

    def evaluate_instance(key, origins)
      user, entry = key
      name = entry.name
      calls = resolve_call_outputs(key)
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

    def preferred(entries, origin, name)
      host_values = entries.select { |_, call| call.host? }
      if !host_values.empty? && host_values.size != entries.size
        @evaluation.resolution&.override(origin, name, host_values)
      end
      host_values.empty? ? entries : host_values
    end

    def select(origin, parameter, candidates, merge, secret_shape)
      if secret_shape
        candidates = candidates.map { |value, call| [normalize_secret(value, secret_shape, call.site), call] }
      end
      if merge == :set
        candidates = candidates.map { |value, call| [canonical_set(value, parameter), call] }
      end
      value = candidates.first.first
      if candidates.any? { |other, _| !value.eql?(other) }
        sites = candidates.map { |_, call| location(call.site) }.uniq
        raise EvaluationError, "module #{origin[:name].inspect} (target user #{origin[:user].inspect}): conflicting parameter #{parameter} at #{sites.join(', ')}"
      end
      combine_sources(candidates.map(&:first))
    end

    def combine_sources(values)
      values.reduce { |combined, value| SecretPath.combine_sources(combined, value) }
    end

    def normalize_secret(value, shape, site)
      case shape
      when :path
        normalize_secret_path(value, site)
      when :path_list
        return normalize_secret_path(value, site) unless Array === value

        value.map { |item| normalize_secret_path(item, site) }
      else
        return value unless Hash === value

        value.to_h do |key, item|
          if (String === key || Symbol === key) && key.to_s == shape
            item = normalize_secret_path(item, site)
          end
          [key, item]
        end
      end
    end

    def normalize_secret_path(value, site)
      return value unless SecretPath.valid_reference?(value)

      relative, origin = SecretPath.resolve_at(value, site)
      canonical = "@/#{relative}"
      return value if canonical == value

      sources = SecretPath.sources(value)
      normalized = SecretPath.with_sources(canonical, sources.empty? ? [origin] : sources)
      value.frozen? ? normalized.freeze : normalized
    rescue EvaluationError
      # Preserve the module's own validation of the selected option, including
      # role-dependent fields. The actual secret use emits the path diagnostic.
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
      links = @dependencies[key]
      # A static caller may add system/base options during evaluation. Make
      # the writer wait for that caller even if it has no calls yet.
      unless Sysctl.forwarded_parameters(entry, @evaluation.dsl_v2?).empty?
        links = [*links, [1, Sysctl::MODULE]]
      end
      links.each do |line, child|
        child_site = {path: entry.path, line: line}
        child_entry = resolve(child, child_site)
        child_analysis = @evaluation.unit_analysis(child_entry, "module", child_site)
        child_user = @evaluation.resolve_unit_user("module", child_entry, child_analysis[:scope], user, child_site)
        child_key = [child_user, child_entry]
        @children[key] << child_key unless @pending_callers[child_key].key?(key)
        @pending_callers[child_key][key] = child_site
        visit(child_key, child_site, active, order)
      end
      active.delete(key)
      order << key
    rescue EvaluationError, SyntaxError => error
      raise EvaluationError, "#{location(site)}: #{error.message}"
    end

    def call_output_refs(key)
      refs = []
      @calls[key].each do |call|
        call.arguments.each_value { |value| collect_output_refs(value, refs) }
      end
      refs
    end

    def collect_output_refs(value, refs)
      case value
      when ModuleOutputRef then refs << value
      when Array then value.each { |item| collect_output_refs(item, refs) }
      when Hash then value.each_value { |item| collect_output_refs(item, refs) }
      end
    end

    def resolve_call_outputs(key)
      resolved = @calls.fetch(key).map do |call|
        args = call.arguments.transform_values { |value| resolve_output_value(value) }
        ModuleCall.new(call.site, call.feature_calls, call.parent, call.parent_user, args, call.workspace_callers, call.generated)
      end
      @calls[key] = resolved
    end

    def resolve_output_value(value)
      case value
      when ModuleOutputRef
        producer = value.producer_key
        outputs = @outputs[producer]
        unless outputs.key?(value.key)
          scope = value.user.nil? ? "" : " (target user #{value.user.inspect})"
          raise EvaluationError, "#{location(value.site)}: module #{value.entry.name.inspect}#{scope} did not output #{value.key.inspect}"
        end
        outputs.fetch(value.key)
      when Array then value.map { |item| resolve_output_value(item) }
      when Hash then value.transform_values { |item| resolve_output_value(item) }
      else value
      end
    end

    def raise_dependency_cycle(remaining, evaluated)
      edges = {}
      remaining.each do |node|
        waits = []
        @pending_callers[node].each do |caller_key, site|
          waits << [caller_key, "#{location(site)}: use_module #{node.last.name.inspect}"]
        end
        call_output_refs(node).each do |ref|
          producer = ref.producer_key
          # A caller still pending may be blocking a reference to a disabled
          # producer. Only enabled, unfinished nodes can be on this cycle.
          next if evaluated.key?(producer) || !@dependencies.key?(producer)

          waits << [producer, "#{location(ref.site)}: #{ref.label}"]
        end
        edges[node] = waits
      end

      find_cycle = lambda do |node, stack, seen|
        if stack.key?(node)
          nodes = stack.keys.drop(stack.keys.index(node)) + [node]
          names = nodes.map { |item| item.last.name.inspect }
          details = nodes.each_cons(2).map do |from, to|
            scope = from.first ? "target user #{from.first.inspect}" : "system"
            "  #{from.last.name.inspect} (#{scope}) waits for #{to.last.name.inspect} at #{stack.fetch(from)}"
          end
          raise EvaluationError, (["module dependency cycle: #{names.join(' -> ')}"] + details).join("\n")
        end
        return if seen[node]

        edges.fetch(node).each do |target, reason|
          stack[node] = reason
          find_cycle.call(target, stack, seen)
        end
        stack.delete(node)
        seen[node] = true
      end

      seen = {}
      remaining.sort_by { |user, entry| [user ? 1 : 0, user.to_s, entry.name] }.each do |node|
        find_cycle.call(node, {}, seen)
      end
      names = remaining.map { |item| item.last.name.inspect }.sort
      raise EvaluationError, "module dependency cycle involving: #{names.join(', ')}"
    end

    def location(site)
      @evaluation.format_location(site)
    end
  end
end
