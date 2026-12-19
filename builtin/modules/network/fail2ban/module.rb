scope :system

param :package, default: "fail2ban", values: ["fail2ban", nil]
param :sshd, merge: :by_key, default: {}
param :extra_config

validate.keyed_entries(params[:sshd], "sshd")
sshd = validate.mapping(params[:sshd], [:enabled, :ports, :ignore_ips, :max_retry, :findtime_sec, :bantime_sec], "sshd")
enabled = validate.enum(sshd[:enabled], [nil, true, false], "sshd enabled")
ports = unless sshd[:ports].nil?
  validate.list(sshd[:ports], "sshd ports", allow_single: true) do |port, label|
    validate.port(port, label)
  end
end
ignore_ips = unless sshd[:ignore_ips].nil?
  validate.list(sshd[:ignore_ips], "sshd ignore_ips", allow_single: true) do |value, label|
    address, prefix = String === value ? value.split("/", 2) : [value, nil]
    ip = IPAddr.new(validate.ip(address, label))
    next ip.native.to_s if prefix.nil? && ip.ipv4_mapped?
    next ip.to_s if prefix.nil?

    max_prefix = ip.ipv4? ? 32 : 128
    unless prefix.match?(/\A[0-9]{1,3}\z/) && prefix.to_i <= max_prefix
      raise "#{label} must have a CIDR prefix in 0..#{max_prefix}"
    end
    bits = prefix.to_i
    if ip.ipv4_mapped? && bits >= 96
      ip = ip.native
      bits -= 96
    end
    network = ip.mask(bits)
    literal = network.to_s
    literal = network.to_string if network.ipv6? && literal.include?(".")
    "#{literal}/#{bits}"
  end
end
ignored = (["127.0.0.0/8", "::1"] + (ignore_ips || [])).uniq

settings = {
  max_retry: ["maxretry", 5],
  findtime_sec: ["findtime", 600],
  bantime_sec: ["bantime", 600]
}
limits = settings.map do |field, (key, fallback)|
  value = sshd[field].nil? ? fallback : sshd[field]
  unless Integer === value && (1..2_147_483_647).cover?(value)
    raise "sshd #{field} must be an integer in 1..2147483647"
  end
  "#{key} = #{value}"
end

extra_keys = {}
extra = validate.extra_lines(params[:extra_config], "extra_config").map do |line|
  line = line.strip
  next line if line.empty? || line.start_with?("#", ";")

  key, value = line.split("=", 2).map(&:strip)
  key = key.downcase
  raise "extra_config contains duplicate #{key.inspect}" if extra_keys[key]

  valid = case key
  when "bantime.increment"
    ["true", "false"].include?(value)
  when "bantime.maxtime"
    value&.match?(/\A[0-9]{1,10}\z/) && (1..2_147_483_647).cover?(value.to_i)
  end
  raise "extra_config only accepts bantime.increment (true or false) and bantime.maxtime (positive seconds)" unless valid

  extra_keys[key] = true
  value = value.to_i if key == "bantime.maxtime"
  "#{key} = #{value}"
end

unless params[:package].nil?
  packages params[:package]
  packages "nftables" if enabled
end
systemd.enable "fail2ban.service"

unless enabled.nil?
  header = "# Managed by dotm (builtin/network/fail2ban)"
  jail_path = "/etc/fail2ban/jail.d/50-dotm-sshd.local"
  helper_path = "/etc/fail2ban/jail.d/dotm-sshd.sh"
  service_path = "/etc/systemd/system/fail2ban.service.d/50-dotm-sshd.conf"
  helper = template("sshd.sh")
  automatic = enabled && ports.nil?
  lines = [header]
  lines.concat ["[INCLUDES]", "before = /run/fail2ban/dotm-sshd-ports.local", ""] if automatic
  lines.concat ["[sshd]", "enabled = #{enabled}"]
  if enabled
    lines.concat [
      "backend = systemd",
      'filter = sshd[mode=normal, _daemon="sshd(?:-session|-auth)?"]',
      "journalmatch = _SYSTEMD_UNIT=sshd.service",
      "usedns = no",
      "ignoreself = true",
      "ignoreip = #{ignored.join(' ')}",
      "port = #{automatic ? '%(dotm_sshd_ports)s' : ports.sort.join(',')}",
      *limits,
      'action = nftables[type=multiport, name=sshd, port="%(port)s", protocol=tcp]',
      *extra
    ]
  end

  file jail_path, content: lines.join("\n") + "\n", owner: "root", group: "root", mode: 0o644,
       validate: ["/bin/sh", "-ec", helper, "sh", "validate", "%s"]
  dropin = [header, "[Service]"]
  watched = [jail_path, service_path]
  if automatic
    file helper_path, content: helper, owner: "root", group: "root", mode: 0o644
    dropin.concat [
      "ExecStartPre=/bin/sh #{helper_path} start",
      "ExecReload=",
      "ExecReload=/bin/sh #{helper_path} reload"
    ]
    watched.concat [helper_path, "/etc/ssh/sshd_config"]
    command = ["/bin/sh", helper_path, "apply"]
  else
    # Remove the automatic overrides even if the operator defers file withdrawal.
    command = ["/bin/sh", "-ec", helper, "sh", "apply-native"]
  end
  file service_path, content: dropin.join("\n") + "\n", owner: "root", group: "root", mode: 0o644
  action "reload-fail2ban", watch: watched, on_install: :skip, command: command
end
