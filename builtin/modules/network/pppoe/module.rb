scope :system

param :package, default: "ppp", values: ["ppp", nil]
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
param :use_peer_dns, default: :none
param :clamp_mss, default: false
param :ipv6, default: true
param :prefix_delegation
param :extra_config

include_file "dns.rb"
include_file "ipv6.rb"
include_file "mss.rb"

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

interface = pppoe_interface_name(params[:interface], "interface")
ifname = pppoe_interface_name(params[:ifname], "ifname")
raise "interface and ifname must differ" if interface == ifname

flags = [:enabled, :restart_on_change, :persist, :lcp_echo_adaptive, :default_route, :ipv6, :clamp_mss]
  .to_h { |name| [name, validate.bool(params[name], name.to_s)] }
dns = pppoe_dns_mode(params[:use_peer_dns])
ipv6 = flags.fetch(:ipv6)
packet_size = (ipv6 ? 1280 : 128)..1500
ranges = {
  mtu: packet_size, mru: packet_size, padi_timeout: 1..60, padi_attempts: 1..5,
  holdoff: 0..2_147_483_647, maxfail: 0..2_147_483_647,
  lcp_echo_interval: 0..2_147_483_647, lcp_echo_failure: 0..2_147_483_647,
  route_metric: 0..2_147_483_647
}
numbers = ranges.to_h { |name, range| [name, pppoe_integer(params[name], name.to_s, range)] }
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
  "plugin pppoe.so", "nic-#{interface}", "ifname #{ifname}", "ipparam dotm_pppoe",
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
lines.concat(pppoe_dns_options(dns))
lines << (ipv6 ? "+ipv6" : "noipv6")
content = concat("#{lines.join("\n")}\nuser ", username, "\npassword ", password, "\n",
                 *pppoe_extra_lines(params[:extra_config], ipv6).map { |line| "#{line}\n" })

if params[:package]
  packages params[:package], "iproute2", "util-linux"
  packages "dhcpcd" if ipv6
  packages "nftables" if flags.fetch(:clamp_mss)
end

peer = "/etc/ppp/peers/dotm_pppoe"
unit_name = "ppp@dotm_pppoe.service"
dropin = "50-dotm-pppoe.conf"
dropin_path = "/etc/systemd/system/#{unit_name}.d/#{dropin}"
file peer, owner: "root", group: "root", mode: 0o600, backup: :hidden, content: content,
     validate: ["/usr/bin/unshare", "--mount", "--propagation", "private", "--net", "--",
                "/usr/bin/sh", "-ec", resource_text("validate-peer.sh"), "sh", "%s", interface]

# Keep pppd's retries running while the ISP is unavailable.
device = "sys-subsystem-net-devices-#{interface.gsub("-") { "\\x2d" }.sub(/\A\./) { "\\x2e" }}.device"
dns_service = pppoe_dns_service(dns)
inaccessible = ["-/dev/log", "-/run/systemd/journal/dev-log"]
inaccessible.concat(["-/etc/ppp/ip-up.d/00-dns.sh", "-/etc/ppp/ip-down.d/00-dns.sh"]) unless dns == :system
start_pre = ["/usr/bin/ip link set dev #{interface} up"]
if dns != :none
  # The first command creates the source; the next command must see the bind.
  start_pre.unshift("/usr/bin/sh /etc/ppp/dotm-dns.sh prepare#{' file' if String === dns}",
                    "/usr/bin/sh /etc/ppp/dotm-dns.sh check-input")
end
systemd.dropin unit_name, dropin do
  type "exec"
  unit "BindsTo" => device, "After" => device, "JobTimeoutSec" => "60s"
  service "ExecStartPre" => start_pre,
          "TimeoutStartSec" => "30s", "LimitCORE" => "0",
          "StandardOutput" => "null", "StandardError" => "null",
          "InaccessiblePaths" => inaccessible.join(" "), **dns_service
end

dns_paths = pppoe_dns_resources(dns, peer)
ipv6_paths = pppoe_ipv6(interface, ifname, ipv6, params[:prefix_delegation])
pppoe_mss(ifname, flags.fetch(:clamp_mss))
if flags.fetch(:enabled)
  systemd.enable unit_name
  if flags.fetch(:restart_on_change)
    watched = [peer, dropin_path, *dns_paths, *ipv6_paths]
    action "pppoe-restart", watch: watched, on_install: :skip,
           command: ["/usr/bin/sh", "-ec", resource_text("restart-peer.sh"), "sh", unit_name, *watched]
  end
else
  systemd.disable unit_name
end
