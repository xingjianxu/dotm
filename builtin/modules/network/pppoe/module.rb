scope :system

param :package, default: "ppp", values: ["ppp", nil]
param :name, default: "pppoe"
param :interface, required: true
param :ifname, default: "ppp0"
param :username
param :username_secret
param :password_secret, required: true
param :enabled, default: true
param :restart_on_change, default: false
param :mtu, default: 1492
param :mru, default: 1492
param :auth, default: :auto, values: [:auto, :pap, :chap, :mschap, :mschap_v2]
param :persist, default: true
param :holdoff, default: 10
param :maxfail, default: 0
param :lcp_echo_interval, default: 30
param :lcp_echo_failure, default: 4
param :lcp_echo_adaptive, default: true
param :service_name
param :ac_name
param :padi_timeout, default: 5
param :padi_attempts, default: 3
param :default_route, default: true
param :route_metric, default: 600
param :use_peer_dns, default: :none, values: [:none, :system, :file, false, true]
param :ipv6, default: true
param :dhcpv6_pd
param :extra_config

def pppoe_peer_name(value)
  unless String === value && value.ascii_only? && value.match?(/\A[A-Za-z0-9][A-Za-z0-9_.]{0,63}\z/)
    raise "name must be 1..64 ASCII letters, digits, underscores or dots starting with a letter or digit (hyphens are disallowed because ppp@.service unescapes %I)"
  end
  value
end

def pppoe_interface_name(value, label)
  unless String === value && value.ascii_only? && value.match?(/\A[A-Za-z0-9_.-]{1,15}\z/) && !%w[. .. lo].include?(value)
    raise "#{label} must be a Linux interface name other than . or .. or lo"
  end
  value
end

def pppoe_integer(value, label, range)
  raise "#{label} must be an integer in #{range}" unless Integer === value && range.cover?(value)

  value
end

def pppoe_word(value, label)
  text = value.dup.force_encoding(Encoding::UTF_8) if String === value
  unless text&.valid_encoding? && (1..255).cover?(text.bytesize) && !text.match?(/[[:cntrl:]]/)
    raise "#{label} must be nonempty UTF-8 text of at most 255 bytes without control characters"
  end
  '"' + text.gsub(/["\\]/) { |char| "\\#{char}" } + '"'
end

def pppoe_extra_lines(value, ipv6)
  numeric = %w[lcp ipcp ipv6cp].product(%w[restart max-configure max-terminate max-failure])
    .map { |parts| parts.join("-") }
  flags = %w[noipdefault noccp novj nopcomp noaccomp]
  seen = {}
  validate.extra_lines(value).map do |line|
    line = line.strip
    next line if line.empty? || line.start_with?("#")

    name, argument = line.split(/[ \t]+/, 2)
    allowed = (flags.include?(name) && argument.nil?) ||
      (numeric.include?(name) && argument&.match?(/\A[1-9][0-9]{0,9}\z/) && argument.to_i <= 2_147_483_647)
    raise "extra_config accepts only documented PPP negotiation and compression options" unless allowed
    raise "extra_config #{name} requires ipv6: true" if name.start_with?("ipv6cp-") && !ipv6
    raise "extra_config contains duplicate #{name}" if seen[name]

    seen[name] = true
    argument.nil? ? name : "#{name} #{argument}"
  end
end

def pppoe_pd_downstream(value, interface, ifname)
  label = "dhcpv6_pd downstream"
  downstream = validate.keyed_entries(value, label, case_insensitive: false)
  raise "#{label} must not be empty" if downstream.empty?
  raise "#{label} interface names must be strings" unless value.keys.all? { |name| String === name }

  downstream.each do |name, index|
    pppoe_interface_name(name, "#{label} interface")
    raise "#{label} interface must differ from interface and ifname" if [interface, ifname].include?(name)

    pppoe_integer(index, "#{label} subnet index for #{name}", 0..4_294_967_295)
  end
  raise "#{label} subnet indexes must be unique" unless downstream.values.uniq.size == downstream.size

  downstream.sort.to_h
end

def pppoe_dhcpv6_pd(value, ipv6, interface, ifname, peer_name, peer_unit)
  state_directory = "dotm-pppoe-#{peer_name}-pd"
  unit = "#{state_directory}.service"
  if value.nil?
    # Keep this effective even when an earlier apply's files are retained.
    systemd.disable unit
    return
  end

  raise "dhcpv6_pd requires ipv6: true" unless ipv6

  pd = validate.mapping(value, [:downstream, :package], "dhcpv6_pd", required: [:downstream])
  package = pd.fetch(:package, "dhcpcd")
  raise 'dhcpv6_pd package must be "dhcpcd" or nil' unless package.nil? || package == "dhcpcd"

  downstream = pppoe_pd_downstream(pd.fetch(:downstream), interface, ifname)
  interfaces = [ifname, *downstream.keys]
  assignments = downstream.map { |name, index| "#{name}/#{index}/64/1" }
  packages package if package

  config = "/etc/ppp/dotm-#{peer_name}-pd.conf"
  control = "/etc/ppp/dotm-#{peer_name}-pd.sh"
  expire_hook = "/etc/ppp/dotm-#{peer_name}-pd-expire.sh"
  unit_path = "/etc/systemd/system/#{unit}"
  gate = "/etc/systemd/system/#{peer_unit}.wants/#{unit}"
  up_hook = "/etc/ppp/ipv6-up.d/50-dotm-#{peer_name}-pd.sh"
  down_hook = "/etc/ppp/ipv6-down.d/50-dotm-#{peer_name}-pd.sh"
  ownership = {owner: "root", group: "root"}
  shell_check = ["/usr/bin/sh", "-n", "%s"]
  lines = ["# Managed by dotm (builtin/network/pppoe)", "ipv6only", "noipv6rs",
           "noup", "nogateway", "fqdn disable", "timeout 0", "script #{expire_hook}",
           "allowinterfaces #{interfaces.join(' ')}", "", "interface #{ifname}",
           "ia_pd 1 #{assignments.join(' ')}"]
  downstream.each_key { |name| lines.concat(["", "interface #{name}", "nodhcp6"]) }

  file config, **ownership, mode: 0o644, content: "#{lines.join("\n")}\n",
       validate: ["/usr/bin/sh", "-ec", resource_text("pd-validate.sh"), "sh", "%s", *interfaces]
  file control, **ownership, mode: 0o644, validate: shell_check,
       content: template("pd-control.sh.erb", unit: unit, gate: gate, peer_unit: peer_unit,
                         ifname: ifname, interfaces: interfaces)
  file expire_hook, **ownership, mode: 0o755, validate: shell_check,
       content: template("pd-expire.sh.erb", unit: unit, gate: gate, ifname: ifname)
  { up_hook => "up", down_hook => "down" }.each do |path, event|
    file path, **ownership, mode: 0o755, validate: shell_check,
         content: template("pd-hook.sh.erb", event: event, name: peer_name, ifname: ifname, control: control)
  end

  systemd.service unit do
    description "DHCPv6 prefix delegation for PPPoE peer #{peer_name}"
    unit "After" => peer_unit, "Requisite" => peer_unit, "PartOf" => peer_unit,
         "StopWhenUnneeded" => "yes"
    type "exec"
    # A single explicit WAN activates only the configured SLA targets passively.
    exec_start ["/usr/bin/dhcpcd", "-6", "-B", "-M", "-f", config, "--", ifname]
    service "ExecCondition" => "/usr/bin/sh #{control} ready",
            "ExecStartPre" => "/usr/bin/sh #{control} check",
            "RuntimeDirectory" => state_directory,
            "RuntimeDirectoryMode" => "0750",
            "StateDirectory" => state_directory,
            "StateDirectoryMode" => "0750",
            "BindPaths" => ["/run/#{state_directory}:/run/dhcpcd",
                            "/var/lib/#{state_directory}:/var/lib/dhcpcd"],
            "KillMode" => "mixed",
            "TimeoutStopSec" => "15s"
    install "WantedBy" => peer_unit
  end
  # The native hook can activate this unit after IPv6CP; apply can also
  # reconcile an already-connected line. Neither path needs to start pppd.
  symlink gate, to: unit_path, **ownership
  action "reconcile-pppoe-#{peer_name}-pd", watch: [config, control, unit_path, gate], on_install: :skip,
         command: ["/usr/bin/sh", control, "reconcile"]
end

peer_name = pppoe_peer_name(params[:name])
interface = pppoe_interface_name(params[:interface], "interface")
ifname = pppoe_interface_name(params[:ifname], "ifname")
raise "interface and ifname must differ" if interface == ifname
output :interface, interface
output :ifname, ifname

flags = [:enabled, :restart_on_change, :persist, :lcp_echo_adaptive, :default_route, :ipv6]
  .to_h { |name| [name, validate.bool(params[name], name.to_s)] }
dns_mode = case params[:use_peer_dns]
           when :system, true then :system
           when :file then :file
           else :none
           end
ipv6 = flags.fetch(:ipv6)
packet_size = (ipv6 ? 1280 : 128)..1500
ranges = {
  mtu: packet_size, mru: packet_size, padi_timeout: 1..60, padi_attempts: 1..5,
  holdoff: 0..2_147_483_647, maxfail: 0..2_147_483_647,
  lcp_echo_interval: 0..2_147_483_647, lcp_echo_failure: 0..2_147_483_647,
  route_metric: 0..2_147_483_647
}
numbers = ranges.to_h { |name, range| [name, pppoe_integer(params[name], name.to_s, range)] }
output :mtu, numbers.fetch(:mtu)
if numbers.fetch(:lcp_echo_interval).zero? && numbers.fetch(:lcp_echo_failure).positive?
  raise "lcp_echo_failure requires a positive lcp_echo_interval"
end

if params[:username].nil? == params[:username_secret].nil?
  raise "specify exactly one of username and username_secret"
end
username = unless params[:username_secret].nil?
  secret(validate.secret_name(params[:username_secret], "username_secret"), format: :ppp_word)
else
  pppoe_word(params[:username], "username")
end
password = secret(validate.secret_name(params[:password_secret], "password_secret"), format: :ppp_word)

lines = [
  "# Managed by dotm (builtin/network/pppoe)",
  "plugin pppoe.so", "nic-#{interface}", "ifname #{ifname}", "ipparam #{peer_name}",
  "noauth", "noproxyarp", "hide-password"
]
auth = params[:auth]
if auth != :auto
  { pap: "pap", chap: "chap", mschap: "mschap", mschap_v2: "mschap-v2", eap: "eap" }.each do |method, option|
    lines << "refuse-#{option}" unless method == auth
  end
end
{ service_name: "pppoe-service", ac_name: "pppoe-ac" }.each do |name, directive|
  value = params[name]
  lines << "#{directive} #{pppoe_word(value, name.to_s)}" unless value.nil?
end
{
  mtu: "mtu", mru: "mru", padi_timeout: "pppoe-padi-timeout", padi_attempts: "pppoe-padi-attempts",
  holdoff: "holdoff", maxfail: "maxfail",
  lcp_echo_interval: "lcp-echo-interval", lcp_echo_failure: "lcp-echo-failure"
}.each do |name, directive|
  lines << "#{directive} #{numbers.fetch(name)}"
end
lines << (flags.fetch(:persist) ? "persist" : "nopersist")
lines << "lcp-echo-adaptive" if flags.fetch(:lcp_echo_adaptive)
if flags.fetch(:default_route)
  lines << "defaultroute"
  lines << "defaultroute-metric #{numbers.fetch(:route_metric)}"
else
  lines << "nodefaultroute"
end
case dns_mode
when :system
  lines << "usepeerdns"
when :file
  lines << "usepeerdns"
  lines << "noresolvconf"
else
  lines << "noresolvconf"
end
lines << (ipv6 ? "+ipv6" : "noipv6")
content = concat("#{lines.join("\n")}\nuser ", username, "\npassword ", password, "\n",
                 *pppoe_extra_lines(params[:extra_config], ipv6).map { |line| "#{line}\n" })

packages params[:package], "iproute2", "util-linux" if params[:package]

peer = "/etc/ppp/peers/#{peer_name}"
unit_name = "ppp@#{peer_name}.service"
dropin = "50-dotm-pppoe.conf"
dropin_path = "/etc/systemd/system/#{unit_name}.d/#{dropin}"
file peer, owner: "root", group: "root", mode: 0o600, backup: :hidden, content: content,
     validate: ["/usr/bin/unshare", "--mount", "--propagation", "private", "--net", "--",
                "/usr/bin/sh", "-ec", resource_text("validate-peer.sh"), "sh", "%s", interface]

if dns_mode == :file
  resolv_file = "/run/dotm-#{peer_name}-dns.conf"
  output :dns_resolv_file, resolv_file
  file "/etc/ppp/ip-up.d/50-dotm-#{peer_name}-dns.sh",
       owner: "root", group: "root", mode: 0o755,
       content: template("dns-up.sh.erb", name: peer_name, resolv_file: resolv_file),
       validate: ["/usr/bin/sh", "-n", "%s"]
  file "/etc/ppp/ip-down.d/50-dotm-#{peer_name}-dns.sh",
       owner: "root", group: "root", mode: 0o755,
       content: template("dns-down.sh.erb", name: peer_name, resolv_file: resolv_file),
       validate: ["/usr/bin/sh", "-n", "%s"]
end

device = "sys-subsystem-net-devices-#{interface.gsub("-") { "\\x2d" }.sub(/\A\./) { "\\x2e" }}.device"
systemd.dropin unit_name, dropin do
  unit "BindsTo" => device, "After" => device
  service "ExecStartPre" => "/usr/bin/ip link set dev #{interface} up"
end

if flags.fetch(:enabled)
  if flags.fetch(:restart_on_change)
    systemd.enable unit_name, try_restart_on: [peer, dropin_path]
  else
    systemd.enable unit_name
  end
else
  systemd.disable unit_name
end

pppoe_dhcpv6_pd(params[:dhcpv6_pd], ipv6, interface, ifname, peer_name, unit_name)
