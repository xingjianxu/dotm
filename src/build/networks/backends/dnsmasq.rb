module Dotm
  module Networks
    module Backends
      class Dnsmasq
        def initialize(registry, evaluation)
          @registry = registry
          @evaluation = evaluation
        end

        def compile!
          return unless @registry.needs_dnsmasq?

          pools = build_pools
          is_router = @registry.router_mode? || !pools.empty?
          args = {}
          args[:role] = is_router ? :router : :dns
          if is_router
            args[:pools] = pools unless pools.empty?
            args[:dhcp_authoritative] = true
          end

          dns = @registry.dns
          args[:domain] = dns.domain unless dns.domain.nil?
          args[:domain_search] = dns.search unless dns.search.nil?
          args[:forward_zones] = dns.forward_zones unless dns.forward_zones.empty?
          args[:hosts] = dns.hosts unless dns.hosts.empty?

          if dns.upstream_network
            pppoe = @registry.resolve_pppoe(dns.upstream_network)
            if pppoe
              entry = @evaluation.module_entry("network/pppoe")
              args[:resolv_file] = ModuleOutputRef.new(entry, nil, :dns_resolv_file, dns.upstream_site)
            end
          elsif dns.upstream_ips
            args[:upstreams] = dns.upstream_ips
          elsif dns.nameservers && !dns.nameservers.empty?
            args[:upstreams] = dns.nameservers
          end

          site = @registry.router_site || dns.upstream_site || dns.domain_site ||
            @registry.networks.values.find { |net| net.dhcp || net.ra }&.site ||
            dns.nameservers_site
          call = ModuleCall.new(site, [], nil, nil, args, [site], true)
          @evaluation.modules.add("network/dnsmasq", nil, call)
        end

        private

        def build_pools
          pools = {}
          @registry.networks.keys.sort_by(&:to_s).each do |name|
            network = @registry.networks.fetch(name)
            next unless network.dhcp || network.ra

            pool = {interface: network.interface}
            pool[:ipv4] = build_ipv4_pool(network) if network.dhcp
            pool[:ipv6] = build_ipv6_pool(network) if network.ra
            pools[name] = pool
          end
          pools
        end

        def build_ipv4_pool(network)
          dhcp = network.dhcp
          addr = network.primary_address(:ipv4)
          start_ip = dhcp.start_ip || addr.host(dhcp.range.begin)
          end_ip = dhcp.end_ip || addr.host(dhcp.range.end)
          pool = {
            subnet: addr.subnet,
            start: start_ip,
            end: end_ip
          }
          pool[:lease_time] = dhcp.lease unless dhcp.lease.nil?
          pool[:gateway] = dhcp.gateway unless dhcp.gateway.nil?
          pool[:dns_servers] = dhcp.dns_servers unless dhcp.dns_servers.nil?

          unless dhcp.reservations.empty?
            reservations = {}
            dhcp.reservations.each do |res|
              ip = res.address.is_a?(Integer) ? addr.host(res.address) : res.address
              entry = {address: ip}
              entry[:hostname] = res.hostname unless res.hostname.nil?
              reservations[res.mac] = entry
            end
            pool[:reservations] = reservations
          end
          pool
        end

        def build_ipv6_pool(network)
          mode = network.ra.mode == :only ? :ra_only : network.ra.mode
          pool = {prefix: :interface, mode: mode}
          if mode == :stateful
            pool[:start] = network.ra.start_ip unless network.ra.start_ip.nil?
            pool[:end] = network.ra.end_ip unless network.ra.end_ip.nil?
          end
          pool
        end
      end
    end
  end
end
