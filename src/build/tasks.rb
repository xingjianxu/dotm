module Dotm
  module SystemdTasks
    def self.compile(context, kind, name, scope, command, enabled, every)
      service = "dotm-#{name}.service"
      if kind == :service
        install_target = scope == :system ? "multi-user.target" : "default.target"
        context.__send__(:declare_systemd_service, service, scope: scope, enabled: enabled) do
          type "exec"
          exec_start command
          wanted_by install_target
        end
      else
        context.__send__(:declare_systemd_service, service, scope: scope) do
          type "oneshot"
          exec_start command
        end
        context.__send__(:declare_systemd_timer, "dotm-#{name}.timer", scope: scope, enabled: enabled) do
          on_calendar every.to_s
          target_unit service
          wanted_by "timers.target"
        end
      end
    end
  end

  class Evaluation
    def register_task(kind, name, user, source)
      @tasks ||= {}
      key = [user, name]
      previous = @tasks[key]
      if previous && previous[:kind] != kind
        owner = user ? "for user #{user.inspect}" : "in system scope"
        raise EvaluationError, "#{format_location(source)}: #{kind} #{name.inspect} #{owner} conflicts with #{previous[:kind]} at #{format_location(previous[:source])}"
      end
      @tasks[key] ||= {kind: kind, source: source}
    end

    def validate_task_conflicts!
      return unless @tasks

      units = {}
      @tasks.each do |(user, name), task|
        units[[user, "dotm-#{name}.service"]] = task
        units[[user, "dotm-#{name}.timer"]] = task if task[:kind] == :schedule
      end
      @declarations.each do |declaration|
        next unless declaration[:module_origin] && declaration[:arguments].length == 1
        next unless %w[systemd_service systemd_unit_file systemd_unit].include?(declaration[:kind])

        unit = declaration[:arguments][0]
        task = units[[declaration[:target_user], unit]]
        next unless task

        sources = [declaration[:source], task[:source]].map { |source| format_location(source) }
        raise EvaluationError, "systemd unit #{unit.inspect} is managed by both a module at #{sources[0]} and a #{task[:kind]} at #{sources[1]}"
      end
    end
  end

  class Context
    TASK_NAME = /\A[a-z][a-z0-9_]{0,63}\z/
    SCHEDULE_INTERVALS = %i[hourly daily weekly].freeze

    def service(name, command:, enabled:, scope: nil, &block)
      declare_task(:service, name, command: command, enabled: enabled, scope: scope, block: block)
    end

    def schedule(name, command:, every:, enabled: true, scope: nil, &block)
      declare_task(:schedule, name, command: command, enabled: enabled, scope: scope, every: every, block: block)
    end

    private

    def declare_task(kind, name, command:, enabled:, scope:, block:, every: nil)
      site = source_location
      label = "#{@evaluation.format_location(site)}: #{kind}"
      raise EvaluationError, "#{label} requires dsl 2" unless dsl_v2?
      raise EvaluationError, "#{label} is available in hosts and features; use systemd inside modules" if @module_origin
      raise EvaluationError, "#{label} does not accept a block" if block

      unless Symbol === name && TASK_NAME.match?(name.to_s)
        raise EvaluationError, "#{label} requires a lowercase Symbol name of 1 to 64 characters"
      end
      valid_command = Array === command && command.all? { |arg|
        String === arg && arg.valid_encoding? && !arg.match?(/[\x00-\x1f\x7f]/)
      }
      unless valid_command && command.first&.start_with?("/") && !command.first.end_with?("/")
        raise EvaluationError, "#{label} command: requires nonempty argv with an absolute executable path"
      end
      validate.bool(enabled, "#{label} enabled:")
      validate.enum(every, SCHEDULE_INTERVALS, "#{label} every:") if kind == :schedule
      resolved_scope, target_account = resolve_scope(scope, label)

      implementation = @evaluation.resolve_resource(kind, name: name, site: site, user: target_account)
      unless implementation == "arch/systemd"
        raise EvaluationError, "#{label}: unsupported implementation #{implementation.inspect}"
      end

      @evaluation.register_task(kind, name, target_account, site)
      SystemdTasks.compile(self, kind, name, resolved_scope, command, enabled, every)
      nil
    end
  end
end
