scope :system

param :package, default: "networkmanager", values: ["networkmanager", nil]
param :connections, merge: :by_key, default: {}
param :static_nameservers
param :extra_config

include_file "configuration.rb"
include_file "topology.rb"

extra = nm_extensions(params[:extra_config], "extra_config")
# Detect case and key-type collisions while preserving exact names in the keyfiles.
validate.keyed_entries(params[:connections], "connections")
entries = validate.keyed_entries(params[:connections], "connections", case_insensitive: false).sort.to_h
paths = entries.to_h do |name, _raw|
  nm_connection_name(name, "connections key")
  [name, "/etc/NetworkManager/system-connections/50-dotm-#{name}.nmconnection"]
end
profiles = entries.reject { |_name, raw| raw.nil? }.to_h do |name, raw|
  [name, nm_connection(name, raw, extra)]
end
nm_validate_devices(profiles)
output :interfaces, profiles.values.filter_map { |profile| profile[:interface] }.uniq.sort
installation_input :network_connections, entries
dependencies, controllers, vlan_parents = nm_dependencies(profiles)
depths = nm_depths(dependencies)

packages params[:package] if params[:package]
conflicts = %w[systemd-networkd.service dhcpcd.service connman.service netctl.service]
profiles.values.filter_map { |profile| profile[:interface] }.uniq.sort.each do |interface|
  escaped = interface.gsub("-") { "\\x2d" }.sub(/\A\./) { "\\x2e" }
  [interface, escaped].uniq.each do |instance|
    conflicts.concat(["dhcpcd@#{instance}.service", "netctl-auto@#{instance}.service", "netctl-ifplugd@#{instance}.service"])
  end
end
systemd.enable "NetworkManager.service", refuse_if_active: conflicts

unless params[:static_nameservers].nil?
  nameservers = validate.list(params[:static_nameservers], "static_nameservers", allow_single: true) do |value, label|
    IPAddr.new(validate.ip(value, label)).to_s
  end
  raise "static_nameservers accepts up to three distinct nameservers" if nameservers.length > 3

  header = "# Managed by dotm (builtin/network/networkmanager)"
  dns_settings = "/etc/NetworkManager/conf.d/50-dotm-static-dns.conf"
  resolver = "/etc/resolv.conf"
  resolver_content = ([header] + nameservers.map { |address| "nameserver #{address}" }).join("\n") + "\n"
  dns_tool = resource_text("static-dns.sh")

  config = <<~CONF
    #{header}
    [main]
    dns=none
    systemd-resolved=false
  CONF
  file dns_settings, owner: "root", group: "root", mode: 0o644, content: config,
       validate: ["/bin/sh", "-ec", dns_tool, "sh", "validate", "%s"]
  file resolver, owner: "root", group: "root", mode: 0o644, content: resolver_content
  action "networkmanager-00-apply-static-dns", watch: [dns_settings, resolver], on_install: :skip,
         command: ["/bin/sh", "-ec", dns_tool, "sh", "reload", resolver_content]
end

check = 'exec /usr/bin/nmcli --offline connection modify <"$1" >/dev/null 2>&1'
profiles.each do |name, profile|
  controller = profiles[controllers[name]]
  content = nm_render(name, profile, profiles, controller, vlan_parents.key?(name))
  file paths.fetch(name), content: content, owner: "root", group: "root", mode: 0o600,
       backup: :hidden, validate: ["/bin/sh", "-ec", check, "sh", "%s"]
end

unless paths.empty?
  reload = <<~'SH'
    if ! /usr/bin/nmcli --wait 30 connection reload >/dev/null 2>&1; then
      printf 'NetworkManager could not reload connection profiles\n' >&2
      exit 1
    fi
  SH
  action "networkmanager-00-reload", watch: paths.values, on_install: :skip, command: ["/bin/sh", "-ec", reload]
end

# A VLAN can reuse an already-active parent. Reactivate that parent before a
# requested upper-layer connection when the parent's own configuration changes.
activate = {}
profiles.each do |name, profile|
  next unless profile[:activate]

  needed = nm_transitive_dependencies(name, dependencies)
  activate[name] = needed
  needed.each do |dependency|
    parent = profiles.fetch(dependency)[:parent]
    activate[parent] ||= nm_transitive_dependencies(parent, dependencies) if parent
  end
end

up = <<~'SH'
  if ! /usr/bin/nmcli --wait 90 connection up uuid "$1" >/dev/null 2>&1; then
    printf 'NetworkManager could not activate connection %s\n' "$2" >&2
    exit 1
  fi
SH
activate.sort_by { |name, _needed| [depths.fetch(name), name] }.each do |name, needed|
  profile = profiles.fetch(name)
  action format("networkmanager-10-activate-%05d-%s", depths.fetch(name), name),
         watch: needed.sort.map { |dependency| paths.fetch(dependency) },
         on_install: :skip, command: ["/bin/sh", "-ec", up, "sh", profile[:uuid], name]
end
