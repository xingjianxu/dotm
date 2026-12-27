module Dotm
  class Context
    def default_user(user, nopasswd: UNSET, password_hash: UNSET,
                     identity_secret: nil, identity_file: nil, authorized_keys: nil, authorized_keys_files: nil)
      raise EvaluationError, "default_user does not accept a block. Pass account options directly and use for_user for scoped declarations" if block_given?
      unless @feature_calls.empty? && !@module_origin && @user_override.nil? && !@system_override &&
          @evaluation.host_default_user_site?(source_location)
        raise EvaluationError, "default_user is only available at the top level of host declarations"
      end

      if dsl_v2? && !UNSET.equal?(nopasswd)
        raise EvaluationError, "default_user nopasswd: is unavailable in DSL 2. Use account with admin: :passwordless or :none"
      end
      validate.bool(nopasswd, "default_user nopasswd") unless UNSET.equal?(nopasswd)
      validate_password_hash(password_hash) unless UNSET.equal?(password_hash)
      @default_user_site = source_location
      @default_user_nopasswd = nopasswd
      @default_user_password_hash = password_hash
      @default_user_ssh = account_ssh_options(identity_secret, identity_file, authorized_keys, authorized_keys_files,
        @default_user_site)
      @evaluation.default_user = @default_user = validate_user(user)
    end

    def account(user, linger: UNSET, system: UNSET, uid: UNSET, primary_group: UNSET,
                home: UNSET, create_home: UNSET, move_home: UNSET, comment: UNSET,
                groups: UNSET, groups_mode: UNSET, remove_groups: UNSET,
                nologin: UNSET, password_hash: UNSET, locked: UNSET, nopasswd: UNSET,
                admin: UNSET, keep_user_services: UNSET,
                identity_secret: nil, identity_file: nil, authorized_keys: nil, authorized_keys_files: nil)
      raise EvaluationError, "account does not accept a block" if block_given?
      user = validate_user(user)
      dsl_account = dsl_v2? && !@module_origin
      if dsl_account
        unless UNSET.equal?(nopasswd)
          raise EvaluationError, "account nopasswd: is unavailable in DSL 2. Use admin: :passwordless or :none"
        end
        unless UNSET.equal?(linger)
          raise EvaluationError, "account linger: is unavailable in DSL 2. Use keep_user_services: true or false"
        end
        linger = keep_user_services
        unless UNSET.equal?(admin)
          value, priority = priority_value(admin)
          validate.enum(value, [:passwordless, :none], "account admin")
          nopasswd = wrap_priority(value == :passwordless, priority)
        end
      elsif !UNSET.equal?(admin) || !UNSET.equal?(keep_user_services)
        raise EvaluationError, "account admin: and keep_user_services: require a DSL 2 host or feature. Modules use nopasswd: and linger:"
      end

      attributes = {}
      {
        linger: linger, system: system, uid: uid, primary_group: primary_group,
        home: home, create_home: create_home, move_home: move_home, comment: comment,
        groups: groups, groups_mode: groups_mode, remove_groups: remove_groups,
        nologin: nologin, locked: locked
      }.each do |key, raw|
        next if UNSET.equal?(raw)

        label = dsl_account && key == :linger ? "account keep_user_services" : "account #{key}"
        if user == "root" && [:uid, :primary_group, :home, :system, :create_home, :move_home].include?(key)
          raise EvaluationError, "#{label} cannot be set for root"
        end

        value, priority = priority_value(raw)
        case key
        when :linger, :system, :create_home, :move_home, :nologin, :locked
          validate.bool(value, label)
        when :uid
          unless Integer === value && (1..4_294_967_294).cover?(value)
            raise EvaluationError, "#{label} must be an integer in 1..4294967294"
          end
        when :primary_group
          if Integer === value
            unless (1..4_294_967_294).cover?(value)
              raise EvaluationError, "#{label} GID must be in 1..4294967294"
            end
          else
            validate.unix_name(value, label)
          end
        when :home
          unless String === value && value.valid_encoding? && value.encoding.ascii_compatible? &&
              (value == "/" || value.match?(%r{\A(?:/[^/:[:space:][:cntrl:]]+)+\z})) &&
              (value.split("/") & [".", ".."]).empty?
            raise EvaluationError, "#{label} must be a canonical absolute path without whitespace, colons or control characters"
          end
        when :comment
          unless String === value && value.valid_encoding? &&
              (value.encoding == Encoding::UTF_8 || value.ascii_only?) && !value.match?(/[:[:cntrl:]]/)
            raise EvaluationError, "#{label} must be a UTF-8 string without colons or control characters"
          end
        when :groups_mode
          validate.enum(value, [:append, :exact], label)
          if value == :exact
            raise EvaluationError, "#{label} :exact cannot be set for root" if user == "root"
            raise EvaluationError, "account remove_groups cannot be used with groups_mode: :exact" unless UNSET.equal?(remove_groups)
          end
          value = value.to_s
        when :groups, :remove_groups
          value = validate.list(value, label, allow_single: true, allow_empty: key == :groups) do |name, entry|
            validate.unix_name(name, entry)
          end.sort
        end
        attributes[key] = priority == "normal" ? value : Modifier.new(priority, value)
      end

      added, = priority_value(attributes.fetch(:groups, []))
      removed, = priority_value(attributes.fetch(:remove_groups, []))
      if added.intersect?(removed)
        raise EvaluationError, "account groups and remove_groups must not overlap"
      end

      unless UNSET.equal?(password_hash)
        value, priority = validate_password_hash(password_hash)
        body = file_content(value, {kind: "literal"}, priority)
      end

      site = @declaring_default_account ? @default_user_site : source_location
      unless UNSET.equal?(nopasswd)
        value, priority = priority_value(nopasswd)
        validate.bool(value, "account nopasswd")
        if @declaring_default_account
          priority = UNSET.equal?(@default_user_nopasswd) ? "inferred" : "explicit_default_user"
        end
        @evaluation.record_account_sudo(user, value, priority, site, @feature_calls, @module_origin)
      end

      ssh = if @declaring_default_account
        @default_user_ssh
      else
        account_ssh_options(identity_secret, identity_file, authorized_keys, authorized_keys_files, site)
      end
      @evaluation.record_account_ssh(user, ssh, site, @feature_calls, @module_origin) unless ssh.empty?
      @evaluation.resolve_resource(:account, name: user, site: site) if dsl_account
      declare("ensure_user", [user], attributes, body, target_user, site)
    end

    def login_shell(path, on_withdrawal: nil)
      raise EvaluationError, "login_shell does not accept a block" if block_given?
      if dsl_v2? && !@module_origin
        raise EvaluationError, 'login_shell is available in modules in DSL 2. Use use_module "system/users" with shell: and shell_on_withdrawal:'
      end
      _, user = resolve_scope(:user, "login_shell")
      value, priority = priority_value(path)
      [value, on_withdrawal].compact.each do |shell|
        unless String === shell && shell.valid_encoding? &&
            shell.match?(%r{\A/(?:[^/:[:space:][:cntrl:]]+/)*[^/:[:space:][:cntrl:]]+\z}) &&
            (shell.split("/") & [".", ".."]).empty?
          raise EvaluationError, "login_shell requires an absolute executable path"
        end
      end
      if value.nil? && !on_withdrawal.nil?
        raise EvaluationError, "login_shell nil cannot specify on_withdrawal"
      end
      setting = value.nil? ? nil : {path: value, on_withdrawal: on_withdrawal}
      setting = Modifier.new(priority, setting) unless priority == "normal"
      declare("login_shell", [], {shell: setting}, nil, user)
    end

    private

    def account_ssh_options(identity_secret, identity_file, authorized_keys, authorized_keys_files, site)
      options = {}
      if identity_secret.nil?
        raise EvaluationError, "account identity_file requires identity_secret" unless identity_file.nil?
      else
        path = identity_file.nil? ? "~/.ssh/id_rsa" : identity_file
        reserved = %w[authorized_keys authorized_keys2 config environment known_hosts known_hosts.old rc]
        unless String === path && path.ascii_only? && path.match?(%r{\A~/\.ssh/[A-Za-z0-9_][A-Za-z0-9_.-]*\z}) &&
            !reserved.include?(path.delete_prefix("~/.ssh/"))
          raise EvaluationError, "account identity_file must name a private-key file directly under ~/.ssh"
        end

        value, priority = priority_value(identity_secret)
        secret = secret_at(value, :raw, site)
        options[:identity] = {path: path.dup, priority: priority, content: render_file_content(secret, priority)}
      end

      if !authorized_keys.nil? && !authorized_keys_files.nil?
        raise EvaluationError, "authorized_keys and authorized_keys_files are mutually exclusive"
      end

      unless authorized_keys_files.nil?
        paths, priority = priority_value(authorized_keys_files)
        keys = validate.list(paths, "authorized_keys_files", allow_single: true) do |path, label|
          key = workspace_resource_text(path).gsub(/\A[[:space:]]+|[[:space:]]+\z/, "")
          validate.openssh_public_key(key, "#{label} (#{path.inspect})")
        end
      end
      unless authorized_keys.nil?
        values, priority = priority_value(authorized_keys)
        keys = validate.list(values, "authorized_keys", allow_single: true, allow_empty: true) do |key, label|
          validate.openssh_public_key(key, label)
        end
      end
      if keys
        options[:authorization] = {
          path: "~/.ssh/authorized_keys", priority: priority,
          content: file_content(keys.map { |key| key + "\n" }.join, {kind: "literal"}, priority)
        }
      end
      options
    end

    def require_account_authorized_keys
      unless @entry.builtin && @entry.name == "builtin/base" && target_user
        raise EvaluationError, "require_account_authorized_keys is reserved for the built-in base feature"
      end

      @evaluation.require_account_authorized_keys(target_user, source_location, @feature_calls)
    end

    def validate_password_hash(password_hash)
      value, priority = priority_value(password_hash)
      unless String === value && value.valid_encoding? && value.ascii_only? &&
          value.bytesize >= 13 && value.start_with?("$") &&
          value.match?(/\A[\x21-\x39\x3b-\x7e]+\z/)
        raise EvaluationError, "account password_hash must be a valid crypt(3) password hash"
      end

      [value, priority]
    end

    def declare_default_account
      @declaring_default_account = true
      options = {}
      unless dsl_v2?
        options[:nopasswd] = UNSET.equal?(@default_user_nopasswd) ? true : @default_user_nopasswd
      end
      options[:password_hash] = @default_user_password_hash unless UNSET.equal?(@default_user_password_hash)
      account(@default_user, **options)
    ensure
      @declaring_default_account = false
    end
  end
end
