scope :system

tools = %w[bind btop inetutils iperf3 lm_sensors nmap smartmontools usbutils wget]
param :package, merge: :set, default: tools
param :hostname
param :sysctl, merge: :by_key, default: {}
param :timezone
param :extra_config
param :locale, merge: :by_key, default: {}
param :locale_gen
param :vconsole, merge: :by_key, default: {}
param :hosts, merge: :by_key, default: {}
param :kernel_modules

requested = params[:package]
unless requested.nil?
  requested.each { |name| validate.enum(name, tools, "package entry") }
  packages requested
end

header = "# Managed by dotm (builtin/system/base)"

hostname = params[:hostname]
unless hostname.nil?
  validate.domain(hostname, "hostname")
  unless hostname == hostname.downcase && hostname.bytesize <= 64 &&
      hostname.split(".").all? { |label| label.bytesize <= 63 }
    raise "hostname must be a lowercase DNS name of at most 64 bytes, with labels of at most 63 bytes"
  end

  file "/etc/hostname", content: "#{header}\n#{hostname}\n", owner: "root", group: "root", mode: 0o644
  action "apply-system-hostname", watch: "/etc/hostname",
    on_install: :skip, command: ["/usr/bin/hostnamectl", "--no-ask-password", "--transient", "hostname", ""]
end

default_sysctl = {
  "net.ipv4.ip_forward" => true,
  "net.ipv4.conf.all.send_redirects" => false,
}
ipv4_forwarding = %w[net/ipv4/ip_forward net/ipv4/conf/all/forwarding]
seen = {}
normalize_key = lambda do |key, label|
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
  [path, normalized]
end
register_key = lambda do |key, label|
  path, normalized = normalize_key.call(key, label)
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
default_sysctl.each do |key, value|
  label = "sysctl #{key.inspect}"
  path, normalized = normalize_key.call(key, label)
  next if seen.key?(normalized)

  seen[normalized] = true
  entries << [path, "#{path.tr('./', '/.')} = #{value ? '1' : '0'}"]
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

  raw_key = key.strip.delete_prefix("-")
  path, normalized = normalize_key.call(raw_key, "extra_config")
  if ipv4_forwarding.include?(path.downcase)
    raise "extra_config: configure IPv4 forwarding in sysctl: so it is applied first"
  end
  raise "extra_config has duplicate sysctl key #{raw_key.inspect}" if seen.key?(normalized)

  seen[normalized] = true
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
    on_install: :skip, command: ["/usr/bin/sh", "-eu", "-c", load_sysctl, "dotm-sysctl", "--strict", *prefixes]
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

locale_conf = "/etc/locale.conf"
locale_gen = "/etc/locale.gen"
system_locale_names = %w[C POSIX C.UTF-8]
locale_name = lambda do |value, label|
  return "C.UTF-8" if value == "C.utf8"
  return value if system_locale_names.include?(value)
  if String === value && value.ascii_only?
    match = /\A([a-z][a-z0-9]*(?:_[A-Z0-9]+)?)\.(?:UTF-8|utf8)(@[a-zA-Z][a-zA-Z0-9_-]*)?\z/.match(value)
    return "#{match[1]}.UTF-8#{match[2]}" if match
  end
  raise "#{label} must be a UTF-8 locale name such as en_US.UTF-8"
end
locale_keys = { lang: "LANG", lc_time: "LC_TIME", lc_messages: "LC_MESSAGES" }
locale_settings = validate.mapping(params[:locale], locale_keys.keys, "locale")
locale_lines = locale_keys.filter_map do |key, name|
  value = locale_settings[key]
  next if value.nil?
  "#{name}=#{locale_name.call(value, "locale #{key}")}"
end

gen = params[:locale_gen]
locales = unless gen.nil?
  validate.list(gen, "locale_gen", allow_single: true) do |value, label|
    name = locale_name.call(value, label)
    raise "#{label} must specify a locale generated by glibc" if system_locale_names.include?(name)
    name
  end.sort
end
if locales
  missing = locale_lines.map { |line| line.split("=", 2).last }.uniq - system_locale_names - locales
  raise "locale_gen must include every configured locale: #{missing.join(', ')}" unless missing.empty?
end

unless locale_lines.empty? && locales.nil?
  locale_script = template("locale.sh")
  locale_command = ["/usr/bin/sh", "-eu", "-c", locale_script, "dotm-locale"]
  unless locale_lines.empty?
    file locale_conf, content: ([header] + locale_lines).join("\n") + "\n",
      owner: "root", group: "root", mode: 0o644,
      validate: [*locale_command, "check-config", "%s", *locales]
  end
  if locales
    package_config locale_gen, package: "glibc",
      content: ([header] + locales.map { |name| "#{name} UTF-8" }).join("\n") + "\n",
      validate: [*locale_command, "check-list", "%s"]
    watches = locale_lines.empty? ? [locale_gen] : [locale_gen, locale_conf]
    action "generate-system-locales", watch: watches, timeout: 600,
      on_install: :run, command: [*locale_command, "generate"]
  end
end

console_fields = { keymap: "KEYMAP", font: "FONT" }
console_values = validate.mapping(params[:vconsole], console_fields.keys, "vconsole")
console_lines = console_fields.filter_map do |key, setting|
  value = console_values[key]
  next if value.nil?
  unless String === value && value.ascii_only? && value.match?(/\A[A-Za-z0-9_][A-Za-z0-9_.+-]*\z/)
    raise "vconsole #{key} must be an installed name"
  end
  "#{setting}=#{value}"
end
unless console_lines.empty?
  path = "/etc/vconsole.conf"
  file path, content: ([header] + console_lines).join("\n") + "\n",
    owner: "root", group: "root", mode: 0o644,
    validate: ["/usr/bin/sh", "-eu", "-c", template("vconsole.sh"), "dotm-vconsole", "%s"]
  action "apply-system-vconsole", watch: path,
    on_install: :skip, command: ["/usr/bin/systemctl", "restart", "systemd-vconsole-setup.service"]
end

host_addresses = {}
host_names = {}
loopbacks = %w[127.0.0.1 ::1]
host_lines = validate.keyed_entries(params[:hosts], "hosts").filter_map do |key, value|
  label = "hosts #{key.inspect}"
  address = IPAddr.new(validate.ip(key, label))
  address = address.native if address.ipv4_mapped?
  canonical = address.to_s
  raise "#{label} is a reserved or duplicate address" if loopbacks.include?(canonical) || host_addresses.key?(canonical)
  host_addresses[canonical] = true
  next if value.nil?

  entry = validate.mapping(value, [:name, :aliases], label, required: [:name])
  names = [entry.fetch(:name)]
  unless entry[:aliases].nil?
    names.concat(validate.list(entry[:aliases], "#{label} aliases", allow_single: true, uniq: false))
  end
  names = names.map do |name|
    validate.domain(name, "#{label} name")
    normalized = name.downcase
    reserved = normalized.match?(/\Alocalhost[46]?(?:\.|\z)/) ||
      %w[ip6-localhost ip6-loopback].include?(normalized)
    name_key = [address.family, normalized]
    if reserved || host_names.key?(name_key)
      raise "#{label} has a reserved or duplicate name #{normalized.inspect}"
    end
    host_names[name_key] = true
    normalized
  end
  [address, ([canonical] + names).join(" ")]
end
unless host_lines.empty?
  lines = host_lines.sort_by { |address, _| [address.ipv4? ? 0 : 1, address.to_i] }.map(&:last)
  package_config "/etc/hosts", package: "filesystem",
    content: ([header] + loopbacks.map { |ip| "#{ip} localhost" } + lines).join("\n") + "\n"
end

modules = params[:kernel_modules]
unless modules.nil?
  names = validate.list(modules, "kernel_modules", allow_single: true) do |name, label|
    unless String === name && name.ascii_only? && name.match?(/\A[A-Za-z0-9_][A-Za-z0-9_-]*\z/)
      raise "#{label} must be a literal kernel module name"
    end
    name.tr("-", "_")
  end
  check_modules = <<~'SH'
    candidate=$1
    shift
    if [ "${DOTM_INSTALL_MODE:-}" = 1 ]; then
      for directory in /usr/lib/modules/*; do
        pkgbase="$directory/pkgbase"
        image="$directory/vmlinuz"
        if ! test -e "$pkgbase" && ! test -L "$pkgbase" &&
           ! test -e "$image" && ! test -L "$image"; then
          continue
        fi
        release=${directory##*/}
        case "$release" in
          *[!A-Za-z0-9_.+-]*)
            printf 'Invalid target kernel release: %s\n' "$release" >&2
            exit 1 ;;
        esac
        if test -L "$directory" || test -L "$pkgbase" || test -L "$image" ||
           ! test -f "$pkgbase" || ! test -s "$pkgbase" ||
           ! test -f "$image" || ! test -s "$image"; then
          printf 'Incomplete target kernel installation: %s\n' "$release" >&2
          exit 1
        fi
        set -- "$@" "$release"
      done
      if [ "$#" -eq 0 ]; then
        printf 'No installed target kernel found for module validation\n' >&2
        exit 1
      fi
    fi
    while IFS= read -r module || test -n "$module"; do
      case "$module" in
        ''|'#'*) continue ;;
        *[!A-Za-z0-9_]*)
          printf 'Invalid kernel module name: %s\n' "$module" >&2
          exit 1 ;;
      esac
      if [ "$#" -eq 0 ]; then
        /usr/bin/modinfo --modname -F name -- "$module" >/dev/null
      else
        for release do
          /usr/bin/modinfo --modname -F name -k "$release" -- "$module" >/dev/null
        done
      fi
    done < "$candidate"
  SH
  file "/etc/modules-load.d/60-dotm-system.conf", content: ([header] + names).join("\n") + "\n",
    owner: "root", group: "root", mode: 0o644,
    validate: ["/usr/bin/sh", "-eu", "-c", check_modules, "dotm-kernel-modules", "%s"]
end
