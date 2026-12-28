module Dotm
  module Sysctl
    MODULE = "system/sysctl"
    PATH = "/etc/sysctl.d/60-dotm-system.conf"
    FORWARDING = %w[net/ipv4/ip_forward net/ipv4/conf/all/forwarding].freeze
    LEGACY_DEFAULTS = {
      "net.ipv4.ip_forward" => true,
      "net.ipv4.conf.all.send_redirects" => false
    }.freeze

    module_function

    def forwarded_parameters(entry, versioned)
      versioned && entry.name == "builtin/system/base" ? [:sysctl, :extra_config] : []
    end

    def key_path(key, label)
      unless key.ascii_only? && key.match?(%r{\A[A-Za-z0-9_][A-Za-z0-9_./-]*\z})
        raise EvaluationError, "#{label} requires a literal sysctl key"
      end

      # systemd interchanges the separators when the first separator is a dot.
      path = key[%r{[./]}] == "." ? key.tr("./", "/.") : key
      components = path.split("/", -1)
      if components.size < 2 || components.any? { |part| part.empty? || part == "." || part == ".." }
        raise EvaluationError, "#{label} requires a sysctl key with nonempty path components"
      end
      if path.casecmp?("kernel/hostname")
        raise EvaluationError, "#{label}: use system/base hostname: to set kernel.hostname"
      end

      path
    end

    def identity(path)
      normalized = path.downcase
      FORWARDING.include?(normalized) ? FORWARDING.first : normalized
    end

    def merge_keys(values, location)
      keys = {}
      values.to_h do |raw_key, value|
        path = key_path(raw_key.to_s, "#{location}: sysctl #{raw_key.inspect}")
        key = identity(path)
        if keys.key?(key)
          raise EvaluationError, "#{location}: duplicate sysctl keys #{keys.fetch(key).inspect} and #{raw_key.inspect}"
        end
        keys[key] = raw_key
        path = FORWARDING.first if FORWARDING.include?(key)
        [key, [path, value]]
      end
    end

    def render(validator, settings, extra_config, legacy: false)
      defaults = legacy ? LEGACY_DEFAULTS : {}
      header = "# Managed by dotm (builtin/#{legacy ? "system/base" : MODULE})"
      seen = {}
      entries = validator.keyed_entries(settings, "sysctl", case_insensitive: false).filter_map do |key, value|
        label = "sysctl #{key.inspect}"
        path = key_path(key, label)
        normalized = identity(path)
        raise EvaluationError, "#{label} has duplicate sysctl key #{key.inspect}" if seen.key?(normalized)

        seen[normalized] = true
        next if value.nil?

        text = case value
        when Integer then value.to_s
        when true then "1"
        when false then "0"
        when String then validator.extra_lines([value], label).first.strip
        else raise EvaluationError, "#{label} must be an integer, boolean, single-line string or nil"
        end
        [path, "#{path.tr('./', '/.')} = #{text}"]
      end
      defaults.each do |key, value|
        path = key_path(key, "sysctl #{key.inspect}")
        normalized = identity(path)
        next if seen.key?(normalized)

        seen[normalized] = true
        entries << [path, "#{path.tr('./', '/.')} = #{value ? '1' : '0'}"]
      end

      # Changing IPv4 forwarding can reset related settings.
      entries.sort_by! { |path, _| [FORWARDING.include?(path) ? 0 : 1, path] }
      paths = entries.map(&:first)
      extra = validator.extra_lines(extra_config).map do |line|
        directive = line.strip
        next line if directive.empty? || directive.start_with?("#")
        next line.sub(/\A([ \t]*);/, '\1#') if directive.start_with?(";")

        key, value = directive.split("=", 2)
        raise EvaluationError, "extra_config requires a literal sysctl assignment" if value.nil?

        raw_key = key.strip.delete_prefix("-")
        path = key_path(raw_key, "extra_config")
        normalized = identity(path)
        if FORWARDING.include?(normalized)
          raise EvaluationError, "extra_config: configure IPv4 forwarding in sysctl: so it is applied first"
        end
        raise EvaluationError, "extra_config has duplicate sysctl key #{raw_key.inspect}" if seen.key?(normalized)

        seen[normalized] = true
        paths << path
        line
      end
      return if paths.empty?

      paths |= FORWARDING if paths.any? { |path| FORWARDING.include?(path) }
      prefixes = paths.map { |path| "--prefix=/#{path}" }
      content = [header, *entries.map(&:last), *extra].join("\n") + "\n"
      [content, ["/usr/bin/sh", "-eu", "-c", LOAD, "dotm-sysctl", "--strict", *prefixes]]
    end

    LOAD = <<~'SH'.freeze
      for option do
        case "$option" in
          --prefix=*)
            prefix=${option#--prefix=}
            if test -d "/proc/sys$prefix"; then
              printf 'Expected a sysctl parameter, found directory /proc/sys%s\n' "$prefix" >&2
              exit 1
            fi
            ;;
        esac
      done
      exec /usr/lib/systemd/systemd-sysctl "$@"
    SH
  end
end
