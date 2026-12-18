def dae_dns_health(value, dns)
  return if value.nil?

  keys = %i[redirect backend local_name expected_address direct_name proxy_name direct_upstream proxy_upstream]
  defaults = { interval: 5, timeout: 2, failure_threshold: 3, recovery_threshold: 3 }
  health = validate.mapping(value, keys + defaults.keys, "dns_health_check", required: keys)
  bind = dns[:bind]
  unless bind && bind[:protocol] == :tcp_udp
    raise "dns_health_check requires dns.bind with a concrete IPv4 address and :tcp_udp"
  end
  dae_health_ipv4(bind[:address], "dns_health_check bind address")

  redirect = health[:redirect]
  redirect = redirect.to_s if Symbol === redirect
  unless String === redirect && redirect.match?(/\A[a-z][a-z0-9_]{0,31}\z/)
    raise "dns_health_check redirect must be a lowercase nftables local_redirect name"
  end
  health[:redirect] = redirect
  backend = IPAddr.new(validate.ip(health[:backend], "dns_health_check backend"))
  raise "dns_health_check backend must be a loopback address" unless backend.loopback?
  health[:backend] = backend.to_s
  health[:expected_address] = dae_health_ipv4(health[:expected_address], "dns_health_check expected_address")

  %i[local_name direct_name proxy_name].each do |key|
    name = validate.domain(health[key], "dns_health_check #{key}").downcase
    limit = key == :local_name ? 253 : 211 # Space for dotm-dae-<32 hexadecimal digits>.
    if name.bytesize > limit || name.split(".").any? { |label| label.bytesize > 63 }
      raise "dns_health_check #{key} exceeds DNS length limits"
    end
    health[key] = name
  end
  if health[:direct_name] == health[:proxy_name]
    raise "dns_health_check direct_name and proxy_name must differ"
  end
  upstreams = validate.keyed_entries(dns.fetch(:upstreams, {}), "dns upstreams", case_insensitive: false)
  %i[direct_upstream proxy_upstream].each do |key|
    name = health[key]
    name = name.to_s if Symbol === name
    unless String === name && upstreams.key?(name)
      raise "dns_health_check #{key} must name an upstream from dns.upstreams"
    end
    health[key] = name
  end
  if upstreams[health[:direct_upstream]] == upstreams[health[:proxy_upstream]]
    raise "dns_health_check direct_upstream and proxy_upstream must have distinct endpoints"
  end
  { interval: 2..3600, timeout: 1..30, failure_threshold: 1..60, recovery_threshold: 1..60 }.each do |key, range|
    number = health.fetch(key, defaults.fetch(key))
    unless Integer === number && range.cover?(number)
      raise "dns_health_check #{key} must be an integer in #{range}"
    end
    health[key] = number
  end
  raise "dns_health_check timeout must be shorter than interval" unless health[:timeout] < health[:interval]

  health
end

def dae_health_ipv4(value, label)
  ip = IPAddr.new(validate.ip(value, label))
  unless ip.ipv4? && !ip.to_i.zero? && !IPAddr.new("224.0.0.0/4").include?(ip) && ip.to_s != "255.255.255.255"
    raise "#{label} must be a concrete unicast IPv4 address"
  end
  ip.to_s
end

def dae_dns_health_rules(health, phase)
  return [] unless health

  %i[direct proxy].map do |kind|
    name = health.fetch(:"#{kind}_name").gsub(".", "[.]")
    match = "qname(regex:'^dotm-dae-[0-9a-f]{32}[.]#{name}[.]?$')"
    upstream = health.fetch(:"#{kind}_upstream")
    phase == :request ? "#{match} -> #{upstream}" : "#{match} && upstream(#{upstream}) -> accept"
  end
end

def dae_dns_health_reset(health)
  "/usr/bin/python -I -B /etc/dae/dotm-dns-health.py reset #{health.fetch(:redirect)}"
end

def dae_dns_health_resources(health, bind)
  script = "/etc/dae/dotm-dns-health.py"
  unit = "dotm-dae-dns-health"
  interval = health[:interval]
  timeout = health[:timeout]
  arguments = [health[:redirect], bind[:address], bind[:port].to_s, health[:backend],
               health[:local_name], health[:expected_address], health[:direct_name], health[:proxy_name],
               interval.to_s, timeout.to_s, health[:failure_threshold].to_s, health[:recovery_threshold].to_s]
  file script, owner: "root", group: "root", mode: 0o644, source: "dns-health.py",
       validate: ["/usr/bin/python", "-I", "-B", "-c", "import sys; compile(open(sys.argv[1], 'rb').read(), sys.argv[1], 'exec')", "%s"]
  systemd.tmpfiles "50-dotm-dae-dns-health.conf" do
    entry "d", "/run/#{unit}", owner: "root", group: "root", mode: "0700"
  end
  systemd.service "#{unit}.service" do
    description "Check dae DNS before forwarding gateway queries"
    after ["dae.service", "systemd-tmpfiles-setup.service"]
    type "oneshot"
    exec_start ["/usr/bin/python", "-I", "-B", script, "probe", *arguments]
    service "TimeoutStartSec" => "#{timeout + 7}s", "TimeoutStopSec" => "2s", "LimitCORE" => "0"
  end
  systemd.timer "#{unit}.timer", enabled: true do
    description "Periodically check the dae DNS path"
    target_unit "#{unit}.service"
    on_active_sec "1s"
    on_unit_active_sec "#{interval}s"
    on_unit_inactive_sec "#{interval}s"
    accuracy_sec "100ms"
    wanted_by "timers.target"
  end
  timer = "/etc/systemd/system/#{unit}.timer"
  action "restart-dae-dns-health-timer", watch: timer, on_install: :skip,
         command: ["/usr/bin/systemctl", "try-restart", "#{unit}.timer"]
  [script, "/etc/systemd/system/#{unit}.service", timer]
end
