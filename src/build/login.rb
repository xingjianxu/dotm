module Dotm
  class Context
    LOGIN_SCENARIOS = [:console, :ssh, :desktop].freeze

    def login_env(*entries)
      raise EvaluationError, "login_env does not accept a block" if block_given?
      if dsl_v2? && @module_origin
        unless target_user.nil?
          raise EvaluationError, "login_env with concrete PAM services requires a system module"
        end
      elsif !@feature_calls.empty? || @module_origin || @user_override || (dsl_v2? && @system_override)
        raise EvaluationError, "login_env must be declared in host scope (not inside for_user, features, or modules)"
      end

      unless dsl_v2? && !@module_origin
        list = flatten_nonempty_strings(entries, "login_env")
        return declare("login_env", list, {}, nil, nil)
      end

      unless !entries.empty? && entries.all? { |entry| LOGIN_SCENARIOS.include?(entry) }
        raise EvaluationError, "login_env requires one or more of :console, :ssh, :desktop in DSL 2. Use a system module for PAM service names"
      end
      site = source_location
      scenarios = entries.uniq
      scenarios.each { |scenario| @evaluation.resolve_resource(:login_env, name: scenario.to_s, site: site) }
      declare("login_scenarios", scenarios.map(&:to_s), {handler: "arch_pam"}, nil, nil, site)
    end
  end
end
