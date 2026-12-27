module Dotm
  class CaddySites
    def initialize(context)
      @context = context
    end

    def host(address, **site)
      raise EvaluationError, "caddy.host does not accept a block" if block_given?
      @context.use_module("network/caddy", hosts: {address => site})
    end
  end

  class Context
    UNSET = Object.new.freeze
    BOOT_KERNEL_PARAMS_MAX_BYTES = 1536

    attr_reader :params

    def initialize(evaluation, entry, feature_calls = [], user = nil, arguments = {},
      module_origin: nil, module_calls: [], dependencies: [], unit_scope: nil, workspace_callers: nil,
      secret_references: SecretPath::References.new)
      @evaluation = evaluation
      @entry = entry
      @feature_calls = feature_calls
      @default_user = user
      @user_override = nil
      @system_override = false
      @arguments = arguments
      @secret_references = secret_references
      @module_origin = module_origin
      @module_calls = module_calls
      @dependencies = dependencies.dup
      @unit_scope = unit_scope
      @workspace_callers = workspace_callers || module_calls.flat_map(&:workspace_callers).uniq
      @unit_scope_executed = false
      @include_stack = [entry.path]
      @params = {}
      @provided_params = {}
    end

    def evaluate(default_boot: false)
      evaluate_file(@entry.path)
      declare_default_account if @default_user_site
      declare_boot(["linux"], [], path: @entry.path, line: 1) if default_boot && !@boot_site

      if @unit_scope && !@unit_scope_executed
        raise EvaluationError, "#{@entry.path}:#{@unit_scope[:line]}: scope #{@unit_scope[:value].inspect} must execute once"
      end

      if @module_origin
        unless @dependencies.empty?
          line, name = @dependencies.first
          raise EvaluationError, "#{@entry.path}:#{line}: use_module #{name.inspect} must execute once"
        end
        @module_calls.each do |call|
          unknown = call.arguments.keys - @provided_params.keys
          next if unknown.empty?

          message = "#{call.site[:path]}:#{call.site[:line]}: unknown module parameter(s) for #{@module_origin[:name].inspect}: #{unknown.join(', ')}"
          if @module_origin[:name] == "builtin/network/ssh" &&
              unknown.intersect?([:identity_file, :identity_secret, :authorized_keys, :authorized_keys_files])
            message += ". Move user SSH keys to default_user, account or system/users"
          end
          raise EvaluationError, message
        end
        if @entry.builtin && @module_origin[:name] == "builtin/network/networkmanager"
          site = secret_source(path: @entry.path, line: 1, builtin: true)
          @evaluation.record_install_connections(params[:connections]) do |path|
            SecretPath.resolve_at(path, site, references: @secret_references).first
          end
        end
      else
        unknown = @arguments.keys - @provided_params.keys
        unless unknown.empty?
          message = "#{@entry.path}: unknown feature parameter(s): #{unknown.join(', ')}"
          if @entry.name == "builtin/base" && unknown.intersect?([:authorized_keys, :authorized_keys_files])
            message += ". Move authorized keys to default_user, account or system/users"
          end
          raise EvaluationError, message
        end
      end
    end

    def disks(&block)
      unless block && @entry.path.start_with?("hosts/") && source_location[:path] == @entry.path
        raise EvaluationError, "disks requires a block in the host entry"
      end

      # The disk compiler evaluates the top-level block in its own DSL scope.
      nil
    end

    def install(&block)
      unless block && @entry.path.start_with?("hosts/") && source_location[:path] == @entry.path
        raise EvaluationError, "install requires a block in the host entry"
      end

      # The installation generator evaluates the block with the disk DSL.
      nil
    end

    def boot(bootloader:, kernels: [:linux], kernel_params: [])
      site = source_location
      location = @evaluation.format_location(site)
      unless @entry.path.start_with?("hosts/") && site[:path] == @entry.path &&
          @feature_calls.empty? && !@module_origin && @user_override.nil? && !@system_override && !block_given?
        raise EvaluationError, "#{location}: boot requires a call in the host entry"
      end
      if @boot_site
        raise EvaluationError, "#{location}: boot already declared at #{@evaluation.format_location(@boot_site)}"
      end
      unless bootloader == :systemd_boot
        raise EvaluationError, "#{location}: boot bootloader: must be :systemd_boot"
      end
      supported_kernels = %i[linux linux_lts linux_zen linux_hardened]
      unless Array === kernels && !kernels.empty? && kernels.uniq == kernels &&
          kernels.all? { |kernel| supported_kernels.include?(kernel) }
        raise EvaluationError, "#{location}: boot kernels: requires an array of distinct :linux, :linux_lts, :linux_zen or :linux_hardened"
      end
      unless Array === kernel_params
        raise EvaluationError, "#{location}: boot kernel_params: requires an array of strings"
      end
      parameter_bytes = kernel_params.sum do |parameter|
        unless String === parameter && parameter.ascii_only? &&
            /\A[A-Za-z0-9][A-Za-z0-9_.-]*(?:=[A-Za-z0-9_.,:\/@%+=-]+)?\z/.match?(parameter)
          raise EvaluationError, "#{location}: boot kernel_params: invalid parameter #{parameter.inspect}"
        end
        name = parameter.split("=", 2).first
        if %w[root rootflags rootfstype ro rw initrd].include?(name)
          raise EvaluationError, "#{location}: boot kernel_params: #{name} is managed by the boot configuration"
        end
        parameter.bytesize + 1
      end
      if parameter_bytes > BOOT_KERNEL_PARAMS_MAX_BYTES
        raise EvaluationError, "#{location}: boot kernel_params exceeds #{BOOT_KERNEL_PARAMS_MAX_BYTES} bytes including separators"
      end

      @boot_site = site
      names = kernels.map { |kernel| kernel.to_s.tr("_", "-") }
      declare_boot(names, kernel_params, site)
      nil
    end

    def host_id
      @evaluation.host
    end

    def port(name, value = UNSET, default: UNSET, fixed: UNSET, reserve: UNSET, claim: UNSET, host: UNSET, shared: UNSET)
      raise EvaluationError, "port does not accept a block" if block_given?
      modes = {override: value, default: default, fixed: fixed, reserve: reserve, claim: claim, host: host}
      modes.delete_if { |_, option| UNSET.equal?(option) }
      if modes.length > 1
        raise EvaluationError, "port accepts only one of a value, default:, fixed:, reserve:, claim: or host:"
      end

      kind, selected = modes.first
      unless UNSET.equal?(shared)
        unless true.equal?(shared) || false.equal?(shared)
          raise EvaluationError, "port shared: must be true or false"
        end
        unless %i[default fixed claim].include?(kind)
          raise EvaluationError, "port shared: requires default:, fixed: or claim:"
        end
      end

      site = source_location
      case kind
      when nil, :host
        @evaluation.ports.read(name, site, host: host)
      when :override
        require_host_ports!
        @evaluation.ports.override(name, selected, site)
      else
        @evaluation.ports.register(name, kind, selected, true.equal?(shared), site)
      end
    end

    def ports(**overrides, &block)
      require_host_ports!
      PortsBlock.apply(PortsBlock.new(@evaluation), overrides, block)
    end

    def networks(&block)
      site = source_location
      location = @evaluation.format_location(site)
      if @module_origin
        raise EvaluationError, "#{location}: networks is not available inside modules"
      end
      raise EvaluationError, "#{location}: networks requires a block" unless block

      if @user_override
        STDERR.puts "warning: #{location}: networks is system-only; ignoring for_user #{@user_override.inspect} and evaluating in system scope"
      end
      @evaluation.networks.apply(
        context: self, site: site,
        secret_source: secret_source(site),
        secret_references: @secret_references,
        &block
      )
    end

    def net(name)
      raise EvaluationError, "net does not accept a block" if block_given?
      @evaluation.networks.net(name, source_location)
    end

    def target_user
      return nil if @system_override

      @user_override || @default_user
    end

    def scope(value = UNSET)
      site = source_location
      unless @unit_scope && site[:path] == @entry.path && site[:line] == @unit_scope[:line] &&
          value == @unit_scope[:value] && !@unit_scope_executed && !block_given?
        raise EvaluationError, "scope must be a top-level call in a module or feature entry"
      end
      @unit_scope_executed = true
      nil
    end

    def for_user(user, &block)
      raise EvaluationError, "for_user requires a block" unless block

      previous_user = @user_override
      previous_system = @system_override
      begin
        @user_override = validate_user(user)
        @system_override = false
        yield
      ensure
        @user_override = previous_user
        @system_override = previous_system
      end
    end

    def for_system(&block)
      raise EvaluationError, "for_system requires a block" unless block

      previous_user = @user_override
      previous_system = @system_override
      begin
        @user_override = nil
        @system_override = true
        yield
      ensure
        @user_override = previous_user
        @system_override = previous_system
      end
    end

    def output(name, value)
      raise EvaluationError, "output does not accept a block" if block_given?
      site = source_location
      unless @module_origin
        raise EvaluationError, "#{@evaluation.format_location(site)}: output is only available inside modules"
      end
      validate_output_key(name, site, "output")
      snapshot = snapshot_output(value, secret_source(site))
      @evaluation.modules.register_output(@module_origin[:user], @entry, name, snapshot, site)
      nil
    end

    def module_output(name, key, user: UNSET)
      raise EvaluationError, "module_output does not accept a block" if block_given?
      site = source_location
      validate_output_key(key, site, "module_output")
      entry = @evaluation.module_entry(name)
      analysis = @evaluation.unit_analysis(entry, "module", site, feature_calls: @feature_calls)
      unit_scope = analysis[:scope]&.fetch(:value)
      resolved_user = case unit_scope
      when :system
        unless UNSET.equal?(user) || user.nil?
          raise EvaluationError, "#{@evaluation.format_location(site)}: module_output for system module #{entry.name.inspect} cannot specify user:"
        end
        nil
      when :user
        selected = UNSET.equal?(user) ? target_user : (user.nil? ? nil : validate_user(user))
        if selected.nil?
          raise EvaluationError, "#{@evaluation.format_location(site)}: module_output for user module #{entry.name.inspect} requires a target user or explicit user:"
        end
        selected
      else
        UNSET.equal?(user) ? target_user : (user.nil? ? nil : validate_user(user))
      end
      ModuleOutputRef.new(entry, resolved_user, key, site)
    rescue EvaluationError => error
      raise EvaluationError, "#{@evaluation.format_location(site)}: #{error.message}" unless error.message.start_with?("#{@evaluation.format_location(site)}:")
      raise
    end

    def validate
      @validator ||= Validator.new(@evaluation) { @secret_references }
    end

    def json_content(object, merge: nil)
      raise EvaluationError, "json_content does not accept a block" if block_given?
      JsonContent.render(object, merge: merge)
    end

    def caddy
      raise EvaluationError, "caddy.host is available in hosts and features. Use a top-level use_module with hosts: in modules" if @module_origin

      CaddySites.new(self)
    end

    def use_module(name, **arguments)
      raise EvaluationError, "use_module does not accept a block. Pass options as keywords" if block_given?
      site = source_location
      if @module_origin
        dependency = @dependencies.index([site[:line], name]) if site[:path] == @entry.path &&
          target_user == @module_origin[:user]
        unless dependency
          raise EvaluationError, "use_module must use a fixed name in a top-level call in the module entry"
        end
        @dependencies.delete_at(dependency)
      end
      source = secret_source(site)
      snapshot = arguments.to_h { |key, value| [key, snapshot_parameter(value, source)] }
      call = ModuleCall.new(
        site, @feature_calls, @module_origin&.fetch(:name), @module_origin&.fetch(:user), snapshot,
        workspace_callers(site), false
      )
      @evaluation.modules.add(name, target_user, call, explicit_for_user: @user_override)
    end

    def use_feature(name, **arguments)
      raise EvaluationError, "use_feature does not accept a block. Pass options as keywords" if block_given?
      raise EvaluationError, "module entries cannot enable features" if @module_origin

      site = source_location
      entry = @evaluation.feature_entry(name)
      call = @evaluation.feature_call(entry.name, site)
      calls = @feature_calls + [call]
      if @feature_calls.any? { |ancestor| ancestor[:name] == entry.name }
        trace = calls.map { |item| "#{item[:name]} (#{item[:site].values_at(:path, :line).join(':')})" }
        raise EvaluationError, "feature cycle: #{trace.join(' -> ')}"
      end

      analysis = @evaluation.unit_analysis(entry, "feature", site, feature_calls: @feature_calls)
      resolved_user = @evaluation.resolve_unit_user(
        "feature", entry, analysis[:scope], target_user, site,
        explicit_for_user: @user_override, feature_calls: @feature_calls
      )
      references, arguments = @secret_references.fork(arguments, secret_source(site))
      Context.new(@evaluation, entry, calls, resolved_user, arguments,
        unit_scope: analysis[:scope], workspace_callers: workspace_callers(site), secret_references: references).evaluate
    end

    def include_file(path)
      raise EvaluationError, "include_file does not accept a block" if block_given?
      resolved = if @entry.builtin
        @evaluation.resource_path(@entry.resources, path)
      else
        @evaluation.workspace_include(path)
      end
      if @include_stack.include?(resolved)
        cycle = @include_stack.drop(@include_stack.index(resolved)) + [resolved]
        raise EvaluationError, "include_file cycle: #{cycle.join(' -> ')}"
      end

      @include_stack.push(resolved)
      begin
        evaluate_file(resolved)
      ensure
        @include_stack.pop
      end
    end

    def packages(*names)
      raise EvaluationError, "packages does not accept a block" if block_given?
      list = flatten_nonempty_strings(names, "packages")
      declare("packages", list)
    end

    def aur_packages(*names)
      raise EvaluationError, "aur_packages does not accept a block" if block_given?
      list = flatten_nonempty_strings(names, "aur_packages")
      declare("aur_packages", list)
    end

    def login_env(*services)
      raise EvaluationError, "login_env does not accept a block" if block_given?
      unless @feature_calls.empty? && !@module_origin && @user_override.nil?
        raise EvaluationError, "login_env must be declared in host scope (not inside for_user, features, or modules)"
      end
      list = flatten_nonempty_strings(services, "login_env")
      declare("login_env", list, {}, nil, nil)
    end

    def env(name, value = UNSET, scope: nil, prepend: UNSET, append: UNSET)
      raise EvaluationError, "env does not accept a block" if block_given?
      unless String === name && /\A[A-Za-z_][A-Za-z0-9_]*\z/.match?(name)
        raise EvaluationError, "invalid environment name #{name.inspect}"
      end
      resolved_scope, target_account = resolve_scope(scope, "environment #{name}")
      if UNSET.equal?(prepend) && UNSET.equal?(append)
        body, = priority_value(value)
        valid = if name == "PATH"
          Array === body && body.all? { |dir| valid_environment_directory?(dir) }
        else
          String === body && !body.match?(/[\x00\r\n]/)
        end
        raise EvaluationError, "invalid environment value for #{name}" unless valid

        attribute = {value: value}
      else
        unless name == "PATH" && UNSET.equal?(value)
          raise EvaluationError, "environment #{name}: prepend and append require PATH without a replacement"
        end
        attribute = {}
        {prepend: prepend, append: append}.each do |kind, raw_entries|
          next if UNSET.equal?(raw_entries)

          entries = Array === raw_entries ? raw_entries : [raw_entries]
          valid = entries.all? do |entry|
            directory = Modifier === entry && ["first", "last"].include?(entry.kind) ? entry.value : entry
            valid_environment_directory?(directory) || (target_account && valid_home_fragment?(directory))
          end
          raise EvaluationError, "invalid PATH #{kind} directory" unless valid

          attribute[kind] = entries
        end
      end
      declare("env", [name], attribute.merge(scope: resolved_scope), nil, target_account)
    end

    def first(value)
      raise EvaluationError, "first does not accept a block" if block_given?
      Modifier.new("first", value)
    end

    def last(value)
      raise EvaluationError, "last does not accept a block" if block_given?
      Modifier.new("last", value)
    end

    def action(name, watch:, command:, timeout: 120, scope: nil, on_install: :skip)
      raise EvaluationError, "action does not accept a block" if block_given?
      unless name.is_a?(String) && !name.empty? && !name.include?("\0")
        raise EvaluationError, "action name must be a nonempty string"
      end
      _resolved_scope, target_account = resolve_scope(scope, "action #{name.inspect}")
      paths = String === watch ? [watch] : watch
      unless paths.is_a?(Array) && !paths.empty?
        raise EvaluationError, "action watch must be a path string or nonempty array of paths"
      end
      paths.each do |path|
        validate_target_path(path, user: target_account)
        unless path.is_a?(String) && (path.start_with?("/") || path.start_with?("~/")) &&
            !path.split("/").include?("..")
          raise EvaluationError, "action watch requires absolute or home-relative paths without '..'"
        end
      end
      unless command.is_a?(Array) && !command.empty? && command.first.is_a?(String) &&
          !command.first.empty? && command.all? { |arg| arg.is_a?(String) && !arg.include?("\0") }
        raise EvaluationError, "action command must be a nonempty array of strings"
      end
      unless timeout.is_a?(Integer) && timeout.between?(1, (1 << 63) - 1)
        raise EvaluationError, "action timeout must be a positive number of seconds"
      end
      unless %i[run skip].include?(on_install)
        raise EvaluationError, "action on_install must be :run or :skip"
      end
      attributes = {watch: paths, command: command, timeout: timeout}
      attributes[:on_install] = on_install.to_s if on_install == :run
      declare("action", [name], attributes, nil, target_account)
    end

    def secret(path, format: :raw)
      raise EvaluationError, "secret does not accept a block" if block_given?
      unless [:raw, :json_string, :toml_string, :url_userinfo, :nm_psk, :ppp_word].include?(format)
        raise EvaluationError, "secret #{path.inspect}: format must be :raw, :json_string, :toml_string, :url_userinfo, :nm_psk or :ppp_word"
      end
      secret_at(path, format, source_location)
    end

    def concat(*values)
      raise EvaluationError, "concat does not accept a block" if block_given?
      result = TemplateOutput.new
      values.each { |value| result.append_expression(value) }
      if result.parts.any? { |part| Hash === part }
        Parts.new(result.parts)
      else
        result.parts.join
      end
    end

    # For dependencies the Ruby runtime cannot trace.
    def disable_cache!
      raise EvaluationError, "disable_cache! does not accept a block" if block_given?
      @evaluation.mark_non_reusable!
    end

    def file(path, source: UNSET, content: UNSET, mode: UNSET, owner: UNSET, group: UNSET, validate: UNSET, backup: UNSET)
      raise EvaluationError, "file does not accept a block" if block_given?
      declare_file(path, source: source, content: content, mode: mode, owner: owner, group: group,
        validate: validate, backup: backup)
    end

    def package_config(path, package:, service: nil, source: UNSET, content: UNSET, validate: UNSET, backup: UNSET)
      raise EvaluationError, "package_config does not accept a block" if block_given?
      unless @entry.builtin && source_location[:builtin]
        raise EvaluationError, "package_config is only available in built-in modules and features"
      end
      unless target_user.nil?
        raise EvaluationError, "package_config requires system scope"
      end
      unless String === path && path.valid_encoding? && path.encoding.ascii_compatible? &&
          path.start_with?("/") && path.split("/").any? { |part| !part.empty? && part != "." }
        raise EvaluationError, "package_config requires an absolute file path"
      end
      unless nil.equal?(package) || (String === package && package.ascii_only? &&
          /\A[A-Za-z0-9@_+][A-Za-z0-9@._+-]*\z/.match?(package))
        raise EvaluationError, "package_config package: requires a literal Arch package name or nil"
      end
      unless nil.equal?(service)
        services = Array === service ? service : [service]
        unless !services.empty? && services.uniq == services && services.all? { |name|
          String === name && name.ascii_only? && systemd_unit_suffix(name) == "service" && !name.end_with?("@.service")
        }
          raise EvaluationError, "package_config service: requires a concrete .service name, a nonempty array of distinct names, or nil"
        end
        service = services.sort if Array === service
      end

      declare_file(path, source: source, content: content, validate: validate, backup: backup,
        attributes: {package_config: {package: package, service: service}})
    end

    def directory(path, source: UNSET, mode: UNSET, file_mode: UNSET, owner: UNSET, group: UNSET, exclude: UNSET, metadata: UNSET)
      raise EvaluationError, "directory does not accept a block" if block_given?
      validate_target_path(path)
      unless metadata.equal?(UNSET)
        raise EvaluationError, "legacy directory metadata #{metadata.inspect}; migrate permissions to Ruby and empty directories to .keep"
      end
      attributes = {}
      attributes[:mode] = validate_mode_attribute(mode, "directory mode") unless UNSET.equal?(mode)
      attributes[:owner] = validate_identity_attribute(owner, "directory owner") unless UNSET.equal?(owner)
      attributes[:group] = validate_identity_attribute(group, "directory group") unless UNSET.equal?(group)
      if source.equal?(UNSET)
        raise EvaluationError, "directory file_mode requires source" unless file_mode.equal?(UNSET)
        raise EvaluationError, "directory exclude requires source" unless exclude.equal?(UNSET)
        return declare("directory", [path], attributes)
      end
      unless file_mode.equal?(UNSET)
        attributes[:file_mode] = validate_mode_attribute(file_mode, "directory file_mode")
      end
      resource, priority = priority_value(source)
      resource = @evaluation.resource_path(source_directory, resource)
      unless exclude.equal?(UNSET)
        exclude = [exclude] if String === exclude
        unless Array === exclude && exclude.all? { |pattern| String === pattern }
          raise EvaluationError, "directory exclude must be a string or an array of strings"
        end
        attributes[:exclude] = exclude
      end
      declare("directory_tree", [path, resource, priority, @entry.builtin], attributes)
    end

    def symlink(path, to:, owner: UNSET, group: UNSET, validate: UNSET)
      raise EvaluationError, "symlink does not accept a block" if block_given?
      validate_target_path(path)
      target_value, = priority_value(to)
      unless String === target_value && !target_value.empty? && !target_value.include?("\0")
        raise EvaluationError, "symlink to must be a nonempty path string"
      end
      attributes = {to: to}
      attributes[:owner] = validate_identity_attribute(owner, "symlink owner") unless UNSET.equal?(owner)
      attributes[:group] = validate_identity_attribute(group, "symlink group") unless UNSET.equal?(group)
      attributes[:validate] = validate_command_attribute(validate, "symlink validate") unless UNSET.equal?(validate)
      declare("symlink", [path], attributes)
    end

    def resource_text(name)
      raise EvaluationError, "resource_text does not accept a block" if block_given?
      path = @evaluation.resource_path(source_directory, name)
      bytes = @evaluation.read_resource(path, builtin_resources: (@entry.resources if @entry.builtin))
      decode_resource_text(bytes, path, "resource_text")
    end

    def workspace_resource_text(name)
      raise EvaluationError, "workspace_resource_text does not accept a block" if block_given?
      path = @evaluation.workspace_path(name, operation: "workspace_resource_text")
      decode_resource_text(@evaluation.read_workspace_resource(path), path, "workspace_resource_text")
    end

    def workspace_resource_bytes(name)
      raise EvaluationError, "workspace_resource_bytes does not accept a block" if block_given?
      operation = "workspace_resource_bytes"
      path = @evaluation.workspace_path(name, operation: operation)
      @evaluation.read_workspace_resource(path, operation: operation)
    end

    def template(name, **locals)
      raise EvaluationError, "template does not accept a block" if block_given?
      path = @evaluation.resource_path(source_directory, name)
      erb = TemplateERB.new(@evaluation.read_code(path, builtin_resources: (@entry.resources if @entry.builtin)).dup.force_encoding(Encoding::UTF_8))
      erb.filename = path
      previous_references = @secret_references
      references, locals = previous_references.fork(locals, secret_source(source_location), inherit: true)
      context = TemplateContext.new(self, locals)
      template_binding = ::Kernel.instance_method(:instance_variable_get).bind_call(context, :@template_binding)
      @secret_references = references
      begin
        output = erb.result(template_binding).parts
      ensure
        @secret_references = previous_references
      end
      if output.any? { |part| Hash === part }
        SensitiveTemplate.new(path, output)
      else
        Template.new(path, output.join)
      end
    end

    def default(value)
      raise EvaluationError, "default does not accept a block" if block_given?
      Modifier.new("default", value)
    end

    def force(value)
      raise EvaluationError, "force does not accept a block" if block_given?
      Modifier.new("force", value)
    end

    private

    def secret_at(path, format, site)
      relative, origin = SecretPath.resolve_at(path, secret_source(site), references: @secret_references)
      part = {kind: "secret", item: {name: relative.freeze}, source: origin.slice(:path, :line, :builtin)}
      part[:format] = format.to_s unless format == :raw
      Secret.new([part])
    end

    def declare_file(path, source:, content:, validate:, backup:, mode: UNSET, owner: UNSET, group: UNSET, attributes: {})
      if !source.equal?(UNSET) && !content.equal?(UNSET)
        raise EvaluationError, "file accepts only one of source and content"
      end

      validate_target_path(path)
      attributes[:mode] = validate_mode_attribute(mode, "file mode") unless UNSET.equal?(mode)
      attributes[:owner] = validate_identity_attribute(owner, "file owner") unless UNSET.equal?(owner)
      attributes[:group] = validate_identity_attribute(group, "file group") unless UNSET.equal?(group)
      attributes[:validate] = validate_command_attribute(validate, "file validate") unless UNSET.equal?(validate)
      unless UNSET.equal?(backup)
        style, = priority_value(backup)
        unless nil.equal?(style) || :hidden.equal?(style)
          raise EvaluationError, "file backup must be :hidden or nil"
        end
        attributes[:backup] = backup
      end
      body = if !source.equal?(UNSET)
        resource, priority = priority_value(source)
        resource = @evaluation.resource_path(source_directory, resource)
        file_content(@evaluation.source_bytes(resource, builtin_resources: (@entry.resources if @entry.builtin)), {kind: "source", path: resource}, priority)
      elsif !content.equal?(UNSET)
        value, priority = priority_value(content)
        if nil.equal?(value)
          raise EvaluationError, 'file content cannot be nil. Omit content to inherit it or pass "" to write an empty file'
        end
        render_file_content(value, priority)
      end
      declare("file", [path], attributes, body)
    end

    def render_file_content(value, priority)
      if OpaqueContent === value
        origin = SensitiveTemplate === value ? {kind: "template", path: value.dotm_path} : {kind: "literal"}
        fragments = value.dotm_parts.map do |part|
          if String === part
            {kind: "literal", bytes: [part].pack("m0")}
          else
            part
          end
        end
        {fragments: fragments, origin: origin, priority: priority}
      elsif value.is_a?(Template)
        file_content(value, {kind: "template", path: value.path}, priority)
      else
        file_content(value.to_s, {kind: "literal"}, priority)
      end
    end

    def decode_resource_text(bytes, path, operation)
      text = bytes.dup.force_encoding(Encoding::UTF_8)
      raise EvaluationError, "#{operation} requires valid UTF-8: #{path}" unless text.valid_encoding?

      text
    end

    def require_host_ports!
      unless @feature_calls.empty? && !@module_origin
        raise EvaluationError, "port overrides are only available in host entries and ports.rb"
      end
    end

    def resolve_scope(scope, label)
      resolved = scope.nil? ? (target_user ? :user : :system) : scope
      unless resolved == :system || (resolved == :user && target_user)
        raise EvaluationError, "#{label} requires :system or :user with a target account"
      end
      [resolved, resolved == :user ? target_user : nil]
    end

    def flatten_nonempty_strings(values, label)
      list = values.flatten
      if list.empty? || !list.all? { |item| String === item && !item.empty? && !item.include?("\0") }
        raise EvaluationError, "#{label} requires one or more nonempty strings"
      end
      list
    end

    def validate_mode_attribute(value, label)
      mode, = priority_value(value)
      unless Integer === mode && (0..0o7777).cover?(mode)
        raise EvaluationError, "#{label} must be an integer between 0 and 0o7777"
      end
      value
    end

    def validate_identity_attribute(value, label)
      identity, = priority_value(value)
      valid = (String === identity && !identity.empty? && !identity.include?("\0")) ||
        (Integer === identity && identity.between?(0, 0xffff_fffe))
      unless valid
        raise EvaluationError, "#{label} must be a nonempty string or nonnegative integer below 4294967295"
      end
      value
    end

    def validate_command_attribute(value, label)
      command, = priority_value(value)
      return value if nil.equal?(command)

      unless Array === command && !command.empty? &&
          command.all? { |item| String === item && !item.include?("\0") } &&
          command.first.start_with?("/") && !command.first.match?(/[[:cntrl:]]/) &&
          command.include?("%s")
        raise EvaluationError, "#{label} must be nil or a nonempty command array starting with an absolute path and containing \"%s\""
      end
      value
    end

    def validate_output_key(name, site, label)
      unless Symbol === name && name.name.match?(/\A[a-z][a-z0-9_]{0,63}\z/)
        raise EvaluationError, "#{@evaluation.format_location(site)}: #{label} name must be a lowercase symbol matching /[a-z][a-z0-9_]*/ (1..64 chars)"
      end
    end

    def snapshot_output(value, site, ancestors = [])
      case value
      when String then SecretPath.copy(value, site, references: @secret_references).freeze
      when Symbol, Integer, NilClass, TrueClass, FalseClass then value
      when Float
        unless value.finite?
          raise EvaluationError, "#{@evaluation.format_location(site)}: output values require finite numbers"
        end
        value
      when Array, Hash
        if ancestors.include?(value.__id__)
          raise EvaluationError, "#{@evaluation.format_location(site)}: output values cannot contain circular values"
        end

        nested = ancestors + [value.__id__]
        if Array === value
          value.map { |item| snapshot_output(item, site, nested) }.freeze
        else
          pairs = value.map { |key, item| [snapshot_output(key, site, nested), snapshot_output(item, site, nested)] }
          pairs.sort_by { |key, _| [key.class.name, key.inspect] }.to_h.freeze
        end
      when ModuleOutputRef
        raise EvaluationError, "#{@evaluation.format_location(site)}: output cannot re-export #{value.label}"
      when OpaqueContent
        raise EvaluationError, "#{@evaluation.format_location(site)}: output cannot contain opaque secret content"
      when Modifier
        raise EvaluationError, "#{@evaluation.format_location(site)}: output cannot contain priority modifiers"
      else
        raise EvaluationError, "#{@evaluation.format_location(site)}: output values require ordinary Ruby values (strings, symbols, numbers, booleans, arrays, maps or nil)"
      end
    end

    def snapshot_parameter(value, site, ancestors = [], allow_output_ref: true)
      case value
      when String then SecretPath.copy(value, site, references: @secret_references)
      when Symbol, Numeric, NilClass, TrueClass, FalseClass then value
      when ModuleOutputRef
        unless allow_output_ref
          raise EvaluationError, "module_output cannot be used as a Hash key"
        end
        value
      when Array, Hash
        if ancestors.include?(value.__id__)
          raise EvaluationError, "module parameters cannot contain circular values"
        end

        nested = ancestors + [value.__id__]
        if Array === value
          value.map { |item| snapshot_parameter(item, site, nested, allow_output_ref: allow_output_ref) }
        else
          pairs = value.map do |key, item|
            key_copy = snapshot_parameter(key, site, nested, allow_output_ref: false)
            # Hash would otherwise intern the mutable String key and drop its provenance.
            key_copy.freeze if String === key_copy && key_copy.instance_of?(String)
            [key_copy, snapshot_parameter(item, site, nested, allow_output_ref: allow_output_ref)]
          end
          pairs.sort_by { |key, _| [key.class.name, key.inspect] }.to_h
        end
      else
        raise EvaluationError, "module parameters require ordinary Ruby values (strings, symbols, numbers, booleans, arrays, maps or nil)"
      end
    end

    def wrap_priority(value, priority)
      priority == "normal" ? value : Modifier.new(priority, value)
    end

    def evaluate_file(path)
      code = @evaluation.read_code(path, builtin_resources: (@entry.resources if @entry.builtin)).dup.force_encoding(Encoding::UTF_8)
      instance_eval(code, path, 1)
    end

    def validate_user(user)
      unless user.is_a?(String) && !user.empty? && !user.include?("\0")
        raise EvaluationError, "target user must be a nonempty string"
      end
      user.dup.freeze
    end

    def validate_target_path(path, user: target_user)
      value, = priority_value(path)
      unless String === value && !value.empty? && !value.include?("\0")
        raise EvaluationError, "target path must be a nonempty path string"
      end
      unless (value == "~" || value.start_with?("/", "~/")) && !value.split("/").include?("..")
        raise EvaluationError, "target path must be absolute or home-relative without '..'"
      end
      if value.start_with?("~") && user.nil?
        raise EvaluationError, "target path #{value.inspect} requires a target user"
      end
    end

    def valid_home_fragment?(value)
      String === value && value.start_with?("~/") && !value.match?(/[:\x00\r\n]/) &&
        value.split("/", -1).none? { |part| ["", ".", ".."].include?(part) }
    end

    def valid_environment_directory?(value)
      String === value && value.start_with?("/") && !value.match?(/[:\x00\r\n]/)
    end

    def priority_value(value)
      return [value, "normal"] unless Modifier === value

      unless ["default", "force"].include?(value.kind) && !(Modifier === value.value)
        raise EvaluationError, "expected one default or force priority"
      end
      [value.value, value.kind]
    end

    def file_content(bytes, origin, priority)
      {bytes: [bytes].pack("m0"), origin: origin, priority: priority}
    end

    def source_location
      @evaluation.source_location(builtin_resources: (@entry.resources if @entry.builtin))
    end

    def workspace_callers(site)
      site[:builtin] ? @workspace_callers : [site]
    end

    def secret_source(site)
      site[:builtin] ? site.merge(workspace_callers: @workspace_callers) : site
    end

    def source_directory
      path = source_location[:path]
      return @entry.resources if path == @entry.path
      if @entry.builtin
        return @entry.resources unless path.end_with?(".rb")
        return File.dirname(path)
      end

      return @entry.resources unless path.end_with?(".rb") && !path.start_with?("/")
      return path.delete_suffix(".rb") if %r{\A(?:hosts|features|modules)/[^/]+\.rb\z}.match?(path)

      File.dirname(path)
    end

    def declare_boot(kernels, kernel_params, site)
      declare("boot", [], {bootloader: "systemd_boot", kernels: kernels, kernel_params: kernel_params},
        nil, nil, site)
      declare("packages", ["systemd", "mkinitcpio", *kernels], {}, nil, nil, site)
    end

    def declare(kind, arguments, attributes = {}, content = nil, target_account = target_user, site = source_location)
      @evaluation.declare({
        kind: kind,
        arguments: encode(arguments),
        attributes: encode(attributes),
        target_user: target_account,
        source: site,
        feature_calls: @feature_calls,
        module_origin: @module_origin,
        content: content
      })
    end

    def encode(value)
      case value
      when ModuleOutputRef then raise EvaluationError, "#{value.label} can only be passed as a module parameter"
      when OpaqueContent then raise EvaluationError, "opaque secret content belongs in ERB, content: or concat"
      when Modifier then {"$dotm" => value.kind, "value" => encode(value.value)}
      when Array then value.map { |item| encode(item) }
      when Hash then value.transform_values { |item| encode(item) }
      when String then value.dup
      else value
      end
    end
  end
end
