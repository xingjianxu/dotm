scope :system

param :package, default: "samba", values: ["samba", nil]
param :interfaces
param :listen_addresses
param :server_name
param :workgroup, default: "WORKGROUP"
param :discovery
param :shares, merge: :by_key, default: {}
param :extra_config

name_pattern = /\A[A-Za-z0-9](?:[A-Za-z0-9-]{0,13}[A-Za-z0-9])?\z/
server_name = params[:server_name]
workgroup = params[:workgroup]
{ server_name: server_name, workgroup: workgroup }.each do |name, value|
  next if name == :server_name && value.nil?

  unless String === value && name_pattern.match?(value)
    raise "#{name} must be a 1–15 character name with letters, digits and hyphens, beginning and ending with a letter or digit"
  end
end
raise "server_name and workgroup must differ" if server_name&.casecmp?(workgroup)

interfaces = []
unless params[:interfaces].nil?
  interfaces = validate.list(params[:interfaces], "interfaces", allow_single: true) do |interface, label|
    unless String === interface && interface.match?(/\A[A-Za-z][A-Za-z0-9_.-]{0,14}\z/)
      raise "#{label} must be a literal interface name"
    end

    interface
  end.sort
end

listen_addresses = []
unless params[:listen_addresses].nil?
  raise "listen_addresses and interfaces cannot be combined" unless interfaces.empty?

  multicast_ranges = %w[224.0.0.0/4 ff00::/8].map { |range| IPAddr.new(range) }
  listen_addresses = validate.list(params[:listen_addresses], "listen_addresses", allow_single: true) do |value, label|
    address = IPAddr.new(validate.ip(value, label))
    if address.to_i.zero? || address.to_s == "255.255.255.255" || address.ipv4_mapped? ||
       (address.ipv6? && address.link_local?) || multicast_ranges.any? { |range| range.include?(address) }
      raise "#{label} must be a unicast address outside the IPv6 link-local and IPv4-mapped ranges"
    end

    # Samba checks interface names before addresses. A host mask forces an
    # exact IPv4 address match even when a device has the same numeric name.
    address.ipv4? ? "#{address}/32" : address.to_s
  end.sort
end

discovery = []
unless params[:discovery].nil?
  discovery = validate.list(params[:discovery], "discovery", allow_single: true) do |mode, label|
    validate.enum(mode, [:wsd, :netbios], label)
  end
end
unless listen_addresses.empty? || discovery.empty?
  raise "listen_addresses requires discovery to be disabled; use interfaces for WSD or NetBIOS"
end

wsd = discovery.include?(:wsd)
netbios = discovery.include?(:netbios)
port(:smb, fixed: 445)
port(:smb_netbios, fixed: [137, 138, 139]) if netbios
port(:smb_wsd, fixed: [3702, 5357]) if wsd

share_entries = validate.keyed_entries(params[:shares], "shares")
params[:shares].each_key do |key|
  name = key.to_s
  unless name.match?(/\A[A-Za-z0-9_-]+\z/) && !%w[global homes printers].include?(name.downcase)
    raise "share #{name.inspect} is not a valid share name"
  end
end

guest_shares = false
share_keys = [:path, :browseable, :writable, :access, :users, :groups]
shares = share_entries.sort.filter_map do |name, value|
  next if value.nil?

  label = "share #{name.inspect}"

  share = validate.mapping(value, share_keys, label, required: [:path])
  path = share[:path]
  unless String === path && path.start_with?("/") && path == path.strip && !path.match?(/[[:cntrl:]%\\]/)
    raise "#{label} path must be a literal absolute path without outer whitespace, control characters, percent signs or backslashes"
  end
  # Samba folds runs of ASCII spaces into one space when loading the file.
  raise "#{label} path cannot contain consecutive spaces" if path.include?("  ")
  # Samba normalizes parent components before resolving directory symlinks.
  raise "#{label} path cannot contain '..' components" if path.split("/").include?("..")

  access = validate.enum(share.fetch(:access, :authenticated), [:authenticated, :guest], "#{label} access")
  browseable = validate.bool(share.fetch(:browseable, true), "#{label} browseable")
  writable = validate.bool(share.fetch(:writable, false), "#{label} writable")
  lines = [
    "[#{name}]",
    "path = #{path}",
    "browseable = #{browseable ? 'yes' : 'no'}",
    "read only = #{writable ? 'no' : 'yes'}"
  ]

  if access == :guest
    raise "#{label} users and groups require access: :authenticated" if share.key?(:users) || share.key?(:groups)

    guest_shares = true
    lines.concat ["guest ok = yes", "guest only = yes"]
  else
    principals = [:users, :groups].flat_map do |key|
      next [] unless share.key?(key)

      validate.list(share[key], "#{label} #{key}", allow_single: true) do |entry, entry_label|
        name = validate.unix_name(entry, entry_label)
        key == :groups ? "+#{name}" : name
      end.sort
    end
    raise "#{label} requires users or groups" if principals.empty?

    lines.concat ["guest ok = no", "valid users = #{principals.join(' ')}"]
  end
  lines
end

allowed_extras = ["server string", "log level", "max log size"].to_h { |key| [key.delete(" "), key] }
used_extras = {}
extra_lines = validate.extra_lines(params[:extra_config], "extra_config").map do |line|
  line = line.strip
  raise "extra_config cannot use line continuations" if line.end_with?("\\")
  next line if line.empty? || line.start_with?("#", ";")

  key, separator, value = line.partition("=")
  key = allowed_extras[key.downcase.delete(" \t")]
  if separator.empty? || key.nil?
    raise "extra_config permits only server string, log level and max log size assignments"
  end
  raise "extra_config contains duplicate #{key.inspect}" if used_extras[key]

  value = value.strip
  if key == "log level" && !value.match?(/\A(?:[0-9]|10)\z/)
    raise "extra_config log level must be a decimal integer from 0 to 10"
  end

  used_extras[key] = true
  "#{key} = #{value}"
end

bindings = if !listen_addresses.empty?
  (%w[127.0.0.1/32 ::1] + listen_addresses).uniq
elsif !interfaces.empty?
  # The systemd launcher supplies numeric addresses on top of this safe fallback.
  %w[127.0.0.1/32 ::1]
else
  []
end
header = "# Managed by dotm (builtin/network/smbd)"
global = [
  "[global]",
  "server role = standalone server",
  "security = user",
  "workgroup = #{workgroup}",
  "server min protocol = SMB2_02",
  "smb ports = #{netbios ? '445 139' : '445'}",
  "disable netbios = #{netbios ? 'no' : 'yes'}",
  "map to guest = #{guest_shares ? 'Bad User' : 'Never'}",
  "server signing = #{guest_shares ? 'auto' : 'mandatory'}",
  "guest account = nobody",
  "invalid users = root",
  "load printers = no",
  "disable spoolss = yes",
  "usershare max shares = 0",
  "registry shares = no",
  "bind interfaces only = #{bindings.empty? ? 'no' : 'yes'}"
]
global << "interfaces = #{bindings.join(' ')}" unless bindings.empty?
global << "netbios name = #{server_name}" unless server_name.nil?

config_path = "/etc/samba/smb.conf"
segments = [global] + shares
segments << (["[global]"] + extra_lines) unless extra_lines.empty?
config = header + "\n" + segments.map { |segment| segment.join("\n") }.join("\n\n") + "\n"
unless params[:package].nil?
  packages(*([params[:package]] + (wsd ? ["wsdd"] : [])))
end
file config_path, content: config, owner: "root", group: "root", mode: 0o644,
     validate: ["/usr/bin/testparm", "-s", "%s"]

samba_units = { "smb.service" => ["smbd", "$SMBDOPTIONS"] }
samba_units["nmb.service"] = ["nmbd", "$NMBDOPTIONS"] if netbios
watched = [config_path]

launcher_path = "/etc/samba/dotm-smbd-interfaces.sh"
unless interfaces.empty?
  launcher = <<~'SH'
    set -eu
    daemon="$1"
    shift
    addresses="127.0.0.1/32 ::1"
    test -x /usr/bin/ip
    for interface in INTERFACES_PLACEHOLDER; do
      records=$(/usr/bin/ip -o address show up dev "$interface" 2>/dev/null) || continue
      selected=$(printf '%s\n' "$records" | /usr/bin/awk '
        $3 == "inet" || ($3 == "inet6" && $6 != "link") {
          sub(/\/.*/, "", $4)
          printf "%s ", $4
        }
      ')
      addresses="$addresses $selected"
    done
    exec "$daemon" --foreground --no-process-group "$@" --option="interfaces=$addresses"
  SH
  launcher = launcher.sub("INTERFACES_PLACEHOLDER", (interfaces - ["lo"]).join(" "))
  file launcher_path, content: "#{header}\n#{launcher}", owner: "root", group: "root", mode: 0o644
  watched << launcher_path
end

samba_units.each do |unit, (daemon, options)|
  path = "/etc/systemd/system/#{unit}.d/50-dotm-config.conf"
  # Rewrite the drop-in when leaving interface mode so a retained launcher
  # cannot override the native smb.conf bindings.
  lines = [header, "[Service]"]
  unless interfaces.empty?
    lines.concat ["ExecStart=", "ExecStart=/bin/sh #{launcher_path} /usr/bin/#{daemon} #{options}"]
  end
  file path, content: lines.join("\n") + "\n", owner: "root", group: "root", mode: 0o644
  watched << path
end

systemd.enable(*samba_units.keys)
systemd.disable "nmb.service" unless netbios
action "restart-smbd",
       watch: watched,
       on_install: :skip, command: ["/bin/sh", "-ec", "/usr/bin/testparm -s #{config_path} >/dev/null && exec /usr/bin/systemctl try-restart #{samba_units.keys.join(' ')}"]

if wsd
  dropin_path = "/etc/systemd/system/wsdd.service.d/50-dotm-config.conf"
  # Retain the packaged service's chroot and other unit settings.
  args = ["/usr/bin/wsdd", "--shortlog", "--chroot=/run/wsdd", "--workgroup", workgroup]
  args.concat ["--hostname", server_name] unless server_name.nil?
  interfaces.each { |interface| args.concat ["--interface", interface] }
  dropin = [header, "[Service]", "ExecStart=", "ExecStart=#{args.join(' ')}"].join("\n") + "\n"
  file dropin_path, content: dropin, owner: "root", group: "root", mode: 0o644
  systemd.enable "wsdd.service"
  action "restart-wsdd", watch: dropin_path, on_install: :skip, command: ["/usr/bin/systemctl", "try-restart", "wsdd.service"]
else
  systemd.disable "wsdd.service"
end
