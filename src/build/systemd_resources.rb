module Dotm
  class Context
    SYSTEMD_UNIT_TYPES = %w[service timer socket path target slice mount automount swap].freeze
    SYSTEM_ONLY_UNIT_TYPES = %w[mount automount swap].freeze
    SYSTEMD_UNIT_NAME = /\A(?:[A-Za-z0-9_.:@-]|\\x[0-9A-Fa-f]{2})+\.(?:#{SYSTEMD_UNIT_TYPES.join("|")})\z/

    def systemd(scope: nil, &block)
      if dsl_v2? && !@module_origin
        location = @evaluation.format_location(source_location)
        raise EvaluationError, "#{location}: systemd is available inside modules in dsl 2. Use service or schedule for your own tasks, or move native settings to a module"
      end

      proxy = SystemdScope.new(self, scope)
      if block
        proxy.instance_eval(&block)
        nil
      else
        raise EvaluationError, "systemd(scope: ...) requires a block" unless scope.nil?
        proxy
      end
    end

    private

    def declare_systemd_service(name, scope: nil, enabled: UNSET, &block)
      declare_unit_file("service", name, nil, scope, block)
      declare_unit_enablement(name, enabled, scope) unless UNSET.equal?(enabled)
      name.dup
    end

    def declare_systemd_timer(name, scope: nil, enabled: UNSET, &block)
      declare_unit_file("timer", name, nil, scope, block)
      declare_unit_enablement(name, enabled, scope) unless UNSET.equal?(enabled)
      name.dup
    end

    def declare_systemd_mount(where, scope: nil, enabled: UNSET, &block)
      unless scope.nil? || scope == :system
        raise EvaluationError, "systemd.mount requires scope: :system"
      end
      raise EvaluationError, "systemd.mount definition requires a block" unless block

      unit_name = mount_unit_name(where, "mount")
      if scope.nil? && @user_override
        STDERR.puts "warning: #{@evaluation.format_location(source_location)}: systemd.mount #{where.inspect} is system-only; ignoring for_user #{@user_override.inspect} and using scope :system"
      end
      definition = MountDefinition.new(self, where)
      definition.instance_eval(&block)
      body = file_content(definition.render, {kind: "literal"}, "normal")
      declare("systemd_unit_file", [unit_name], {scope: "system"}, body, nil)
      declare_unit_enablement(unit_name, enabled, :system) unless UNSET.equal?(enabled)
      unit_name
    end

    def declare_systemd_automount(where, scope: nil, enabled: UNSET, &block)
      unless scope.nil? || scope == :system
        raise EvaluationError, "systemd.automount requires scope: :system"
      end
      raise EvaluationError, "systemd.automount definition requires a block" unless block

      unit_name = mount_unit_name(where, "automount")
      if scope.nil? && @user_override
        STDERR.puts "warning: #{@evaluation.format_location(source_location)}: systemd.automount #{where.inspect} is system-only; ignoring for_user #{@user_override.inspect} and using scope :system"
      end
      definition = AutomountDefinition.new(self, where)
      definition.instance_eval(&block)
      body = file_content(definition.render, {kind: "literal"}, "normal")
      declare("systemd_unit_file", [unit_name], {scope: "system"}, body, nil)
      declare_unit_enablement(unit_name, enabled, :system) unless UNSET.equal?(enabled)
      unit_name
    end

    def declare_systemd_tmpfiles(name, scope: nil, &block)
      unless String === name && name.bytesize <= 255 &&
          name.match?(/\A[A-Za-z0-9_-][A-Za-z0-9_.-]*\.conf\z/)
        raise EvaluationError, "invalid tmpfiles name: expected a .conf filename"
      end
      resolved_scope, target_account = resolve_scope(scope, "systemd.tmpfiles")
      raise EvaluationError, "systemd.tmpfiles definition requires a block" unless block

      definition = TmpfilesDefinition.new(self)
      definition.instance_eval(&block)
      body = file_content(definition.render, {kind: "literal"}, "normal")
      declare("systemd_tmpfiles", [name], {scope: resolved_scope.to_s}, body, target_account)
      name.dup
    end

    def declare_systemd_dropin(name, fragment, scope: nil, &block)
      unless String === fragment && fragment.bytesize <= 255 &&
          fragment.match?(/\A[A-Za-z0-9_-][A-Za-z0-9_.-]*\.conf\z/)
        raise EvaluationError, "invalid drop-in name: expected a .conf filename"
      end
      suffix = systemd_unit_suffix(name, max_bytes: 253)
      raise EvaluationError, "invalid systemd unit name for drop-in" unless suffix

      declare_unit_file(suffix, name, fragment, scope, block)
      name.dup
    end

    def declare_systemd_enablement_list(
      names,
      enabled,
      scope: nil,
      priority: nil,
      refuse_if_active: nil,
      restart_on: nil,
      reload_on: nil,
      try_restart_on: nil
    )
      label = enabled ? "systemd.enable" : "systemd.disable"
      units = names.flatten
      raise EvaluationError, "#{label} requires one or more systemd unit names" if units.empty?

      priority_name = case priority
      when nil then "normal"
      when :default then "default"
      when :force then "force"
      else
        raise EvaluationError, "#{label}: invalid priority #{priority.inspect}; expected :default or :force"
      end

      guards = unless refuse_if_active.nil?
        validate.list(refuse_if_active, "refuse_if_active") do |name, entry|
          unless systemd_unit_suffix(name) == "service" && !name.end_with?("@.service")
            raise EvaluationError, "#{entry} must be a concrete .service name"
          end
          name
        end
      end
      triggers = {
        restart_on: restart_on,
        reload_on: reload_on,
        try_restart_on: try_restart_on
      }.compact
      wrapped = wrap_priority(enabled, priority_name)
      units.each do |unit_name|
        if Modifier === unit_name
          raise EvaluationError, "#{label}: use priority: :default or priority: :force instead of wrapping the unit name"
        end
        declare_unit_enablement(unit_name, wrapped, scope, refuse_if_active: guards, triggers: triggers)
      end
      nil
    end

    def declare_systemd_env(name, values, scope: nil)
      unless systemd_unit_suffix(name, max_bytes: 253) == "service" && Hash === values
        raise EvaluationError, "systemd.env requires a .service name and a hash of variables"
      end
      resolved_scope, target_account = resolve_systemd_scope("service", scope, "systemd.env")
      values.each do |key, raw|
        value, = priority_value(raw)
        valid = String === key && /\A[A-Za-z_][A-Za-z0-9_]*\z/.match?(key)
        valid &&= if key == "PATH"
          Array === value && value.all? { |path| valid_environment_directory?(path) }
        else
          String === value && !value.match?(/[\x00\r\n]/)
        end
        raise EvaluationError, "invalid systemd environment value for #{key.inspect} in #{name}" unless valid
      end
      declare("systemd_unit", [name], {scope: resolved_scope.to_s, environment: values}, nil, target_account)
    end

    def mount_unit_name(where, suffix)
      unless String === where && where.valid_encoding? && where.start_with?("/") &&
          !where.match?(/[\x00-\x1f\x7f]/) && !where.rstrip.end_with?("\\") && where == where.rstrip
        raise EvaluationError, "invalid mount path: expected an absolute path"
      end
      if where != "/"
        parts = where.split("/", -1)[1..]
        if where.end_with?("/") || where.include?("//") || parts.any? { |part| part == "." || part == ".." }
          raise EvaluationError, "invalid mount path: expected a canonical absolute path without '.', '..' or trailing '/'"
        end
      end

      escaped = if where == "/"
        "-"
      else
        stripped = where.delete_prefix("/")
        bytes = stripped.bytes
        bytes.each_with_index.map do |byte, index|
          if byte == 47 # '/'
            "-"
          elsif index == 0 && byte == 46 # leading '.'
            "\\x2e"
          elsif (48..57).cover?(byte) || (65..90).cover?(byte) || (97..122).cover?(byte) ||
              byte == 58 || byte == 95 || byte == 46 # 0-9 A-Z a-z : _ .
            byte.chr
          else
            format("\\x%02x", byte)
          end
        end.join
      end
      unit_name = "#{escaped}.#{suffix}"
      if unit_name.bytesize > 255
        raise EvaluationError, "escaped mount unit name exceeds 255 bytes"
      end
      unit_name
    end

    def systemd_unit_suffix(name, max_bytes: 255)
      return nil unless String === name && name.bytesize <= max_bytes &&
          SYSTEMD_UNIT_NAME.match?(name) &&
          !name.start_with?(".", "@") && name.count("@") <= 1

      name.rpartition(".").last
    end

    def resolve_systemd_scope(suffix, scope, label, unit: nil)
      if SYSTEM_ONLY_UNIT_TYPES.include?(suffix)
        if scope.nil?
          if @user_override
            target = unit ? " #{unit.inspect}" : ""
            STDERR.puts "warning: #{@evaluation.format_location(source_location)}: #{label}#{target} is system-only; ignoring for_user #{@user_override.inspect} and using scope :system"
          end
          return [:system, nil]
        end
        unless scope == :system
          raise EvaluationError, "#{label}: systemd .#{suffix} units require scope: :system"
        end
        return [:system, nil]
      end
      resolved = scope.nil? ? (target_user ? :user : :system) : scope
      unless resolved == :system || (resolved == :user && target_user)
        raise EvaluationError, "#{label} requires a target user for :user scope or :system scope"
      end
      [resolved, resolved == :user ? target_user : nil]
    end

    def declare_unit_enablement(name, enabled_value, scope, refuse_if_active: nil, triggers: {})
      suffix = systemd_unit_suffix(name)
      unless suffix
        raise EvaluationError, "expected a valid systemd unit name"
      end
      boolean, = priority_value(enabled_value)
      unless boolean.equal?(true) || boolean.equal?(false)
        raise EvaluationError, "systemd enabled state must be true or false"
      end
      resolved_scope, target_account = resolve_systemd_scope(
        suffix, scope, boolean ? "systemd.enable" : "systemd.disable", unit: name
      )
      attributes = {scope: resolved_scope.to_s, enabled: enabled_value, running: enabled_value}
      if refuse_if_active
        unless resolved_scope == :system && suffix == "service" && !name.end_with?("@.service")
          raise EvaluationError, "refuse_if_active requires a concrete .service with scope: :system"
        end
        if refuse_if_active.include?(name)
          raise EvaluationError, "refuse_if_active cannot include the service being enabled (#{name})"
        end
        attributes[:refuse_if_active] = refuse_if_active
      end
      unless triggers.empty?
        unless boolean && !name.end_with?("@.#{suffix}")
          raise EvaluationError, "restart_on/reload_on/try_restart_on require a concrete unit in systemd.enable"
        end
        triggers.each do |option, raw|
          paths = String === raw ? [raw] : raw
          unless paths.is_a?(Array) && !paths.empty?
            raise EvaluationError, "#{option} must be a path string or nonempty array of paths"
          end
          normalized = paths.map do |path|
            unless path.is_a?(String)
              raise EvaluationError, "#{option} entries must be path strings"
            end
            validate_target_path(path, user: target_account)
            parts = path.split("/")
            has_entry = parts.any? { |part| !part.empty? && part != "." && part != "~" }
            unless !path.include?("\0") &&
                (path.start_with?("/") || (resolved_scope == :user && path.start_with?("~/"))) &&
                has_entry && !parts.include?("..")
              raise EvaluationError, "#{option} requires absolute or home-relative paths without '..'"
            end
            path
          end.uniq
          attributes[option] = normalized
        end
      end
      declare("systemd_unit", [name], attributes, nil, target_account)
    end

    def declare_unit_file(expected_suffix, name, fragment, scope, block)
      suffix = systemd_unit_suffix(name, max_bytes: fragment ? 253 : 255)
      unless suffix == expected_suffix
        raise EvaluationError, "invalid #{expected_suffix} name: expected a .#{expected_suffix} unit name"
      end
      label = fragment ? "systemd.dropin" : "systemd.#{expected_suffix}"
      resolved_scope, target_account = resolve_systemd_scope(suffix, scope, label, unit: name)
      raise EvaluationError, "#{label} definition requires a block" unless block

      definition = case suffix
      when "service" then ServiceDefinition.new(self, !fragment.nil?, scope: resolved_scope)
      when "timer" then TimerDefinition.new(self, !fragment.nil?)
      else GenericDropinDefinition.new(self, suffix)
      end
      definition.instance_eval(&block)
      body = file_content(definition.render, {kind: "literal"}, "normal")
      kind = suffix == "service" ? "systemd_service" : "systemd_unit_file"
      declare(kind, [name, fragment].compact, {scope: resolved_scope.to_s}, body, target_account)
      if suffix == "service"
        if definition.sysuser_name
          declare("systemd_sysuser", [definition.sysuser_name], {}, nil, nil)
        end
        if !fragment && !definition.env_entries.empty?
          declare_systemd_env(name, definition.env_entries, scope: resolved_scope)
        end
      end
    end
  end
end
