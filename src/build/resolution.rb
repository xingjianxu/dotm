module Dotm
  # One instance per host. Explicit calls remain in Modules. Generated calls
  # enter the same graph only after every host and feature has been expanded.
  class Resolution
    REASONS = %w[explicit default dependency].freeze

    def initialize(modules, providers: Arch::PROVIDERS)
      @modules = modules
      @providers = providers
      @pending = []
      @selections = {}
      @overrides = {}
      @packages = {}
      @owners = {}
      @instances = {}
      @dependencies = {}
    end

    def packages(names, site)
      names.uniq.filter_map do |name|
        package = resource(:package, name: name, site: site)
        next if @packages[package]

        @packages[package] = true
        package
      end
    end

    def resource(capability, name:, site:, user: nil)
      implementation = Arch::RESOURCES[capability]
      implementation = implementation[name] if Hash === implementation
      unless implementation
        raise EvaluationError, "#{location(site)}: unsupported Arch #{capability} #{name.inspect}"
      end
      record(capability, user, name, implementation, "default", [site])
      implementation
    end

    def generate(capability, name:, arguments:, sites:, user: nil, dependency: false, feature_calls: [], workspace_callers: nil)
      raise EvaluationError, "missing declaration source for #{capability}" if sites.empty?

      request = {name: name, user: user, arguments: arguments, sites: sites, dependency: dependency,
        feature_calls: feature_calls, workspace_callers: workspace_callers || sites}
      @pending << [capability, request]
      # Network adapters can reference a producer's output during compilation.
      # At that point all explicit host choices have already been collected.
      providers = @providers.fetch(capability, [])
      providers.one? ? providers.first.id : choose(capability, request).first.id
    end

    def compile!
      @pending.each { |capability, request| resolve(capability, request, []) }
      @pending.clear
    end

    def override(origin, key, entries)
      sites = entries.map { |_, call| call.site }
      # Never render a value, a map key supplied as a secret, or an opaque
      # module parameter in the public report.
      item = {implementation: origin[:name].delete_prefix("builtin/"), key: key.to_s,
        withdrawn: entries.all? { |value, _| value.nil? }}.merge(scope(origin[:user]))
      (@overrides[item] ||= []).concat(sites)
    end

    def report
      selections = @selections.sort_by(&:first).map do |_, selection|
        selection.merge(sources: sources(selection[:sources]))
      end
      overrides = @overrides.map { |item, sites| item.merge(sources: sources(sites)) }
        .sort_by { |item| item.values_at(:implementation, :scope, :user, :key, :withdrawn).map(&:to_s) }
      {dsl: 2, platform: "arch", selections: selections, overrides: overrides}
    end

    private

    def scope(user)
      user ? {scope: "user", user: user} : {scope: "system"}
    end

    def sources(sites)
      sites.map { |site| site.slice(:path, :line) }.uniq.sort_by { |site| site.values_at(:path, :line) }
    end

    def location(site)
      "#{site[:path]}:#{site[:line]}"
    end

    def reject_request(capability, sites, message)
      raise EvaluationError, "#{sources(sites).map { |site| location(site) }.join(', ')}: Arch #{capability}: #{message}"
    end

    def record(capability, user, name, implementation, reason, sites)
      key = [capability.to_s, user ? "user" : "system", user.to_s, name.to_s]
      current = @selections[key] ||= scope(user).merge(capability: capability.to_s, name: name.to_s,
        implementation: implementation, reason: reason, sources: [])
      if current[:implementation] != implementation
        reject_request(capability, current[:sources] + sites, "conflicting implementations for #{name}")
      end
      current[:sources].concat(sites)
      current[:reason] = reason if REASONS.index(reason) < REASONS.index(current[:reason])
    end

    def choose(capability, request)
      user, arguments, sites = request.values_at(:user, :arguments, :sites)
      providers = @providers.fetch(capability, [])
      explicit = providers.select { |provider| @modules.direct?(provider.id, user) }
      candidates = explicit.empty? ? providers.select(&:default) : explicit
      valid = candidates.select do |provider|
        provider.scope == (user ? :user : :system) && (arguments.keys - provider.options).empty?
      end
      if valid.empty?
        reject_request(capability, sites, "no compatible implementation for the requested scope and options")
      elsif valid.length != 1 || explicit.length > 1
        reject_request(capability, sites, "ambiguous implementations: #{candidates.map(&:id).sort.join(', ')}")
      end
      [valid.first, explicit.empty? ? (request[:dependency] ? "dependency" : "default") : "explicit"]
    end

    def resolve(capability, request, path)
      user, name, sites = request.values_at(:user, :name, :sites)
      if path.include?(capability)
        reject_request(capability, sites, "dependency cycle: #{(path + [capability]).join(' -> ')}")
      end
      provider, reason = choose(capability, request)
      if provider.exclusive
        owner, previous = @owners[[user, provider.exclusive]] ||= [provider.id, sites]
        if owner != provider.id
          reject_request(capability, previous + sites, "exclusive responsibility shared by #{owner} and #{provider.id}")
        end
      end
      if provider.single
        instance, previous = @instances[[user, capability]] ||= [name, sites]
        reject_request(capability, previous + sites, "only one instance is supported") if name != instance
      end
      record(capability, user, name, provider.id, reason, sites)
      provider.dependencies.each do |child|
        key = [user, child, name]
        next if @dependencies[key]
        resolve(child, request.merge(arguments: {}, dependency: true), path + [capability])
        @dependencies[key] = true
      end
      sites.uniq.each_with_index do |site, index|
        call = ModuleCall.new(site, request[:feature_calls], nil, nil,
          index.zero? ? request[:arguments] : {}, request[:workspace_callers], true)
        @modules.add(provider.id, user, call)
      end
    end
  end

  class Evaluation
    attr_reader :resolution

    def dsl_v2? = !@resolution.nil?

    def resolve_resource(capability, **options)
      @resolution.resource(capability, **options)
    end

    def generate_module(capability, **options)
      @resolution.generate(capability, **options)
    end
  end
end
