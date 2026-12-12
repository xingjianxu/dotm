scope :system

param :users, merge: :by_key, default: {}

account_fields = [:comment, :system, :uid, :primary_group, :home, :create_home, :move_home, :linger, :locked]
allowed_keys = account_fields + [:groups, :groups_mode, :remove_groups, :shell, :shell_on_withdrawal, :password_hash_secret]

validate.keyed_entries(params[:users], "users", case_insensitive: false).sort.each do |name, entry|
  next if entry.nil?

  validate.unix_name(name, "users account name")
  label = "users #{name.inspect}"
  entry = validate.mapping(entry, allowed_keys, label)
  options = entry.slice(*account_fields).compact

  mode = entry[:groups_mode]
  unless mode.nil?
    options[:groups_mode] = validate.enum(mode, [:append, :exact], "#{label} groups_mode")
  end
  [:groups, :remove_groups].each do |key|
    value = entry[key]
    next if value.nil?

    if key == :remove_groups && mode == :exact
      raise "#{label} remove_groups cannot be used with groups_mode: :exact"
    end
    options[key] = validate.list(value, "#{label} #{key}", allow_single: true, allow_empty: mode == :exact) do |group, item|
      validate.unix_name(group, item)
    end
  end

  if options.key?(:move_home) && !options.key?(:home)
    raise "#{label} move_home requires home"
  end

  shell, withdrawal = entry.values_at(:shell, :shell_on_withdrawal)
  if !withdrawal.nil? && !(String === shell)
    raise "#{label} shell_on_withdrawal requires a shell path"
  end
  if shell == :nologin
    options[:nologin] = true
  elsif !shell.nil? && !(String === shell)
    raise "#{label} shell must be an absolute path, :nologin or nil"
  end

  unless entry[:password_hash_secret].nil?
    secret_name = validate.secret_name(entry[:password_hash_secret], "#{label} password_hash_secret")
    options[:password_hash] = secret(secret_name, scope: :system)
  end
  account(name, **options)
  if entry.key?(:shell) && shell != :nologin
    for_user(name) { login_shell(shell, on_withdrawal: withdrawal) }
  end
end
