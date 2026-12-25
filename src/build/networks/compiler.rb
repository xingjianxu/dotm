module Dotm
  module Networks
    class BackendContext
      def initialize(registry, site)
        @registry = registry
        @site = site
        freeze
      end

      def net(name)
        @registry.net(name, @site)
      end
    end

    class Compiler
      def initialize(registry, evaluation)
        @registry = registry
        @evaluation = evaluation
      end

      def compile!
        @generated_modules = []
        Backends::NetworkManager.new(@registry, @evaluation).compile!
        @generated_modules << {module: "network/networkmanager", reason: "connections/static_nameservers", site: loc(@registry.networks.values.first&.site || @registry.dns.nameservers_site)} if @registry.networks.any? || @registry.dns.nameservers
        if !@registry.pppoes.empty?
          Backends::Pppoe.new(@registry, @evaluation).compile!
          @generated_modules << {module: "network/pppoe", reason: "pppoe dial and optional DHCPv6-PD/peer DNS", site: loc(@registry.pppoes.values.first.site)}
        end
        if !@registry.easytiers.empty?
          Backends::EasyTier.new(@registry, @evaluation).compile!
          @generated_modules << {module: "network/easytier", reason: "easytier virtual mesh network", site: loc(@registry.easytiers.values.first.site)}
        end
        if @registry.needs_dnsmasq?
          Backends::Dnsmasq.new(@registry, @evaluation).compile!
          @generated_modules << {module: "network/dnsmasq", reason: "DHCP/RA/DNS server", site: loc(@registry.router_site || @registry.dns.upstream_site || @registry.networks.values.find { |n| n.dhcp || n.ra }&.site)}
        end
        @ddns_updates = Backends::DdnsGo.new(@registry, @evaluation).compile!
        @ddns_updates.each do |update|
          @generated_modules << {module: Backends::DdnsGo::MODULE, reason: "ddns #{update.fetch(:name)}", site: update.fetch(:site)}
        end
        Backends::Sysctl.new(@registry, @evaluation).compile!
        if @registry.router_mode? || @registry.proxies.values.any? { |p| p.module_path.nil? && !p.lan.empty? }
          @generated_modules << {module: "system/base", reason: "IPv4/IPv6 forwarding, send_redirects and accept_ra sysctls", site: loc(@registry.router_site || @registry.proxies.values.first&.site || @registry.pppoes.values.first&.site || @registry.networks.values.first&.site)}
        end
        if @registry.firewall
          Backends::Nftables.new(@registry, @evaluation).compile!
          @generated_modules << {module: "network/nftables", reason: "firewall, NAT, forwarding and MSS clamp", site: loc(@registry.firewall.site)}
        end
        unless @registry.proxies.empty?
          Backends::Dae.new(@registry, @evaluation).compile!
          @registry.proxies.each_value do |proxy|
            @generated_modules << {module: proxy.module_path || "network/dae", reason: "proxy #{proxy.name}", site: loc(proxy.site)}
          end
        end
        compile_custom_backends
      end

      def snapshot
        snapshot = {
          declared: true,
          router: @registry.router_mode?,
          networks: snapshot_networks,
          pppoes: snapshot_pppoes,
          easytiers: snapshot_easytiers,
          endpoints: snapshot_endpoints,
          dns: snapshot_dns,
          firewall: snapshot_firewall,
          proxies: snapshot_proxies,
          generated_modules: @generated_modules || [],
          properties: snapshot_properties
        }
        snapshot[:ddns] = @ddns_updates unless @ddns_updates.nil? || @ddns_updates.empty?
        snapshot
      end

      private

      def loc(site)
        site ? @registry.format_location(site) : nil
      end

      def snapshot_networks
        @registry.networks.keys.sort_by(&:to_s).map do |name|
          net = @registry.networks.fetch(name)
          {
            name: name.to_s,
            kind: net.kind.to_s,
            interface: net.interface,
            addresses: net.addresses.map do |entry|
              entry.address.to_h.merge(
                family: entry.address.family.to_s,
                name: entry.name&.to_s,
                primary: entry.primary
              )
            end,
            internet_via: net.internet_via&.to_s,
            dhcp: net.dhcp ? {
              start: net.dhcp.start_ip || net.primary_address(:ipv4)&.host(net.dhcp.range.begin),
              end: net.dhcp.end_ip || net.primary_address(:ipv4)&.host(net.dhcp.range.end),
              lease: net.dhcp.lease,
              reservations: net.dhcp.reservations.map do |res|
                addr = res.address.is_a?(Integer) ? net.primary_address(:ipv4)&.host(res.address) : res.address
                {mac: res.mac, address: addr, hostname: res.hostname}
              end
            } : nil,
            ra: net.ra ? {mode: net.ra.mode.to_s} : nil
          }
        end
      end

      # Never emit usernames or secret paths in the network snapshot.
      def snapshot_pppoes
        @registry.pppoes.keys.sort_by(&:to_s).map do |name|
          pppoe = @registry.pppoes.fetch(name)
          {
            name: name.to_s,
            peer_name: pppoe.peer_name,
            over: pppoe.over.to_s,
            ifname: pppoe.ifname,
            ipv6: pppoe.ipv6_enabled?,
            use_peer_dns: pppoe.effective_use_peer_dns(@registry)&.to_s,
            delegates: pppoe.delegates.map { |d| {target: d.target.to_s, subnet_id: d.subnet_id} }
          }
        end
      end

      # Never emit network_key_secret in the network snapshot.
      def snapshot_easytiers
        @registry.easytiers.keys.sort_by(&:to_s).map do |name|
          et = @registry.easytiers.fetch(name)
          {
            name: name.to_s,
            network_name: et.network_name,
            interface: et.interface,
            ipv4: et.address&.cidr,
            subnet: et.address&.subnet,
            remote_subnets: et.remote_subnets,
            proxy_networks: et.proxy_networks,
            subnets: et.all_subnets
          }
        end
      end

      def snapshot_endpoints
        @registry.endpoints.keys.sort_by(&:to_s).map do |name|
          ep = @registry.endpoints.fetch(name)
          {name: name.to_s, address: ep.address, family: ep.family.to_s, via: ep.via.to_s}
        end
      end

      def snapshot_dns
        dns = @registry.dns
        {
          nameservers: dns.nameservers,
          domain: dns.domain,
          search: dns.search,
          upstream_network: dns.upstream_network&.to_s,
          upstream_ips: dns.upstream_ips,
          hosts: dns.hosts.sort.to_h,
          forward_zones: dns.forward_zones.sort.to_h
        }
      end

      def snapshot_firewall
        fw = @registry.firewall
        return nil unless fw

        {
          role: fw.effective_role(@registry).to_s,
          input_policy: fw.input_policy&.to_s,
          forward_policy: fw.forward_policy&.to_s,
          ipv6_forward_policy: fw.ipv6_forward_policy&.to_s,
          masquerades: fw.masquerades.map do |r|
            {from: r.from.to_s, to: r.to.to_s, source: r.source, destination: r.destination, auto: r.auto}
          end,
          forwards: fw.forwards.map do |r|
            {from: r.from.to_s, to: r.to.to_s, ipv6: r.ipv6, destination: r.destination, auto: r.auto}
          end,
          mss_clamp: fw.mss_clamp_disabled? ? [] : (fw.mss_clamp.map { |i| Symbol === i ? @registry.egress_interface_for(i) : i } + fw.auto_mss_clamp).uniq.sort
        }
      end

      # Never emit node_secrets or subscription_secrets in the network snapshot.
      def snapshot_proxies
        @registry.proxies.keys.sort_by(&:to_s).map do |name|
          proxy = @registry.proxies.fetch(name)
          {
            name: name.to_s,
            module: proxy.module_path || "network/dae",
            lan: proxy.lan.map(&:to_s),
            wan: proxy.wan.map(&:to_s),
            direct: proxy.direct.map(&:to_s),
            dns: proxy.dns == :local ? "local" : (proxy.dns.nil? ? nil : "custom")
          }
        end
      end

      def snapshot_properties
        props = {}
        @registry.networks.each do |name, net|
          props["#{name}.kind"] = net.kind.to_s
          props["#{name}.interface"] = net.interface if net.interface
          props["#{name}.ifname"] = net.pppoe.ifname if net.pppoe
          if (v4 = net.primary_address(:ipv4))
            props["#{name}.ipv4.address"] = v4.address
            props["#{name}.ipv4.cidr"] = v4.cidr
            props["#{name}.ipv4.subnet"] = v4.subnet
            props["#{name}.ipv4.prefix"] = v4.prefix
          end
          if (v6 = net.primary_address(:ipv6))
            props["#{name}.ipv6.address"] = v6.address
            props["#{name}.ipv6.cidr"] = v6.cidr
            props["#{name}.ipv6.subnet"] = v6.subnet
            props["#{name}.ipv6.prefix"] = v6.prefix
          end
          net.named_addresses.each do |addr_name, addr|
            props["#{name}.addresses.#{addr_name}.address"] = addr.address
            props["#{name}.addresses.#{addr_name}.cidr"] = addr.cidr
            props["#{name}.addresses.#{addr_name}.subnet"] = addr.subnet
          end
        end
        @registry.pppoes.each do |name, pppoe|
          props["#{name}.ifname"] = pppoe.ifname
          props["#{name}.interface"] = pppoe.ifname
          props["#{name}.over"] = pppoe.over.to_s
        end
        @registry.easytiers.each do |name, et|
          props["#{name}.interface"] = et.interface if et.interface
          props["#{name}.network_name"] = et.network_name if et.network_name
          if et.address
            props["#{name}.ipv4.address"] = et.address.address
            props["#{name}.ipv4.cidr"] = et.address.cidr
            props["#{name}.ipv4.subnet"] = et.address.subnet
          end
          props["#{name}.remote_subnets"] = et.remote_subnets
          props["#{name}.subnets"] = et.all_subnets
        end
        @registry.endpoints.each do |name, ep|
          props["#{name}.address"] = ep.address
          props["#{name}.family"] = ep.family.to_s
          props["#{name}.via"] = ep.via.to_s
        end
        props.sort.to_h
      end

      def compile_custom_backends
        @registry.custom_backends.each do |backend|
          args = backend.options.dup
          if backend.block
            computed = backend.block.call(BackendContext.new(@registry, backend.site))
            unless Hash === computed
              raise EvaluationError, "#{@registry.format_location(backend.site)}: backend block must return a Hash of module parameters"
            end
            args.merge!(computed)
          end
          call = ModuleCall.new(backend.site, [], nil, nil, args, [backend.site], true)
          @evaluation.modules.add(backend.module_path, nil, call)
          @generated_modules << {module: backend.module_path, reason: "custom backend", site: loc(backend.site)}
        end
      end
    end
  end
end
