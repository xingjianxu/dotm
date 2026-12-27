module Dotm
  module ContextDelegation
    include ContextQueries
    def target_user = @context.target_user
    def validate = @context.validate
    def default(value) = @context.default(value)
    def force(value) = @context.force(value)
    def first(value) = @context.first(value)
    def last(value) = @context.last(value)
  end

  class UnitDefinition
    include ContextDelegation

    DURATION = /\A[0-9]+(?:\.[0-9]+)?(?:us|ms|s|m|min|h|d|w)?\z/
    TARGET = /\A[A-Za-z0-9_:@.-]+\.target\z/
    UNIT_REF = /\A(?:[A-Za-z0-9_.:@-]|\\x[0-9A-Fa-f]{2})+\.(?:service|timer|socket|path|target|slice|mount|automount|swap|device|scope)\z/
    DIRECTIVE_KEY = /\A[A-Za-z][A-Za-z0-9-]*\z/
    SERVICE_NAME = /\A(?:[A-Za-z0-9_.:@-]|\\x[0-9A-Fa-f]{2})+\.service\z/
    OCTAL_MODE = /\A0?[0-7]{3,4}\z/

    def initialize(context, drop_in, primary_section = nil)
      @context = context
      @drop_in = drop_in
      @primary_section = primary_section
      @sections = {"Unit" => {}}
      @sections[primary_section] = {} if primary_section
      @sections["Install"] = {}
      @reset_keys = {}
    end

    def description(value)
      unless text?(value) && !value.strip.empty? && !value.rstrip.end_with?("\\")
        raise EvaluationError, "invalid description"
      end
      assign("Unit", "Description", [value.gsub("%", "%%")])
    end

    def after(value)
      unit_ref_list("After", "after", value)
    end

    def wants(value)
      unit_ref_list("Wants", "wants", value)
    end

    def requires(value)
      unit_ref_list("Requires", "requires", value)
    end

    def wanted_by(value)
      targets = Array === value ? value : [value]
      if targets.empty? || !targets.all? { |item| String === item && item.bytesize <= 255 && TARGET.match?(item) && !item.start_with?(".", "@") && item.count("@") <= 1 }
        raise EvaluationError, "invalid wanted_by target"
      end

      assign("Install", "WantedBy", targets.map(&:dup))
    end

    def unit(values)
      assign_section("Unit", values)
    end

    def install(values)
      assign_section("Install", values)
    end

    def render
      validate_complete!

      @sections.filter_map do |name, fields|
        next if fields.empty?

        lines = fields.sort.flat_map do |key, values|
          prefix = @drop_in && @reset_keys[[name, key]] ? ["#{key}=\n"] : []
          prefix + values.map { |value| "#{key}=#{value}\n" }
        end
        "[#{name}]\n#{lines.join}"
      end.join("\n")
    end

    private

    def validate_complete!
      if @sections.values.all?(&:empty?)
        raise EvaluationError, "systemd.dropin requires at least one field"
      end
    end

    def text?(value)
      String === value && value.valid_encoding? && !value.match?(/[\x00-\x1f\x7f]/)
    end

    def unit_ref_list(directive, label, value)
      units = Array === value ? value : [value]
      valid = !units.empty? && units.all? do |item|
        String === item && item.bytesize <= 255 && UNIT_REF.match?(item) &&
          !item.start_with?(".", "@") && item.count("@") <= 1
      end
      raise EvaluationError, "invalid #{label} unit" unless valid

      assign("Unit", directive, units.map(&:dup))
    end

    def format_octal_mode(value, label = "directory_mode")
      if Integer === value && (0..0o7777).cover?(value)
        format("%04o", value)
      elsif String === value && OCTAL_MODE.match?(value)
        value.dup
      else
        raise EvaluationError, "invalid #{label}"
      end
    end

    def duration_list(name, value, reset_on_dropin: false)
      items = Array === value ? value : [value]
      if items.empty? || !items.all? { |item| String === item && DURATION.match?(item) }
        raise EvaluationError, "invalid #{name} duration"
      end

      assign(@primary_section, directive_for(name), items.map(&:dup), reset_on_dropin: reset_on_dropin)
    end

    def directive_for(name)
      name.split("_").map(&:capitalize).join
    end

    def assign(section_name, name, values, reset_on_dropin: false)
      section = @sections.fetch(section_name)
      raise EvaluationError, "duplicate systemd field #{name}" if section.key?(name)

      section[name] = values
      @reset_keys[[section_name, name]] = true if reset_on_dropin
      nil
    end

    def assign_section(section_name, values)
      unless Hash === values && !values.empty?
        raise EvaluationError, "systemd #{section_name.downcase} options must be a nonempty hash"
      end

      values.each do |key, raw|
        unless String === key && DIRECTIVE_KEY.match?(key)
          raise EvaluationError, "invalid systemd directive name #{key.inspect}"
        end

        formatted = if Array === raw
          raise EvaluationError, "systemd directive #{key} array must be nonempty" if raw.empty?
          raw.map { |item| format_directive_scalar(key, item, allow_empty: @drop_in) }
        else
          [format_directive_scalar(key, raw, allow_empty: @drop_in)]
        end
        assign(section_name, key, formatted)
      end
      nil
    end

    def format_directive_scalar(key, value, allow_empty:)
      case value
      when true then "yes"
      when false then "no"
      when Integer then value.to_s
      when String
        if !text?(value) || value.rstrip.end_with?("\\")
          raise EvaluationError, "invalid systemd value for #{key}"
        end
        if value.empty?
          raise EvaluationError, "invalid systemd value for #{key}" unless allow_empty
          ""
        elsif value.strip.empty?
          raise EvaluationError, "invalid systemd value for #{key}"
        else
          value.dup
        end
      else
        raise EvaluationError, "invalid systemd value for #{key}"
      end
    end
  end

  class ServiceDefinition < UnitDefinition
    RESTART_POLICIES = %w[no on-success on-failure on-abnormal on-watchdog on-abort always].freeze
    SERVICE_TYPES = %w[simple exec forking oneshot dbus notify notify-reload idle].freeze
    ACCOUNT_TOKEN = /\A(?:0|[1-9][0-9]*|[A-Za-z_][A-Za-z0-9_.-]*\$?)\z/
    SYSUSER_NAME = /\A[A-Za-z_][A-Za-z0-9_-]{0,30}\z/

    attr_reader :env_entries, :sysuser_name

    def initialize(context, drop_in, scope: :system)
      super(context, drop_in, "Service")
      @scope = scope
      @env_entries = {}
    end

    def service(values)
      assign_section("Service", values)
    end

    def type(value)
      raise EvaluationError, "invalid service type" unless SERVICE_TYPES.include?(value)

      assign("Service", "Type", [value.dup])
    end

    def working_directory(value)
      unless text?(value) && (value.start_with?("/") || value.start_with?("-/")) && !value.rstrip.end_with?("\\")
        raise EvaluationError, "invalid working_directory: expected an absolute path"
      end

      assign("Service", "WorkingDirectory", [value.gsub("%", "%%")])
    end

    def user(value)
      unless @scope == :system
        raise EvaluationError, "service user is only valid for scope: :system"
      end
      formatted = format_account_token(value, "user")
      assign("Service", "User", [formatted])
    end

    def group(value)
      unless @scope == :system
        raise EvaluationError, "service group is only valid for scope: :system"
      end
      formatted = format_account_token(value, "group")
      assign("Service", "Group", [formatted])
    end

    def dynamic_user(value)
      unless @scope == :system
        raise EvaluationError, "dynamic_user is only valid for scope: :system"
      end
      validate.bool(value, "dynamic_user")
      assign("Service", "DynamicUser", [value ? "yes" : "no"])
    end

    def sysuser(name)
      unless @scope == :system
        raise EvaluationError, "sysuser is only valid for scope: :system"
      end
      unless String === name && name.ascii_only? && SYSUSER_NAME.match?(name) && !%w[root nobody].include?(name)
        raise EvaluationError, "invalid sysuser name #{name.inspect}"
      end

      name = name.dup.freeze
      assign("Service", "User", [name])
      assign("Service", "Group", [name])
      assign("Service", "DynamicUser", ["no"])
      @sysuser_name = name
      nil
    end

    def env(values)
      if @drop_in
        raise EvaluationError, "env is only available in systemd.service, not drop-ins; use systemd.env instead"
      end
      unless Hash === values && !values.empty?
        raise EvaluationError, "service env requires a nonempty hash of variables"
      end

      values.each do |key, val|
        raise EvaluationError, "duplicate systemd service env variable #{key.inspect}" if @env_entries.key?(key)
        @env_entries[key] = val
      end
      nil
    end

    def exec_start(argv)
      valid = Array === argv && argv.all? { |arg| text?(arg) }
      unless valid && argv.first&.start_with?("/") && !argv.first.end_with?("/")
        raise EvaluationError, "invalid exec_start: expected an absolute executable path and string arguments"
      end

      command = argv.map do |arg|
        escaped = arg.gsub(/["\\%]/) { |char| char == "%" ? "%%" : "\\#{char}" }
        %("#{escaped}")
      end.join(" ")
      # The colon prefix disables systemd's environment expansion.
      assign("Service", "ExecStart", [":#{command}"], reset_on_dropin: true)
    end

    def restart(value)
      raise EvaluationError, "invalid restart policy" unless RESTART_POLICIES.include?(value)

      assign("Service", "Restart", [value.dup])
    end

    def restart_sec(value)
      raise EvaluationError, "invalid restart_sec duration" unless String === value && DURATION.match?(value)

      assign("Service", "RestartSec", [value.dup])
    end

    private

    def format_account_token(value, label)
      if Integer === value && value >= 0
        value.to_s
      elsif String === value && ACCOUNT_TOKEN.match?(value)
        value.dup
      else
        raise EvaluationError, "invalid service #{label} #{value.inspect}"
      end
    end

    def validate_complete!
      return super if @drop_in
      return if @sections["Service"].key?("ExecStart")

      raise EvaluationError, "systemd.service requires exec_start"
    end
  end

  class TimerDefinition < UnitDefinition
    TRIGGER_KEYS = %w[
      OnCalendar
      OnBootSec
      OnStartupSec
      OnActiveSec
      OnUnitActiveSec
      OnUnitInactiveSec
      OnClockChange
      OnTimezoneChange
    ].freeze

    def initialize(context, drop_in)
      super(context, drop_in, "Timer")
    end

    def timer(values)
      assign_section("Timer", values)
    end

    def on_calendar(value)
      items = Array === value ? value : [value]
      if items.empty? || !items.all? { |item| text?(item) && !item.strip.empty? && !item.rstrip.end_with?("\\") }
        raise EvaluationError, "invalid on_calendar specification"
      end

      assign("Timer", "OnCalendar", items.map(&:dup), reset_on_dropin: true)
    end

    def on_boot_sec(value)
      duration_list("on_boot_sec", value, reset_on_dropin: true)
    end

    def on_startup_sec(value)
      duration_list("on_startup_sec", value, reset_on_dropin: true)
    end

    def on_active_sec(value)
      duration_list("on_active_sec", value, reset_on_dropin: true)
    end

    def on_unit_active_sec(value)
      duration_list("on_unit_active_sec", value, reset_on_dropin: true)
    end

    def on_unit_inactive_sec(value)
      duration_list("on_unit_inactive_sec", value, reset_on_dropin: true)
    end

    def accuracy_sec(value)
      raise EvaluationError, "invalid accuracy_sec duration" unless String === value && DURATION.match?(value)

      assign("Timer", "AccuracySec", [value.dup])
    end

    def randomized_delay_sec(value)
      raise EvaluationError, "invalid randomized_delay_sec duration" unless String === value && DURATION.match?(value)

      assign("Timer", "RandomizedDelaySec", [value.dup])
    end

    def persistent(value)
      unless value.equal?(true) || value.equal?(false)
        raise EvaluationError, "persistent must be true or false"
      end

      assign("Timer", "Persistent", [value ? "yes" : "no"])
    end

    def wake_system(value)
      unless value.equal?(true) || value.equal?(false)
        raise EvaluationError, "wake_system must be true or false"
      end

      assign("Timer", "WakeSystem", [value ? "yes" : "no"])
    end

    def target_unit(value)
      unless String === value && value.bytesize <= 255 && SERVICE_NAME.match?(value) &&
          !value.start_with?(".", "@") && value.count("@") <= 1
        raise EvaluationError, "invalid target_unit: expected a .service unit name"
      end

      assign("Timer", "Unit", [value.dup])
    end

    private

    def validate_complete!
      return super if @drop_in
      return if TRIGGER_KEYS.any? { |key| @sections["Timer"].key?(key) }

      raise EvaluationError, "systemd.timer requires at least one trigger"
    end
  end

  class GenericDropinDefinition < UnitDefinition
    SECTIONS = {
      "socket" => "Socket",
      "path" => "Path",
      "target" => nil,
      "slice" => "Slice",
      "mount" => "Mount",
      "automount" => "Automount",
      "swap" => "Swap"
    }.freeze

    def initialize(context, suffix)
      super(context, true, SECTIONS.fetch(suffix))
    end

    %w[socket path slice mount automount swap].each do |section|
      title = section.capitalize
      define_method(section) do |values|
        unless @primary_section == title
          raise EvaluationError, "#{section} options are only valid for .#{section} drop-ins"
        end
        assign_section(title, values)
      end
    end
  end

  class MountDefinition < UnitDefinition
    FS_TYPE = /\A[A-Za-z0-9._-]+\z/

    def initialize(context, where)
      super(context, false, "Mount")
      assign("Mount", "Where", [where.dup])
    end

    def mount(values)
      assign_section("Mount", values)
    end

    def what(value)
      unless text?(value) && !value.strip.empty? && !value.rstrip.end_with?("\\")
        raise EvaluationError, "invalid mount what source"
      end

      assign("Mount", "What", [value.dup])
    end

    def type(value)
      unless String === value && FS_TYPE.match?(value)
        raise EvaluationError, "invalid mount filesystem type"
      end

      assign("Mount", "Type", [value.dup])
    end

    def options(value)
      items = Array === value ? value : [value]
      if items.empty? || !items.all? { |item| text?(item) && !item.strip.empty? && !item.rstrip.end_with?("\\") }
        raise EvaluationError, "invalid mount options"
      end

      assign("Mount", "Options", [items.join(",")])
    end

    def directory_mode(value)
      assign("Mount", "DirectoryMode", [format_octal_mode(value, "directory_mode")])
    end

    def timeout_sec(value)
      unless value == "infinity" || (String === value && DURATION.match?(value))
        raise EvaluationError, "invalid timeout_sec duration"
      end

      assign("Mount", "TimeoutSec", [value.dup])
    end

    private

    def validate_complete!
      return if @sections["Mount"].key?("What")

      raise EvaluationError, "systemd.mount requires what"
    end
  end

  class AutomountDefinition < UnitDefinition
    def initialize(context, where)
      super(context, false, "Automount")
      assign("Automount", "Where", [where.dup])
    end

    def automount(values)
      assign_section("Automount", values)
    end

    def directory_mode(value)
      assign("Automount", "DirectoryMode", [format_octal_mode(value, "directory_mode")])
    end

    def timeout_idle_sec(value)
      raise EvaluationError, "invalid timeout_idle_sec duration" unless String === value && DURATION.match?(value)

      assign("Automount", "TimeoutIdleSec", [value.dup])
    end

    private

    def validate_complete!
      nil
    end
  end

  class TmpfilesDefinition
    include ContextDelegation

    ENTRY_TYPE = /\A[fFwWdDevqQpLcbCxXrRzZtThHaA][+!\-~=^]*\z/
    MODE_STR = /\A[~:]?0?[0-7]{3,4}\z/
    AGE_STR = /\A~?[0-9]+(?:\.[0-9]+)?(?:us|ms|s|m|min|h|d|w)?\z/
    TOKEN = /\A(?:-|0|[1-9][0-9]*|[A-Za-z_][A-Za-z0-9_.-]*\$?)\z/

    def initialize(context)
      @context = context
      @lines = []
    end

    def entry(type, path, mode: "-", owner: "-", group: "-", age: "-", argument: nil)
      unless String === type && ENTRY_TYPE.match?(type) && type[1..].chars.uniq.length == type.length - 1
        raise EvaluationError, "invalid tmpfiles entry type #{type.inspect}"
      end
      unless text?(path) && !path.strip.empty? && path != "-"
        raise EvaluationError, "invalid tmpfiles path"
      end
      formatted_path = format_path(path)
      formatted_mode = format_mode(mode)
      formatted_owner = format_token(owner, "owner")
      formatted_group = format_token(group, "group")
      formatted_age = format_age(age)
      columns = [type, formatted_path, formatted_mode, formatted_owner, formatted_group, formatted_age]
      unless argument.nil?
        unless text?(argument) && !argument.strip.empty? && !argument.start_with?(" ")
          raise EvaluationError, "invalid tmpfiles argument"
        end
        columns << argument
      end
      @lines << "#{columns.join(" ")}\n"
      nil
    end

    def render
      raise EvaluationError, "systemd.tmpfiles requires at least one entry" if @lines.empty?

      @lines.join
    end

    private

    def text?(value)
      String === value && value.valid_encoding? && !value.match?(/[\x00-\x1f\x7f]/)
    end

    def format_path(path)
      if path.match?(/[\s"'\\#]/)
        escaped = path.gsub(/["\\]/) { |char| "\\#{char}" }
        %("#{escaped}")
      else
        path.dup
      end
    end

    def format_mode(value)
      if Integer === value && (0..0o7777).cover?(value)
        format("%04o", value)
      elsif value == "-" || (String === value && MODE_STR.match?(value))
        value.dup
      else
        raise EvaluationError, "invalid tmpfiles mode #{value.inspect}"
      end
    end

    def format_token(value, label)
      if Integer === value && value >= 0
        value.to_s
      elsif String === value && TOKEN.match?(value)
        value.dup
      else
        raise EvaluationError, "invalid tmpfiles #{label} #{value.inspect}"
      end
    end

    def format_age(value)
      if value == "-" || (String === value && AGE_STR.match?(value))
        value.dup
      else
        raise EvaluationError, "invalid tmpfiles age #{value.inspect}"
      end
    end
  end

  class SystemdScope
    include ContextDelegation

    def initialize(context, scope = nil)
      unless scope.nil? || scope == :system || scope == :user
        raise EvaluationError, "systemd scope must be :system or :user"
      end
      @context = context
      @scope = scope
    end

    def service(name, scope: @scope, enabled: Context::UNSET, &block)
      @context.__send__(:declare_systemd_service, name, scope: scope, enabled: enabled, &block)
    end

    def timer(name, scope: @scope, enabled: Context::UNSET, &block)
      @context.__send__(:declare_systemd_timer, name, scope: scope, enabled: enabled, &block)
    end

    def mount(where, scope: @scope, enabled: Context::UNSET, &block)
      @context.__send__(:declare_systemd_mount, where, scope: scope, enabled: enabled, &block)
    end

    def automount(where, scope: @scope, enabled: Context::UNSET, &block)
      @context.__send__(:declare_systemd_automount, where, scope: scope, enabled: enabled, &block)
    end

    def tmpfiles(name, scope: @scope, &block)
      @context.__send__(:declare_systemd_tmpfiles, name, scope: scope, &block)
    end

    def dropin(name, fragment, scope: @scope, &block)
      @context.__send__(:declare_systemd_dropin, name, fragment, scope: scope, &block)
    end

    def enable(
      *names,
      scope: @scope,
      priority: nil,
      refuse_if_active: nil,
      restart_on: nil,
      reload_on: nil,
      try_restart_on: nil
    )
      raise EvaluationError, "systemd.enable does not accept a block" if block_given?
      @context.__send__(
        :declare_systemd_enablement_list, names, true,
        scope: scope, priority: priority, refuse_if_active: refuse_if_active,
        restart_on: restart_on, reload_on: reload_on, try_restart_on: try_restart_on
      )
    end

    def disable(*names, scope: @scope, priority: nil)
      raise EvaluationError, "systemd.disable does not accept a block" if block_given?
      @context.__send__(:declare_systemd_enablement_list, names, false, scope: scope, priority: priority)
    end

    def env(name, values, scope: @scope)
      raise EvaluationError, "systemd.env does not accept a block" if block_given?
      @context.__send__(:declare_systemd_env, name, values, scope: scope)
    end
  end
end
