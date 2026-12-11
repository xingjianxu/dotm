scope :system

param :hostname
param :sysctl, merge: :by_key, default: {}
param :timezone
param :extra_config

header = "# Managed by dotm (builtin/system)"

hostname = params[:hostname]
unless hostname.nil?
  validate.domain(hostname, "hostname")
  unless hostname == hostname.downcase && hostname.bytesize <= 64 &&
      hostname.split(".").all? { |label| label.bytesize <= 63 }
    raise "hostname must be a lowercase DNS name of at most 64 bytes, with labels of at most 63 bytes"
  end

  file "/etc/hostname", content: "#{header}\n#{hostname}\n", owner: "root", group: "root", mode: 0o644
  action "apply-system-hostname", watch: "/etc/hostname",
    command: ["/usr/bin/hostnamectl", "--no-ask-password", "--transient", "hostname", ""]
end

ipv4_forwarding = %w[net/ipv4/ip_forward net/ipv4/conf/all/forwarding]
seen = {}
register_key = lambda do |key, label|
  unless key.ascii_only? && key.match?(%r{\A[A-Za-z0-9_][A-Za-z0-9_./-]*\z})
    raise "#{label} requires a literal sysctl key"
  end
  # systemd interchanges the separators when the first separator is a dot.
  path = key[%r{[./]}] == "." ? key.tr("./", "/.") : key
  components = path.split("/", -1)
  if components.size < 2 || components.any? { |part| part.empty? || part == "." || part == ".." }
    raise "#{label} requires a sysctl key with nonempty path components"
  end
  normalized = path.downcase
  raise "#{label}: use hostname: to set kernel.hostname" if normalized == "kernel/hostname"
  normalized = ipv4_forwarding.first if ipv4_forwarding.include?(normalized)
  raise "#{label} has duplicate sysctl key #{key.inspect}" if seen.key?(normalized)

  seen[normalized] = true
  path
end

entries = validate.keyed_entries(params[:sysctl], "sysctl", case_insensitive: false).filter_map do |key, value|
  label = "sysctl #{key.inspect}"
  path = register_key.call(key, label)
  next if value.nil?

  text = case value
  when Integer then value.to_s
  when true then "1"
  when false then "0"
  when String then validate.extra_lines([value], label).first.strip
  else raise "#{label} must be an integer, boolean, single-line string or nil"
  end
  [path, "#{path.tr('./', '/.')} = #{text}"]
end
# Changing IPv4 forwarding can reset related settings.
entries.sort_by! { |path, _| [ipv4_forwarding.include?(path) ? 0 : 1, path] }
paths = entries.map(&:first)
extra = validate.extra_lines(params[:extra_config]).map do |line|
  directive = line.strip
  next line if directive.empty? || directive.start_with?("#")
  next line.sub(/\A([ \t]*);/, '\1#') if directive.start_with?(";")

  key, value = directive.split("=", 2)
  raise "extra_config requires a literal sysctl assignment" if value.nil?

  path = register_key.call(key.strip.delete_prefix("-"), "extra_config")
  if ipv4_forwarding.include?(path.downcase)
    raise "extra_config: configure IPv4 forwarding in sysctl: so it is applied first"
  end

  paths << path
  line
end
unless paths.empty?
  dropin = "/etc/sysctl.d/60-dotm-system.conf"
  content = [header, *entries.map(&:last), *extra].join("\n") + "\n"
  file dropin, content: content, owner: "root", group: "root", mode: 0o644
  load_sysctl = <<~'SH'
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
  if paths.any? { |path| ipv4_forwarding.include?(path) }
    paths |= ipv4_forwarding
  end
  prefixes = paths.map { |path| "--prefix=/#{path}" }
  action "apply-system-sysctl", watch: dropin,
    command: ["/usr/bin/sh", "-eu", "-c", load_sysctl, "dotm-sysctl", "--strict", *prefixes]
end

timezone = params[:timezone]
unless timezone.nil?
  unless String === timezone && timezone.ascii_only? &&
      timezone.match?(%r{\A[A-Za-z0-9_+-]+(?:/[A-Za-z0-9_+-]+)*\z})
    raise "timezone must be a zoneinfo name such as Asia/Shanghai"
  end

  check_zone = <<~'SH'
    if ! test -f "$1" || ! test "$(/usr/bin/head -c 4 -- "$1")" = TZif; then
      printf 'Invalid timezone data for %s\n' "$(/usr/bin/readlink -- "$1")" >&2
      exit 1
    fi
  SH
  symlink "/etc/localtime", to: "/usr/share/zoneinfo/#{timezone}", owner: "root", group: "root",
    validate: ["/usr/bin/sh", "-eu", "-c", check_zone, "dotm-timezone", "%s"]
end
