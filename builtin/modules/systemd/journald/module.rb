scope :system

param :storage, values: [nil, :auto, :persistent, :volatile]
param :system_max_use_mib
param :runtime_max_use_mib
param :max_retention_sec
param :extra_config

# systemd parses sizes as uint64 bytes and durations as uint64 microseconds.
max_uint64 = (1 << 64) - 1
max_mib = max_uint64 / (1 << 20)
max_seconds = max_uint64 / 1_000_000

limits = {
  system_max_use_mib: ["SystemMaxUse", 1..max_mib, "M"],
  runtime_max_use_mib: ["RuntimeMaxUse", 1..max_mib, "M"],
  max_retention_sec: ["MaxRetentionSec", 0..max_seconds, ""]
}
storage = params[:storage]
lines = []
lines << "Storage=#{storage}" unless storage.nil?
limits.each do |name, (key, range, suffix)|
  value = params[name]
  next if value.nil?

  unless Integer === value && range.cover?(value)
    raise "#{name} must be an integer in #{range}"
  end
  lines << "#{key}=#{value}#{suffix}"
end

managed = ["Storage", *limits.values.map(&:first)].map(&:downcase)
allowed = {
  "Compress" => %w[yes no],
  "SplitMode" => %w[uid none],
  "RateLimitIntervalSec" => 0..max_seconds,
  "RateLimitBurst" => 0..((1 << 32) - 1)
}
seen = {}
extra = validate.extra_lines(params[:extra_config]).map do |line|
  # systemd's configuration reader rejects lines reaching LONG_LINE_MAX.
  raise "extra_config lines must be shorter than 1 MiB" if line.bytesize >= 1 << 20
  directive = line.strip
  raise "extra_config does not support line continuations" if directive.end_with?("\\")
  next line if directive.empty? || directive.start_with?("#", ";")

  key, value = directive.split("=", 2).map(&:strip)
  raise "extra_config requires a Journal assignment" if value.nil?

  normalized = key.downcase
  raise "extra_config cannot set managed directive #{key.inspect}" if managed.include?(normalized)
  raise "extra_config has duplicate directive #{key.inspect}" if seen.key?(normalized)

  label = "extra_config #{key.inspect}"
  type = allowed[key]
  case type
  when Array
    validate.enum(value, type, label)
  when Range
    # Restrict inputs to decimal digits, then normalize for systemd's parser.
    unless value.match?(/\A[0-9]+\z/) && type.cover?(value.to_i)
      raise "#{label} must be an integer in #{type}"
    end
    value = value.to_i.to_s
  else
    raise "#{label} is not an allowed Journal directive"
  end

  seen[normalized] = true
  "#{key}=#{value}"
end

unless lines.empty? && seen.empty?
  dropin = "/etc/systemd/journald.conf.d/60-dotm-journald.conf"
  content = ["# Managed by dotm (builtin/systemd/journald)", "[Journal]", *lines, *extra].join("\n") + "\n"
  file dropin, content: content, owner: "root", group: "root", mode: 0o644

  command = if storage == :persistent
    ["/usr/bin/sh", "-ec", "/usr/bin/systemctl restart systemd-journald.service\n/usr/bin/journalctl --flush"]
  else
    ["/usr/bin/systemctl", "restart", "systemd-journald.service"]
  end
  action "restart-journald", watch: dropin, on_install: :skip, command: command
end
