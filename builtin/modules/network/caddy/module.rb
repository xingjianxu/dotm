scope :system

param :package, default: "caddy", values: ["caddy", "caddy-cloudflare", nil]
param :caddyfile
param :hosts, merge: :by_key, default: {}
param :on_change, default: :reload, values: [:reload, :restart]
param :extra_config

text = lambda do |value, label|
  unless String === value && !value.strip.empty?
    raise "#{label} must be a nonempty string"
  end

  validate.extra_lines(value.gsub("\r\n", "\n"), label).join("\n")
end

package_name = params[:package]
main = if params[:caddyfile]
  text.call(params[:caddyfile], "caddyfile")
elsif !params[:caddyfile].nil?
  raise "caddyfile must be a nonempty string or nil"
else
  socket = package_name == "caddy" ? "/run/caddy/admin.socket" : "/var/lib/caddy/admin.socket"
  "{\n\tadmin unix/#{socket}\n}"
end

entries = validate.keyed_entries(params[:hosts], "hosts")
caddy_ports = params[:hosts].flat_map do |address, value|
  match = /\A(?:https?:\/\/)?(\*\.[A-Za-z0-9.-]+|[A-Za-z0-9.-]+|\[[0-9A-Fa-f:.]+\])?(?::([0-9]{1,5}))?\z/.match(address) if String === address
  unless match && (match[1] || match[2])
    raise "invalid Caddy site address #{address.inspect}"
  end

  label = "site address #{address.inspect}"
  hostname, port = match.captures
  if hostname&.start_with?("[")
    raise "#{label} requires a bracketed IPv6 address" unless hostname.include?(":")

    validate.ip(hostname[1...-1], label)
  elsif hostname
    validate.domain(hostname.delete_prefix("*."), label)
  end
  port = validate.port(port.to_i, label) if port
  next [] if value.nil?

  http = address.start_with?("http://")
  next (http ? [80] : [80, 443]) unless port
  next [port] if port == 80 || http || hostname.nil? || !params[:caddyfile].nil?

  begin
    IPAddr.new(hostname)
    [port]
  rescue IPAddr::InvalidAddressError
    [80, port]
  end
end.uniq.sort
unless caddy_ports.empty?
  port(:caddy, claim: caddy_ports.length == 1 ? caddy_ports.first : caddy_ports)
end

sites = entries.sort.filter_map do |address, value|
  next if value.nil?

  label = "site #{address.inspect}"
  site = validate.mapping(value, [:reverse_proxy, :file_server, :body], label)
  raise "#{label} requires exactly one of reverse_proxy, file_server or body" unless site.length == 1

  body = if site.key?(:reverse_proxy)
    upstreams = validate.list(site[:reverse_proxy], "#{label} reverse_proxy", allow_single: true) do |upstream, field|
      unless String === upstream && upstream.match?(/\A[A-Za-z0-9.\[\]:_\/~-]+\z/)
        raise "#{field} must be a literal Caddy upstream address"
      end

      upstream
    end
    "\treverse_proxy #{upstreams.join(' ')}"
  elsif site.key?(:file_server)
    path = site[:file_server]
    unless String === path && path.start_with?("/") && !path.match?(/[[:cntrl:]"\\{}`]/)
      raise "#{label} file_server must be a literal absolute directory"
    end

    "\troot * \"#{path}\"\n\tfile_server"
  else
    text.call(site[:body], "#{label} body")
  end
  "#{address} {\n#{body}\n}"
end

extras = validate.extra_lines(params[:extra_config], "extra_config").map do |line|
  line = line.strip
  next line if line.empty? || line.start_with?("#")

  unless line.match?(/\Aimport[ \t]+\/etc\/caddy\/conf\.d\/[A-Za-z0-9_*-]+(?:\.[A-Za-z0-9_-]+)+\z/)
    raise "extra_config only accepts comments and imports of named files or extension globs in /etc/caddy/conf.d/"
  end

  line
end

case package_name
when "caddy" then packages package_name
when "caddy-cloudflare" then aur_packages package_name
end

path = "/etc/caddy/Caddyfile"
operation = params[:on_change].to_s
profile = {"caddy" => "official", "caddy-cloudflare" => "cloudflare"}.fetch(package_name, "external")
content = ["# Managed by dotm (builtin/network/caddy)", main, *sites, *extras].compact.join("\n") + "\n"
service_command = ["/usr/bin/bash", "-ec",
  template("validate.sh", offline: resource_text("validate-offline.sh")), "dotm-caddy", profile, operation]
package_config path, package: package_name, service: "caddy.service", content: content,
  validate: [*service_command, "%s"]
systemd.enable "caddy.service", refuse_if_active: ["caddy-api.service"]
action "apply-caddy-config", watch: [path], on_install: :skip, command: service_command
