module Dotm
  class Evaluation
    attr_accessor :default_user
    ACCOUNT_SUDO_PRIORITIES = %w[inferred default normal force explicit_default_user].freeze
    KERNEL_INPUT = %i[` exec fork load open rand require require_relative spawn syscall system test].freeze
    IO_INPUT = %i[each each_byte each_char each_codepoint each_line eof eof? getbyte getc gets pread
      read read_nonblock readbyte readchar readline readlines readpartial sysread].freeze
    INPUT_METHODS = {
      Kernel => KERNEL_INPUT,
      Kernel.singleton_class => KERNEL_INPUT,
      Time.singleton_class => %i[now],
      Time => %i[initialize],
      Random.singleton_class => %i[rand bytes new_seed urandom],
      Random::Formatter => %i[random_number],
      IO => IO_INPUT
    }.freeze
    INPUT_CLASSES = [IO.singleton_class, File, File.singleton_class, FileTest, FileTest.singleton_class,
      File::Stat, File::Stat.singleton_class, Dir, Dir.singleton_class, Process.singleton_class].freeze

    attr_reader :host, :workspace, :modules, :ports, :networks

    def initialize(host, entry_path, missing_entry_path, mode, builtin_root, feature = nil, user = nil, host_dsl = nil)
      @host = host
      @entry = Entry.new(entry_path, feature ? "features/#{feature}" : "hosts/#{host}", feature || host, false)
      @initial_user = user
      @initial_calls = feature ? [{name: feature, site: {path: entry_path, line: 1}, order: 0}] : []
      @active_features = {}
      @workspace_includes = {}
      @unit_entries = {}
      @unit_analyses = {}
      @builtin_root = File.realpath(builtin_root) unless builtin_root.empty?
      @builtin_index = @builtin_root ? JSON.parse(File.binread(File.join(@builtin_root, "index.json"))) : {}
      @builtin_definitions = {}
      @modules = Modules.new(self)
      # Standalone import has a feature entry, so only its host can supply the version.
      @resolution = Resolution.new(@modules) if feature && host_dsl == "2"
      @ports = PortRegistry.new(self)
      @networks = Networks::Registry.new(self)
      @inspect_imports = mode == "import"
      @compile_disks = mode == "build"
      @install_connections = {} if mode == "install"
      @install_rust = [] if mode == "install"
      @workspace = Dir.pwd
      @declarations = []
      @account_sudo = Hash.new { |hash, user| hash[user] = [] }
      @account_ssh = Hash.new { |hash, user| hash[user] = {identity: [], authorization: []} }
      @required_account_authorized_keys = {}
      @file_bytes = {}
      @read_files = {}
      @ruby_files = {}
      @resource_reads = {}
      @workspace_resource_reads = {}
      @missing_paths = {missing_entry_path => true}
      @next_order = @initial_calls.length
    end

    def run
      port_entries = nil
      reusable = track_external_inputs do
        if present?("ports.rb")
          source = read_code("ports.rb").dup.force_encoding(Encoding::UTF_8)
          PortsCatalog.new(self).instance_eval(source, "ports.rb", 1)
        end
        ports.close_catalog!
        if @initial_calls.empty?
          source = read_code(@entry.path).dup.force_encoding(Encoding::UTF_8)
          @resolution = Resolution.new(modules) if DotmDsl.version(source, @entry.path) == 2
          precollect_ports
          disks = disks_declaration if @compile_disks
          Context.new(self, @entry, @initial_calls, @initial_user).evaluate(default_boot: !@install_connections.nil?)
        else
          analysis = unit_analysis(@entry, "feature")
          resolved_user = resolve_unit_user(
            "feature", @entry, analysis[:scope], @initial_user, @initial_calls.first[:site]
          )
          Context.new(self, @entry, @initial_calls, resolved_user, {}, unit_scope: analysis[:scope]).evaluate
        end
        networks.resolve!
        networks.validate!
        networks.compile!
        @resolution&.compile!
        modules.evaluate
        validate_task_conflicts! if dsl_v2?
        declare_account_sudo
        declare_account_ssh
        declare(disks) if disks
        port_entries = ports.finalize!(check_conflicts: !@inspect_imports)
      end
      report = @resolution&.report
      topology = networks.snapshot
      if topology && report
        generated = topology.fetch(:generated_modules).map { |entry| entry.fetch(:module) }
        topology[:overrides] = report[:overrides].select { |item| generated.include?(item[:implementation]) }
      end
      {
        host: host,
        resolution: report,
        default_user: default_user,
        declarations: @declarations,
        ports: port_entries,
        networks: topology,
        active_features: @active_features.keys,
        workspace_module_entries: @inspect_imports ? @unit_entries.values.filter_map { |entry|
          entry.path if entry.path.start_with?("modules/")
        } : [],
        workspace_includes: @workspace_includes.keys,
        install_connections: @install_connections,
        install_rust: @install_rust,
        inputs: {ruby_files: @ruby_files.keys.sort, resource_reads: @resource_reads.keys.sort,
          workspace_resource_reads: @workspace_resource_reads.keys.sort,
          read_files: @read_files.sort.to_h, missing_paths: @missing_paths.keys.sort,
          builtin_definitions: @builtin_definitions, reusable: reusable}
      }
    end

    def disks_declaration
      path = "hosts/#{host}/disks.rb"
      independent = path if present?(path)
      source = read_code(@entry.path).dup.force_encoding(Encoding::UTF_8)
      files = DotmDisk::Files.new(evaluation: self)
      layout, config = DotmDisk.declared_layout(host, files, @entry.path, source, independent,
        dsl_version: dsl_v2? ? 2 : 1)
      return unless config

      if dsl_v2?
        resolve_resource(:disks, name: :disks, site: config.fetch(:source))
        layout.fetch(:snapshots).each do |snapshot|
          resolve_resource(:snapshots, name: snapshot.fetch(:name), site: config.fetch(:source))
        end
      end
      {kind: "disks", arguments: [], attributes: {disks: config.fetch(:disks)},
        target_user: nil, source: config.fetch(:source), feature_calls: []}
    end

    def record_install_rust(config, user)
      @install_rust << config.merge(account: user || "root") if @install_rust
    end

    def record_install_connections(connections)
      return unless @install_connections

      # The installer records autoconnect as target policy. LiveCD connection
      # attempts use the topology, address and secret-reference fields.
      fields = %w[type interface ssid security psk_secret hidden autoconnect autoconnect_priority ipv4 ipv6 ports mode stp parent vlan_id]
      connections.each do |name, connection|
        next if connection.nil?

        selected = connection.transform_keys(&:to_s).slice(*fields)
        if selected.key?("psk_secret")
          selected["psk_secret"] = yield selected["psk_secret"]
        end
        @install_connections[name.to_s] = selected
      end
    end

    def without_external_input_tracking
      previous = @external_input_tracking_suspended
      @external_input_tracking_suspended = true
      yield
    ensure
      @external_input_tracking_suspended = previous
    end

    def mark_non_reusable!
      @reusable = false
    end

    def host_default_user_site?(site)
      site[:path] == @entry.path && @default_user_lines&.include?(site[:line])
    end

    def feature_entry(request, activate: true)
      explicit = String === request && request.start_with?("builtin/")
      workspace_only = String === request && request.start_with?("@/")
      name = explicit ? request.delete_prefix("builtin/") : request
      name = request.delete_prefix("@/") if workspace_only
      unless String === name && !name.empty? && !name.include?("/") &&
          !name.include?("\0") && ![".", ".."].include?(name)
        raise EvaluationError, "invalid feature name: #{request.inspect}"
      end

      key = ["features", request.dup.freeze]
      entry = (@port_scan_entries || @unit_entries)[key] ||= begin
        resources = "features/#{name}"
        candidates = entry_paths(resources, "feature")
        local = workspace_entry(name, resources, "feature", candidates) unless explicit
        if workspace_only && !local
          raise EvaluationError, "no workspace feature #{request.inspect}; checked #{candidates.join(' and ')}"
        end
        local || builtin_entry(name, resources, "feature", explicit ? request : name,
          workspace_paths: explicit ? [] : candidates)
      end
      @active_features[entry.name] = true if activate
      entry
    end

    def module_entry(request)
      local = String === request && request.start_with?("@/")
      name = local ? request.delete_prefix("@/") : request
      segments = name.split("/", -1) if String === name
      unless segments && !segments.empty? && !name.start_with?("@") &&
          segments.first != "builtin" && !name.include?("\0") &&
          segments.none? { |segment| ["", ".", ".."].include?(segment) }
        raise EvaluationError, "invalid module name: #{request.inspect}"
      end

      key = ["modules", request.dup.freeze]
      (@port_scan_entries || @unit_entries)[key] ||= begin
        resources = "modules/#{name}"
        candidates = entry_paths(resources, "module")
        if local
          prefix = "modules"
          segments[0...-1].each do |segment|
            prefix = "#{prefix}/#{segment}"
            parent = entry_paths(prefix, "module").find { |path| present?(path) }
            if parent
              raise EvaluationError, "module #{request.inspect} is inside the module at #{parent}"
            end
          end
          workspace_entry(name, resources, "module", candidates) ||
            raise(EvaluationError, "no workspace module #{request.inspect}; checked #{candidates.join(' and ')}")
        else
          builtin_entry(name, resources, "module", request)
        end
      end
    end

    def entry_paths(resources, kind)
      ["#{resources}.rb", "#{resources}/#{kind}.rb"]
    end

    def workspace_entry(name, resources, kind, candidates)
      present = candidates.select { |path| present?(path) }
      if present.size == 2
        raise EvaluationError, "two entries for #{kind} #{name.inspect}: #{candidates.join(' and ')}"
      end
      Entry.new(present.first, resources, name.dup.freeze, false) unless present.empty?
    end

    def builtin_entry(name, resources, kind, request, workspace_paths: [])
      entry = "builtin/#{resources}/#{kind}.rb"
      digest = @builtin_index[entry]
      @builtin_definitions[entry] = digest if digest || !@port_scan_entries
      if digest
        return Entry.new(entry, "builtin/#{resources}", "builtin/#{name}".freeze, true)
      end
      checked = [*workspace_paths, entry]
      label = kind == "module" ? "built-in module" : kind
      raise EvaluationError, "no #{label} #{request.inspect}; checked #{checked.join(' and ')}"
    end

    def builtin_location?(path)
      @builtin_root && path.start_with?("#{@builtin_root}/")
    end

    def logical_path(path)
      return path.delete_prefix("#{@builtin_root}/") if builtin_location?(path)
      return File.absolute_path(path, @workspace).delete_prefix("#{@workspace}/") if path.end_with?(".rb")

      path
    end

    def logical_message(message)
      @builtin_root ? message.gsub("#{@builtin_root}/", "") : message
    end

    def physical_path(path, builtin)
      File.join(builtin ? @builtin_root : @workspace, path)
    end

    def present?(path)
      return true if @file_bytes.key?([false, path])
      return false if @missing_paths.key?(path)

      File.lstat(File.join(@workspace, path))
      true
    rescue Errno::ENOENT, Errno::ENOTDIR
      @missing_paths[path] = true unless @port_scan_entries
      false
    rescue SystemCallError => error
      raise EvaluationError, "cannot check #{path}: #{error.message}"
    end

    def read_resource(path, builtin_resources: nil)
      @resource_reads[path] = true unless builtin_resources
      read(path, builtin_resources: builtin_resources)
    end

    def read_workspace_resource(path, operation: "workspace_resource_text")
      unless File.realpath(physical_path(path, false)).start_with?(File.join(@workspace, ""))
        raise EvaluationError, "#{operation} path leaves workspace: #{path.inspect}"
      end

      track_workspace_containment(path)
      read_resource(path)
    rescue SystemCallError => error
      raise EvaluationError, "cannot read #{path}: #{logical_message(error.message)}"
    end

    def track_workspace_containment(path)
      @workspace_resource_reads[path] = true
    end

    def read_code(path, builtin_resources: nil)
      @ruby_files[path] = true unless builtin_resources
      read(path, builtin_resources: builtin_resources)
    end

    def read(path, builtin_resources: nil)
      builtin = !builtin_resources.nil?
      @file_bytes.fetch([builtin, path]) do
        absolute = physical_path(path, builtin)
        if builtin
          # A direct read through a link must stay inside the definition whose
          # digest is tracked. Recursive sources keep the link text instead.
          definition = physical_path(builtin_resources, true)
          unless File.realpath(absolute).start_with?("#{definition}/")
            raise EvaluationError, "input link leaves #{logical_path(definition)}: #{path}"
          end
        else
          reject_runtime_path(path)
          reject_runtime_path(File.realpath(absolute).delete_prefix("#{@workspace}/"))
        end
        raise EvaluationError, "not a regular input file: #{path}" unless File.stat(absolute).file?

        bytes = File.binread(absolute).freeze
        @read_files[path] = Digest::SHA256.hexdigest(bytes) unless builtin
        @file_bytes[[builtin, path]] = bytes
      rescue SystemCallError => error
        raise EvaluationError, "cannot read #{path}: #{logical_message(error.message)}"
      end
    end

    def source_bytes(path, builtin_resources:)
      @inspect_imports ? "".b : read(path, builtin_resources: builtin_resources)
    end

    def resource_path(resources, name)
      unless name.is_a?(String) && !name.empty? && !name.start_with?("/") && !name.include?("\0")
        raise EvaluationError, "resource path must be relative to #{resources}: #{name.inspect}"
      end

      directory = File.absolute_path(resources, @workspace)
      absolute = File.absolute_path(name, directory)
      unless absolute.start_with?("#{directory}/")
        raise EvaluationError, "resource path leaves #{resources}: #{name.inspect}"
      end

      relative = absolute.delete_prefix("#{@workspace}/")
      reject_runtime_path(relative)
      relative
    end

    def workspace_include(name)
      path = workspace_path(name)
      @workspace_includes[path] = true if @inspect_imports
      path
    end

    def workspace_path(name, operation: "include_file")
      unless name.is_a?(String) && !name.empty? && !name.start_with?("/") && !name.include?("\0")
        raise EvaluationError, "#{operation} path must be relative to the workspace: #{name.inspect}"
      end

      absolute = File.absolute_path(name, @workspace)
      prefix = File.join(@workspace, "")
      unless absolute.start_with?(prefix) && absolute != @workspace
        raise EvaluationError, "#{operation} path leaves workspace: #{name.inspect}"
      end

      relative = absolute.delete_prefix(prefix)
      reject_runtime_path(relative)
      relative
    end

    def reject_runtime_path(path)
      if path == ".current" || path.start_with?(".current/")
        raise EvaluationError, "workspace path is reserved for local runtime files: #{path.inspect}"
      end
    end

    def feature_call(name, site)
      order = @next_order
      @next_order += 1
      {name: name.dup.freeze, site: site, order: order}
    end

    def declare(declaration)
      @declarations << declaration
    end

    def record_account_sudo(user, value, priority, site, feature_calls, module_origin)
      return if user == "root"

      @account_sudo[user] << {value: value, priority: priority, source: site,
        feature_calls: feature_calls, module_origin: module_origin}
    end

    def record_account_ssh(user, options, site, feature_calls, module_origin)
      options.each do |kind, option|
        @account_ssh[user][kind] << option.merge(source: site, feature_calls: feature_calls, module_origin: module_origin)
      end
    end

    def require_account_authorized_keys(user, site, feature_calls)
      @required_account_authorized_keys[user] = [site, feature_calls]
    end

    def format_location(site)
      "#{site[:path]}:#{site[:line]}"
    end

    def source_location(builtin_resources: nil)
      location = caller_locations.find { |frame| frame.path != __FILE__ }
      site = {path: logical_path(location.path), line: location.lineno}
      site[:builtin] = true if builtin_resources && site[:path].start_with?("#{builtin_resources}/")
      site
    end

    def unit_analysis(entry, kind, site = nil, feature_calls: [])
      key = [entry.builtin, entry.path]
      @unit_analyses[key] ||= analyze_unit(entry, kind)
    rescue EvaluationError, SyntaxError => error
      raise unless site

      message = "#{format_location(site)}: #{error.message}"
      sites = feature_calls.map { |feature| "  called at #{format_location(feature[:site])}" }
      raise EvaluationError, ([message] + sites).join("\n")
    end

    def resolve_unit_user(kind, entry, unit_scope, user, site, explicit_for_user: nil, feature_calls: [])
      return user if unit_scope.nil?

      case unit_scope[:value]
      when :system
        if explicit_for_user
          STDERR.puts "warning: #{format_location(site)}: #{kind} #{entry.name.inspect} declares scope :system (at #{entry.path}:#{unit_scope[:line]}); ignoring for_user #{explicit_for_user.inspect} and evaluating in system scope"
        end
        nil
      when :user
        if user.nil?
          message = "#{format_location(site)}: #{kind} #{entry.name.inspect} requires a target user (declared scope :user at #{entry.path}:#{unit_scope[:line]})"
          sites = feature_calls.map { |feature| "  called at #{format_location(feature[:site])}" }
          raise EvaluationError, ([message] + sites).join("\n")
        end
        user
      else
        raise EvaluationError, "invalid unit scope #{unit_scope[:value].inspect}"
      end
    end

    private

    def declare_account_ssh
      (@account_ssh.keys | @required_account_authorized_keys.keys).sort.each do |user|
        ssh = @account_ssh[user]
        identity = select_account_ssh(user, "identity_secret", ssh.fetch(:identity))
        authorization = select_account_ssh(user, "authorized_keys", ssh.fetch(:authorization))
        if (requirement = @required_account_authorized_keys[user]) && (!authorization || authorization[:content][:bytes].empty?)
          site, calls = requirement
          trace = calls.map { |call| "  called at #{format_location(call[:site])}" }
          raise EvaluationError, (["#{format_location(site)}: base feature requires nonempty authorized_keys or authorized_keys_files for #{user.inspect}"] + trace).join("\n")
        end

        files = [identity, authorization].compact
        next if files.empty?

        origin = files.first.slice(:source, :feature_calls, :module_origin)
        declare(origin.merge(kind: "directory", arguments: ["~/.ssh"], target_user: user, attributes: {mode: 0o700}))
        files.each do |entry|
          origin = entry.slice(:source, :feature_calls, :module_origin)
          declare(origin.merge(kind: "file", arguments: [entry[:path]], target_user: user, attributes: {mode: 0o600},
            content: entry[:content]))
        end
      end
    end

    def select_account_ssh(user, label, entries)
      return if entries.empty?

      ranked = entries.group_by do |entry|
        priority = %w[default normal force].index(entry[:priority])
        # Forced settings must agree even when declared at different levels.
        level = if entry[:priority] == "force" || entry[:module_origin]
          0
        elsif entry[:feature_calls].empty?
          2
        else
          1
        end
        [priority, level]
      end
      candidates = ranked.fetch(ranked.keys.max)
      signatures = candidates.map do |entry|
        content = entry[:content]
        [entry[:path], content[:bytes], content[:fragments]&.map { |part| part.except(:source) }]
      end
      if signatures.uniq.length > 1
        sites = candidates.map { |entry| format_location(entry[:source]) }.uniq.sort
        raise EvaluationError, "account #{user.inspect} #{label}: conflicting values at #{sites.join(', ')}"
      end
      candidates.first
    end

    def declare_account_sudo
      enabled = @account_sudo.sort.filter_map do |user, entries|
        winner = select_account_sudo(user, entries)
        next unless winner[:value]

        Validator.new(self).unix_name(user, "#{format_location(winner[:source])}: account #{dsl_v2? ? "admin" : "nopasswd"} username")
        [user, winner]
      end
      return if enabled.empty?

      declaration = enabled.first.last.slice(:source, :feature_calls, :module_origin)
        .merge(attributes: {}, target_user: nil)
      declare(declaration.merge(kind: "account_sudoers", arguments: enabled.map(&:first)))
      declare(declaration.merge(kind: "packages", arguments: ["sudo"]))
    end

    # Match the target's account scalar precedence. The final default_user's
    # implicit setting is a fallback and its explicit setting is host policy.
    def select_account_sudo(user, entries)
      winner, = entries.each_with_index.max_by do |entry, index|
        calls = entry[:feature_calls].map { |call| call[:order] }
        # A direct declaration outranks descendants of the same feature call.
        calls << @next_order
        [ACCOUNT_SUDO_PRIORITIES.index(entry[:priority]), entry[:module_origin] ? 0 : 1, calls, index]
      end
      rank = winner[:priority]
      if rank == "force"
        candidates = entries.select { |entry| entry[:priority] == rank }
        if candidates.any? { |entry| entry[:value] != winner[:value] }
          sites = candidates.map { |entry| format_location(entry[:source]) }.uniq
          raise EvaluationError, "account #{user.inspect} #{dsl_v2? ? "admin" : "nopasswd"}: conflicting forced values at #{sites.join(', ')}"
        end
      elsif (rank == "normal" && !winner[:feature_calls].empty?) ||
          (%w[normal default].include?(rank) && winner[:module_origin])
        modules = {}
        entries.each do |entry|
          origin = entry[:module_origin]
          if origin && entry[:priority] == rank
            modules[[origin[:name], origin[:user]]] = entry
          end
        end
        if modules.values.map { |entry| entry[:value] }.uniq.length > 1
          sites = modules.values.map { |entry| format_location(entry[:source]) }.uniq.sort
          raise EvaluationError, "account #{user.inspect} #{dsl_v2? ? "admin" : "nopasswd"}: conflicting module values at #{sites.join(', ')}; declare the final value in the host"
        end
      end
      winner
    end

    def precollect_ports
      @port_scan_entries = {}
      @default_user_lines = []
      precollect_host_ports(@entry.path, {})
    ensure
      @port_scan_entries = nil
    end

    def precollect_host_ports(name, seen)
      begin
        path = workspace_path(name)
        return if seen[path]

        seen[path] = true
        source = read_code(path).dup.force_encoding(Encoding::UTF_8)
        ast = parse_ruby(source, path)
      rescue EvaluationError, SyntaxError
        return
      end
      return unless ast

      if path == @entry.path
        positions = ast[1].filter_map do |statement|
          call = statement[0] == :method_add_block ? statement[1] : statement
          identifier, = top_level_call(call)
          identifier[2] if identifier && identifier[1] == "default_user"
        end
        # Compare columns too, so a nested call on a legal call's line cannot pass.
        each_unit_node(ast) do |node|
          identifier = call_identifier(node)
          next unless identifier && identifier[1] == "default_user"
          unless positions.include?(identifier[2])
            raise EvaluationError, "#{path}:#{identifier[2][0]}: default_user is only available at the top level of host declarations"
          end
        end
        @default_user_lines = positions.map(&:first)
      end

      ast[1].each do |statement|
        statement = statement[2] if statement[0] == :assign
        call = statement[0] == :method_add_block ? statement[1] : statement
        identifier, args = top_level_call(call)
        next unless identifier

        site = {path: path, line: identifier[2][0]}
        case identifier[1]
        when "port", "ports"
          precollect_port_override(source, statement, identifier, args, site)
        when "networks"
          precollect_networks_ports(statement, seen) if statement[0] == :method_add_block
        when "include_file", "use_module", "use_feature"
          next if statement[0] == :method_add_block

          name = optional_literal_name(source, positional_arguments(args).first)
          next unless name

          if identifier[1] == "include_file"
            precollect_host_ports(name, seen)
          else
            precollect_unit_ports(identifier[1], name, seen)
          end
        end
      end
    end

    def precollect_networks_ports(statement, seen)
      block = statement[2]
      return unless Array === block

      each_unit_node(block) do |node|
        identifier, = top_level_call(node)
        next unless identifier

        case identifier[1]
        when "router", "dhcp", "ra", "upstream", "domain", "search", "hosts", "forward_zones"
          precollect_unit_ports("use_module", "network/dnsmasq", seen)
        when "easytier", "mesh"
          next if (identifier[1] == "mesh") != dsl_v2?

          precollect_unit_ports("use_module", "network/easytier", seen)
        when "proxy"
          precollect_unit_ports("use_module", "network/dae", seen)
        end
      end
    end

    def precollect_unit_ports(call, name, seen)
      key = [call, name]
      return if seen[key]

      seen[key] = true
      begin
        kind = call.delete_prefix("use_")
        entry = kind == "module" ? module_entry(name) : feature_entry(name, activate: false)
        analysis = unit_analysis(entry, kind)
      rescue EvaluationError, SyntaxError
        return
      end
      analysis[:port_dependencies].each do |child_call, child_name|
        precollect_unit_ports(child_call, child_name, seen)
      end
    end

    def precollect_port_override(source, statement, identifier, args, site)
      arguments = positional_arguments(args)
      if statement[0] == :method_add_block
        return unless identifier[1] == "ports" && arguments.empty? && args.nil?

        block = statement[2]
        body = block[0] == :do_block ? block[2][1] : block[2]
        body.each do |item|
          nested, nested_args = top_level_call(item)
          next unless nested && ["port", "ports"].include?(nested[1])

          precollect_port_override(source, item, nested, nested_args, site.merge(line: nested[2][0]))
        end
      elsif identifier[1] == "port" && arguments.length == 2
        name, value = arguments.map { |argument| port_literal(source, argument) }
        ports.candidate(name, :override, value, site) unless name.nil? || value.nil?
      elsif identifier[1] == "ports" && arguments.length == 1
        literal_keywords(source, arguments.first).each do |name, node|
          value = port_literal(source, node)
          ports.candidate(name, :override, value, site) unless value.nil?
        end
      end
    end

    def parse_ruby(source, path)
      Ripper.sexp(source, path)
    rescue ArgumentError => error
      raise EvaluationError, "#{path}: #{error.message}"
    end

    def analyze_unit(entry, kind)
      source = read_code(entry.path, builtin_resources: (entry.resources if entry.builtin)).dup.force_encoding(Encoding::UTF_8)
      ast = parse_ruby(source, entry.path)
      unless ast
        RubyVM::InstructionSequence.compile(source, entry.path)
        raise EvaluationError, "#{entry.path}: invalid Ruby #{kind} syntax"
      end

      direct_modules = []
      unit_scope = nil
      scope_position = nil

      ast[1].each do |statement|
        identifier, args = top_level_call(statement)
        next unless identifier

        case identifier[1]
        when "scope"
          line = identifier[2][0]
          unless Array === args && args[0] == :args_add_block && args[2] == false &&
              Array === args[1] && args[1].length == 1
            raise EvaluationError, "#{entry.path}:#{line}: scope requires a single literal :system or :user argument"
          end
          begin
            value = literal_scope(args[1][0])
          rescue EvaluationError => error
            raise EvaluationError, "#{entry.path}:#{line}: #{error.message}"
          end
          if unit_scope
            raise EvaluationError, "#{entry.path}:#{line}: duplicate scope declaration"
          end
          scope_position = identifier[2]
          unit_scope = {value: value, line: line}
        when "use_module"
          next unless kind == "module"

          line = identifier[2][0]
          literal = args[1][0] if Array === args && args[0] == :args_add_block
          begin
            name = literal_name(source, literal)
          rescue EvaluationError => error
            raise EvaluationError, "#{entry.path}:#{line}: #{error.message}"
          end
          direct_modules << [identifier[2], name]
        end
      end

      module_positions = direct_modules.map(&:first)
      port_dependencies = []
      each_unit_node(ast) do |node|
        check_unit_call(node, entry.path, kind, module_positions, scope_position)
        identifier, args = top_level_call(node)
        case identifier&.[](1)
        when "port"
          collect_unit_port(source, entry, identifier, args)
        when "use_feature", "use_module"
          name = optional_literal_name(source, positional_arguments(args).first)
          port_dependencies << [identifier[1], name] if name
        end
      end
      {
        scope: unit_scope,
        port_dependencies: port_dependencies,
        dependencies: direct_modules.map { |(line, _), name| [line, name] }
      }
    end

    def each_unit_node(node, &block)
      return unless Array === node

      yield node
      node.each { |child| each_unit_node(child, &block) }
    end

    def collect_unit_port(source, entry, identifier, args)
      arguments = positional_arguments(args)
      return unless arguments.length == 2

      name = port_literal(source, arguments.first)
      keywords = literal_keywords(source, arguments.last)
      modes = keywords.keys - [:shared]
      return unless Symbol === name && modes.length == 1 && %i[default fixed reserve].include?(modes.first)

      mode = modes.first
      value = port_literal(source, keywords[mode])
      return if value.nil?

      site = {path: entry.path, line: identifier[2][0]}
      site[:builtin] = true if entry.builtin
      ports.candidate(name, mode, value, site)
    end

    def positional_arguments(args)
      Array === args && args[0] == :args_add_block && Array === args[1] && args[2] == false ? args[1] : []
    end

    def literal_keywords(source, node)
      return {} unless Array === node && node[0] == :bare_assoc_hash
      return {} if node[1].any? { |entry| entry[0] == :assoc_splat }

      node[1].each_with_object({}) do |entry, keywords|
        next unless entry[0] == :assoc_new

        key = entry[1]
        name = key[0] == :@label ? key[1].delete_suffix(":").to_sym : port_literal(source, key)
        keywords[name] = entry[2] unless name.nil?
      end
    end

    def optional_literal_name(source, node)
      literal_name(source, node)
    rescue EvaluationError
      nil
    end

    def port_literal(source, node)
      return unless Array === node

      case node[0]
      when :@int
        Integer(node[1], 0)
      when :symbol_literal
        node[1][1][1].to_sym
      when :dyna_symbol
        optional_literal_name(source, [:string_literal, node[1]])&.to_sym
      when :string_literal, :string_concat
        optional_literal_name(source, node)
      when :paren
        port_literal(source, node[1].first) if node[1]&.length == 1
      when :unary
        value = port_literal(source, node[2])
        -value if node[1] == :-@ && Integer === value
      when :array
        values = (node[1] || []).map { |item| port_literal(source, item) }
        values unless values.any?(&:nil?)
      when :dot2, :dot3
        first = port_literal(source, node[1])
        last = port_literal(source, node[2])
        Range.new(first, last, node[0] == :dot3) if Integer === first && Integer === last
      end
    end

    def top_level_call(statement)
      return nil unless Array === statement

      case statement[0]
      when :command
        statement[1, 2]
      when :command_call
        statement[3, 2] if self_receiver?(statement[1])
      when :method_add_arg
        call = statement[1]
        identifier = call[1] if call[0] == :fcall
        identifier = call[3] if call[0] == :call && self_receiver?(call[1]) && Array === call[3]
        [identifier, statement[2][1]]
      end
    end

    def self_receiver?(node)
      Array === node && node[0] == :var_ref && node[1][0, 2] == [:@kw, "self"]
    end

    def literal_scope(node)
      if Array === node
        case node[0]
        when :paren
          return literal_scope(node[1].first) if node[1]&.length == 1
        when :symbol_literal
          symbol = node[1]
          if Array === symbol && symbol[0] == :symbol && Array === symbol[1] && symbol[1][0] == :@ident
            name = symbol[1][1]
            return name.to_sym if name == "system" || name == "user"
          end
        end
      end
      raise EvaluationError, "scope requires a single literal :system or :user argument"
    end

    def literal_name(source, node)
      if Array === node
        case node[0]
        when :paren
          return literal_name(source, node[1].first) if node[1]&.length == 1
        when :string_concat
          return literal_name(source, node[1]) + literal_name(source, node[2])
        when :string_literal
          content = node[1].drop(1)
          if content.all? { |token| token[0] == :@tstring_content }
            value = content.map { |token| token[1] }.join
            return value unless value.include?("\\")

            return escaped_literal_name(source, content)
          end
        end
      end
      raise EvaluationError, "use_module requires a literal module name"
    end

    def escaped_literal_name(source, content)
      tokens = Ripper.lex(source)
      first = tokens.index { |position, kind| position == content.first[2] && kind == :on_tstring_content }
      last = tokens.index { |position, kind| position == content.last[2] && kind == :on_tstring_content }
      unless first && first > 0 && last && tokens[first - 1][1] == :on_tstring_beg &&
          tokens[last + 1]&.[](1) == :on_tstring_end
        raise EvaluationError, "use_module requires an inline literal module name"
      end

      # The parser already verified this literal has no embedded expressions.
      eval(tokens[(first - 1)..(last + 1)].map { |part| part[2] }.join, TOPLEVEL_BINDING)
    end

    def call_identifier(node)
      case node[0]
      when :command, :fcall, :vcall then node[1]
      when :command_call, :call then node[3] if self_receiver?(node[1])
      end
    end

    def check_unit_call(node, path, kind, allowed_modules, allowed_scope)
      identifier = call_identifier(node)
      if Array === identifier
        if kind == "module" && identifier[1] == "use_module" && !allowed_modules.include?(identifier[2])
          raise EvaluationError, "#{path}:#{identifier[2][0]}: use_module must be a top-level call in a module entry"
        elsif identifier[1] == "scope" && identifier[2] != allowed_scope
          raise EvaluationError, "#{path}:#{identifier[2][0]}: scope must be a top-level call in a #{kind} entry"
        end
      end
    end

    def track_external_inputs
      @reusable = true
      trace = TracePoint.new(:call, :c_call) do |event|
        next if @external_input_tracking_suspended || event.path == __FILE__

        owner = event.defined_class
        # Built-in File.join only combines path components; Ruby callbacks are still traced.
        next if event.event == :c_call && owner == File.singleton_class && event.method_id == :join

        random_input = Random === event.self && %i[initialize rand bytes].include?(event.method_id)
        if random_input || INPUT_CLASSES.include?(owner) || INPUT_METHODS[owner]&.include?(event.method_id) || event.self.equal?(ENV)
          # The snapshot covers the DSL's own reads. A path and the bytes read
          # are unavailable here for arbitrary Ruby and subprocess inputs.
          mark_non_reusable!
          trace.disable
        end
      end
      trace.enable { yield }
      @reusable
    end
  end
end
