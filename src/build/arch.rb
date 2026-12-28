module Dotm
  # These options are the complete output vocabulary of each intent adapter.
  # Software-specific options remain available through explicit module calls.
  module Arch
    Provider = Struct.new(:id, :options, :default, :single, :exclusive, :dependencies, :scope) do
      def initialize(id, options, default: true, single: false, exclusive: nil, dependencies: [], scope: :system)
        super(id.freeze, options.freeze, default, single, exclusive, dependencies.freeze, scope)
        freeze
      end
    end

    PROVIDERS = {
      connections: [Provider.new("network/networkmanager", %i[connections], exclusive: :connection_manager)],
      host_dns: [Provider.new("network/networkmanager", %i[static_nameservers], exclusive: :connection_manager)],
      pppoe: [Provider.new("network/pppoe", %i[name interface ifname username username_secret password_secret
        enabled mtu mru auth persist default_route route_metric ipv6 use_peer_dns dhcpv6_pd], single: true)],
      mesh: [Provider.new("network/easytier", %i[interface ipv4 dhcp proxy_networks], single: true)],
      dhcp: [Provider.new("network/dnsmasq", %i[role pools dhcp_authoritative upstreams])],
      ra: [Provider.new("network/dnsmasq", %i[role pools dhcp_authoritative upstreams])],
      dns: [Provider.new("network/dnsmasq", %i[role domain domain_search forward_zones hosts resolv_file upstreams dhcp_authoritative])],
      ddns: [Provider.new("network/ddns-go", %i[updates])],
      sysctl: [Provider.new("system/sysctl", %i[sysctl])],
      firewall: [Provider.new("network/nftables", %i[role input_policy forward_policy ipv6_forward_policy mss_clamp
        allow_input source_nat forward ipv6_forward port_forward])],
      proxy: [Provider.new("network/dae", %i[lan_interface wan_interface direct dns], single: true)],
      web: [Provider.new("network/caddy", %i[hosts], exclusive: :web)]
    }.transform_values(&:freeze).freeze

    RESOURCES = {
      package: {http_client: "curl", archive: "libarchive", json_query: "jq"}.transform_values(&:freeze).freeze,
      kernel: {standard: "linux", lts: "linux-lts", desktop: "linux-zen", hardened: "linux-hardened"}.transform_values(&:freeze).freeze,
      service: "arch/systemd", schedule: "arch/systemd", account: "arch/account", login_env: "arch/pam",
      disks: "arch/disks", snapshots: "arch/snapper", boot: "arch/boot"
    }.transform_values(&:freeze).freeze
  end
end
