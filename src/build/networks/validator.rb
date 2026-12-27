module Dotm
  module Networks
    class Validator
      def initialize(registry, evaluation)
        @registry = registry
        @evaluation = evaluation
      end

      def validate!
        interfaces = {}
        @registry.networks.each do |name, network|
          validate_network(name, network, interfaces)
        end
        validate_pppoes
        validate_easytiers
        validate_proxies
        validate_dns
        validate_dhcp_pool_overlaps
        validate_firewall
      end

      private

      def loc(site)
        Networks.format_location(@evaluation, site)
      end

      def validate_network(name, network, interfaces)
        unless network.interface
          raise EvaluationError, "#{loc(network.site)}: network #{name.inspect} must specify an interface"
        end

        if (other = interfaces[network.interface])
          raise EvaluationError, "#{loc(network.interface_site)}: network #{name.inspect} shares interface #{network.interface.inspect} with #{other.name.inspect} (declared at #{loc(other.interface_site)})"
        end
        interfaces[network.interface] = network

        validate_addresses(name, network)
        validate_family(name, network, :ipv4)
        validate_family(name, network, :ipv6)
        validate_dhcp(name, network) if network.dhcp
      end

      def validate_addresses(name, network)
        seen_cidrs = {}
        seen_names = {}
        primaries = {}

        network.addresses.each do |entry|
          cidr = entry.address.cidr
          if (previous = seen_cidrs[cidr])
            raise EvaluationError, "#{loc(entry.site)}: network #{name.inspect} repeats address #{cidr} (already declared at #{loc(previous)})"
          end
          seen_cidrs[cidr] = entry.site

          if entry.name
            if (previous = seen_names[entry.name])
              raise EvaluationError, "#{loc(entry.site)}: network #{name.inspect} repeats address name #{entry.name.inspect} (already declared at #{loc(previous)})"
            end
            seen_names[entry.name] = entry.site
          end

          if entry.primary
            family = entry.address.family
            if (previous = primaries[family])
              raise EvaluationError, "#{loc(entry.site)}: network #{name.inspect} declares multiple primary #{family} addresses (previous at #{loc(previous)})"
            end
            primaries[family] = entry.site
          end
        end
      end

      def validate_family(name, network, family)
        method = network.public_send("#{family}_method")
        gateway = network.public_send("#{family}_gateway")
        ignore_auto_dns = network.public_send("#{family}_ignore_auto_dns")
        route_metric = network.public_send("#{family}_route_metric")
        never_default = network.public_send("#{family}_never_default")
        addrs = network.addresses_for(family)
        routes = network.routes_for(family)

        if method == :disabled
          unless addrs.empty?
            raise EvaluationError, "#{loc(addrs.first.site)}: network #{name.inspect} cannot combine #{family} :disabled with #{family} address #{addrs.first.address.cidr}"
          end
          unless gateway.nil?
            raise EvaluationError, "#{loc(network.public_send("#{family}_gateway_site"))}: network #{name.inspect} cannot combine #{family} :disabled with gateway #{gateway}"
          end
          unless routes.empty?
            raise EvaluationError, "#{loc(routes.first.site)}: network #{name.inspect} cannot combine #{family} :disabled with #{family} route #{routes.first.to.cidr}"
          end
          unless ignore_auto_dns.nil? && route_metric.nil? && never_default.nil?
            raise EvaluationError, "#{loc(network.public_send("#{family}_method_site"))}: network #{name.inspect} #{family} :disabled accepts no additional fields"
          end
          return
        end

        carrier = @registry.pppoe_carrier?(network)
        default_method = (addrs.empty? ? (carrier ? :disabled : :auto) : :manual)
        effective_method = method || default_method
        if effective_method == :auto
          unless addrs.empty?
            raise EvaluationError, "#{loc(addrs.first.site)}: network #{name.inspect} cannot combine #{family} :auto/:dhcp with static address #{addrs.first.address.cidr}"
          end
          unless gateway.nil?
            raise EvaluationError, "#{loc(network.public_send("#{family}_gateway_site"))}: network #{name.inspect} cannot combine #{family} :auto/:dhcp with gateway #{gateway}"
          end
        elsif effective_method == :manual && addrs.empty?
          raise EvaluationError, "#{loc(network.public_send("#{family}_method_site"))}: network #{name.inspect} #{family} :manual requires at least one #{family} address"
        end

        if !ignore_auto_dns.nil? && effective_method != :auto
          raise EvaluationError, "#{loc(network.public_send("#{family}_ignore_auto_dns_site"))}: network #{name.inspect} #{family} ignore_auto_dns requires :auto/:dhcp"
        end

        if never_default && gateway
          raise EvaluationError, "#{loc(network.public_send("#{family}_never_default_site"))}: network #{name.inspect} #{family} never_default conflicts with gateway"
        end

        if routes.any? { |route| route.to.prefix.zero? } && (never_default || gateway)
          route = routes.find { |item| item.to.prefix.zero? }
          raise EvaluationError, "#{loc(route.site)}: network #{name.inspect} #{family} default route conflicts with gateway or never_default"
        end
      end

      def validate_dhcp(name, network)
        dhcp = network.dhcp
        addr = network.primary_address(:ipv4)
        unless addr
          raise EvaluationError, "#{loc(dhcp.site)}: network #{name.inspect} dhcp requires a static IPv4 address"
        end

        network_ip = IPAddr.new(addr.network)
        broadcast_ip = IPAddr.new(addr.broadcast)
        router_ip = IPAddr.new(dhcp.gateway || addr.address)

        first_ip, last_ip = if dhcp.range
          if dhcp.range.begin > dhcp.range.end
            raise EvaluationError, "#{loc(dhcp.site)}: network #{name.inspect} dhcp range #{dhcp.range} is reversed"
          end
          [IPAddr.new(addr.host(dhcp.range.begin)), IPAddr.new(addr.host(dhcp.range.end))]
        else
          [IPAddr.new(dhcp.start_ip), IPAddr.new(dhcp.end_ip)]
        end

        if first_ip > last_ip
          raise EvaluationError, "#{loc(dhcp.site)}: network #{name.inspect} dhcp start #{first_ip} is after end #{last_ip}"
        end
        unless addr.contains?(first_ip) && addr.contains?(last_ip)
          raise EvaluationError, "#{loc(dhcp.site)}: network #{name.inspect} dhcp range #{first_ip}..#{last_ip} is outside #{addr.subnet}"
        end
        if addr.prefix <= 30 && (first_ip <= network_ip || last_ip >= broadcast_ip)
          raise EvaluationError, "#{loc(dhcp.site)}: network #{name.inspect} dhcp range #{first_ip}..#{last_ip} includes network or broadcast address of #{addr.subnet}"
        end
        if (first_ip..last_ip).cover?(router_ip)
          raise EvaluationError, "#{loc(dhcp.site)}: network #{name.inspect} dhcp range #{first_ip}..#{last_ip} includes gateway address #{router_ip}"
        end

        seen_macs = {}
        seen_ips = {}
        seen_hosts = {}
        dhcp.reservations.each do |res|
          if (prev = seen_macs[res.mac])
            raise EvaluationError, "#{loc(res.site)}: network #{name.inspect} dhcp repeats MAC reservation #{res.mac} (previous at #{loc(prev)})"
          end
          seen_macs[res.mac] = res.site

          ip = IPAddr.new(res.address.is_a?(Integer) ? addr.host(res.address) : res.address)
          unless addr.contains?(ip) && (addr.prefix > 30 || (ip != network_ip && ip != broadcast_ip))
            raise EvaluationError, "#{loc(res.site)}: network #{name.inspect} dhcp reservation #{ip} is not usable in #{addr.subnet}"
          end
          if (prev = seen_ips[ip.to_s])
            raise EvaluationError, "#{loc(res.site)}: network #{name.inspect} dhcp repeats reserved IP #{ip} (previous at #{loc(prev)})"
          end
          seen_ips[ip.to_s] = res.site

          if res.hostname
            if (prev = seen_hosts[res.hostname])
              raise EvaluationError, "#{loc(res.site)}: network #{name.inspect} dhcp repeats reserved hostname #{res.hostname} (previous at #{loc(prev)})"
            end
            seen_hosts[res.hostname] = res.site
          end
        end
      end

      def validate_dhcp_pool_overlaps
        pools = @registry.networks.values.select(&:dhcp)
        pools.combination(2) do |left, right|
          la = left.primary_address(:ipv4)
          ra = right.primary_address(:ipv4)
          next unless la && ra && la.overlaps?(ra)

          raise EvaluationError, "#{loc(right.dhcp.site)}: networks #{left.name.inspect} (#{la.subnet}) and #{right.name.inspect} (#{ra.subnet}) have overlapping DHCP subnets"
        end
      end

      def validate_pppoes
        if @registry.pppoes.size > 1
          sites = @registry.pppoes.values.map { |p| "#{p.name} (#{loc(p.site)})" }
          raise EvaluationError, "only one pppoe network is supported per host; found: #{sites.join(', ')}"
        end

        @registry.pppoes.each do |name, pppoe|
          chosen_user_count = [pppoe.username, pppoe.username_secret].count { |value| !value.nil? }
          if chosen_user_count > 1 || (!@registry.dsl_v2? && chosen_user_count.zero?)
            raise EvaluationError, "#{loc(pppoe.site)}: pppoe #{name.inspect} must specify exactly one of username or username_secret"
          end
          if pppoe.password_secret.nil? && !@registry.dsl_v2?
            raise EvaluationError, "#{loc(pppoe.site)}: pppoe #{name.inspect} requires password_secret"
          end

          carrier = @registry.networks[pppoe.over]
          if carrier && carrier.interface == pppoe.ifname
            raise EvaluationError, "#{loc(pppoe.ifname_site || pppoe.site)}: pppoe #{name.inspect} ifname #{pppoe.ifname.inspect} must differ from carrier interface"
          end

          next if pppoe.delegates.empty?

          unless pppoe.ipv6_enabled?
            raise EvaluationError, "#{loc(pppoe.delegates.first.site)}: pppoe #{name.inspect} delegate requires ipv6: true"
          end

          seen_ids = {}
          seen_targets = {}
          pppoe.delegates.each do |delegate|
            target = @registry.networks[delegate.target]
            unless target
              raise EvaluationError, "#{loc(delegate.site)}: pppoe #{name.inspect} delegate references undeclared network #{delegate.target.inspect}"
            end
            if target.interface == carrier&.interface || target.interface == pppoe.ifname
              raise EvaluationError, "#{loc(delegate.site)}: pppoe #{name.inspect} delegate target #{delegate.target.inspect} must differ from carrier and pppoe interfaces"
            end
            if (prev = seen_targets[delegate.target])
              raise EvaluationError, "#{loc(delegate.site)}: pppoe #{name.inspect} repeats delegate target #{delegate.target.inspect} (previous at #{loc(prev)})"
            end
            seen_targets[delegate.target] = delegate.site

            if (prev = seen_ids[delegate.subnet_id])
              raise EvaluationError, "#{loc(delegate.site)}: pppoe #{name.inspect} repeats delegate subnet_id #{delegate.subnet_id} (previous at #{loc(prev)})"
            end
            seen_ids[delegate.subnet_id] = delegate.site
          end
        end
      end

      def validate_easytiers
        if @registry.easytiers.size > 1
          sites = @registry.easytiers.values.map { |et| "#{et.name} (#{loc(et.site)})" }
          raise EvaluationError, "only one #{@registry.mesh_label} network is supported per host; found: #{sites.join(', ')}"
        end

        @registry.easytiers.each do |name, et|
          unless @registry.dsl_v2?
            if et.network_name.nil?
              raise EvaluationError, "#{loc(et.site)}: easytier #{name.inspect} requires network_name"
            end
            if et.network_key_secret.nil?
              raise EvaluationError, "#{loc(et.site)}: easytier #{name.inspect} requires network_key_secret"
            end
            if et.peers.empty? && et.listeners.empty?
              raise EvaluationError, "#{loc(et.site)}: easytier #{name.inspect} requires at least one peer or listen"
            end
          else
            if et.address && et.dhcp == true
              raise EvaluationError, "#{loc(et.dhcp_site)}: mesh #{name.inspect} cannot combine dhcp true and a static address at #{loc(et.address_site)}"
            elsif !et.address && et.dhcp == false
              raise EvaluationError, "#{loc(et.dhcp_site)}: mesh #{name.inspect} dhcp false requires a static address"
            elsif et.address && !(1..31).cover?(et.address.prefix)
              raise EvaluationError, "#{loc(et.address_site)}: mesh #{name.inspect} address requires an IPv4 prefix in 1..31"
            end
          end
          if et.interface && (@registry.networks.values.any? { |net| net.interface == et.interface } ||
              (@registry.dsl_v2? && @registry.pppoes.values.any? { |peer| peer.ifname == et.interface }))
            raise EvaluationError, "#{loc(et.interface_site)}: #{@registry.mesh_label} #{name.inspect} interface #{et.interface.inspect} conflicts with an existing network interface"
          end
        end
      end

      def validate_proxies
        if @registry.dsl_v2? && @registry.proxies.size > 1
          sites = @registry.proxies.values.map { |proxy| "#{proxy.name} (#{loc(proxy.site)})" }
          raise EvaluationError, "only one proxy is supported per Arch host; found: #{sites.join(', ')}"
        end
        @registry.proxies.each do |name, proxy|
          if !@registry.dsl_v2? && proxy.module_path.nil? && name != :dae
            raise EvaluationError, "#{loc(proxy.site)}: unknown built-in proxy #{name.inspect}; use :dae or pass module: \"@/...\""
          end
          if proxy.module_path && !proxy.module_path.start_with?("@/")
            raise EvaluationError, "#{loc(proxy.module_path_site || proxy.site)}: proxy #{name.inspect} module: must start with \"@/\", got #{proxy.module_path.inspect}"
          end

          proxy.lan.each do |item|
            require_interface_ref(item, proxy.site, "proxy #{name.inspect} lan", egress: true) if Symbol === item
          end
          proxy.wan.each do |item|
            next if item == :auto

            require_interface_ref(item, proxy.site, "proxy #{name.inspect} wan", egress: true) if Symbol === item
          end
          proxy.direct.each do |item|
            if Symbol === item
              unless @registry.networks.key?(item) || @registry.easytiers.key?(item)
                raise EvaluationError, "#{loc(proxy.site)}: proxy #{name.inspect} direct references undeclared network #{item.inspect}"
              end
              if @registry.dsl_v2? && !@registry.networks[item]&.addresses&.any? && !@registry.target_subnets(item)&.any?
                raise EvaluationError, "#{loc(proxy.site)}: proxy #{name.inspect} direct #{item.inspect} requires a declared subnet"
              end
            else
              Address.parse(item, "#{loc(proxy.site)}: proxy #{name.inspect} direct", route: true)
            end
          end
        end
      end

      def validate_dns
        dns = @registry.dns
        unless @registry.pool_site
          [:domain, :search].each do |field|
            site = dns.public_send("#{field}_site")
            raise EvaluationError, "#{loc(site)}: dns #{field} requires a DHCP or RA pool (dnsmasq role :router)" if site
          end
        end
        if dns.upstream_network
          pppoe = @registry.resolve_pppoe(dns.upstream_network)
          unless pppoe
            raise EvaluationError, "#{loc(dns.upstream_site)}: dns upstream #{dns.upstream_network.inspect} must name a declared pppoe network"
          end
          if !pppoe.use_peer_dns.nil? && pppoe.use_peer_dns != :file
            raise EvaluationError, "#{loc(dns.upstream_site)}: dns upstream #{dns.upstream_network.inspect} conflicts with pppoe use_peer_dns: #{pppoe.use_peer_dns.inspect}"
          end
        end

        if @registry.needs_dnsmasq? && !dns.has_upstream? && dns.nameservers
          if dns.nameservers.any? { |ip| loopback?(ip) }
            raise EvaluationError, "#{loc(dns.nameservers_site)}: dns nameservers contains a loopback address while dnsmasq has no upstream; specify dns { upstream ... } to avoid a DNS loop"
          end
        end
        if @registry.dsl_v2? && dns.upstream_ips&.any? { |ip| loopback?(ip) }
          raise EvaluationError, "#{loc(dns.upstream_site)}: dns upstream contains a loopback address, which would point to the local DNS service"
        end
      end

      def validate_firewall
        fw = @registry.firewall
        return unless fw

        role = fw.effective_role(@registry)
        if role == :host
          [:input_policy, :forward_policy, :ipv6_forward_policy, :mss_clamp].each do |field|
            site = fw.public_send("#{field}_site")
            raise EvaluationError, "#{loc(site)}: firewall #{field} requires role :gateway" if site
          end
          if !fw.masquerades.empty? || !fw.forwards.empty? || !fw.port_forwards.empty? || !fw.mss_clamp.empty?
            raise EvaluationError, "#{loc(fw.role_site || fw.site)}: firewall role :host cannot declare masquerade, forward, port_forward or mss_clamp"
          end
        end

        if role == :gateway && fw.input_policy == :unmanaged && !fw.allow_inputs.empty?
          raise EvaluationError, "#{loc(fw.allow_inputs.first.site)}: firewall allow_input requires input_policy: :drop in gateway role"
        end

        resolved_nat = []
        fw.masquerades.each do |rule|
          in_iface = require_interface_ref(rule.from, rule.site, "firewall masquerade from")
          out_iface, dest = require_nat_target(rule.to, rule.site)
          if in_iface == out_iface
            raise EvaluationError, "#{loc(rule.site)}: firewall masquerade from #{rule.from.inspect} and to: #{rule.to.inspect} resolve to the same interface #{in_iface.inspect}"
          end
          dest = rule.destination || dest
          subnets = @registry.target_subnets(rule.to)
          if subnets && !subnets.empty? && rule.destination.nil?
            subnets.each do |subnet|
              resolved_nat << {rule: rule, in_iface: in_iface, out_iface: out_iface, source: rule.source, destination: subnet}
            end
          else
            resolved_nat << {rule: rule, in_iface: in_iface, out_iface: out_iface, source: rule.source, destination: dest}
          end
        end

        unless @registry.dsl_v2?
          resolved_nat.group_by { |item| [item[:in_iface], item[:out_iface]] }.each_value do |items|
            items.combination(2).each do |left, right|
              if cidr_overlap?(left[:source], right[:source]) && cidr_overlap?(left[:destination], right[:destination])
                raise EvaluationError, "#{loc(right[:rule].site)}: firewall masquerade overlaps with rule at #{loc(left[:rule].site)} on #{left[:in_iface]} -> #{left[:out_iface]}"
              end
            end
          end
        end

        fw.forwards.each do |rule|
          in_iface = require_interface_ref(rule.from, rule.site, "firewall forward from")
          out_iface = require_interface_ref(rule.to, rule.site, "firewall forward to:", egress: true)
          if in_iface == out_iface
            raise EvaluationError, "#{loc(rule.site)}: firewall forward from #{rule.from.inspect} and to: #{rule.to.inspect} resolve to the same interface #{in_iface.inspect}"
          end
          if rule.ipv6
            target_pppoe = @registry.resolve_pppoe(rule.to)
            if target_pppoe && !target_pppoe.ipv6_enabled?
              raise EvaluationError, "#{loc(rule.site)}: firewall ipv6 forward to #{rule.to.inspect} requires pppoe ipv6: true"
            end
            if (endpoint = @registry.endpoints[rule.to]) && endpoint.family != :ipv6
              raise EvaluationError, "#{loc(rule.site)}: firewall ipv6 forward to IPv4 endpoint #{rule.to.inspect} is invalid"
            end
            if fw.ipv6_forward_policy && fw.ipv6_forward_policy != :drop
              raise EvaluationError, "#{loc(rule.site)}: firewall ipv6 forward requires ipv6_forward_policy: :drop"
            end
          elsif fw.forward_policy && fw.forward_policy != :drop
            raise EvaluationError, "#{loc(rule.site)}: firewall forward requires forward_policy: :drop"
          end
        end

        fw.allow_inputs.each do |rule|
          require_interface_ref(rule.interface, rule.site, "firewall allow_input interface:") if Symbol === rule.interface
        end

        fw.port_forwards.each do |rule|
          require_interface_ref(rule.from, rule.site, "firewall port_forward from:")
        end

        fw.mss_clamp.each do |item|
          require_interface_ref(item, fw.site, "firewall mss_clamp") if Symbol === item
        end
      end

      def require_interface_ref(name, site, label, egress: false)
        iface = egress ? @registry.egress_interface_for(name) : @registry.interface_for(name)
        unless iface
          raise EvaluationError, "#{loc(site)}: #{label} references undeclared network #{name.inspect}"
        end
        iface
      end

      def require_nat_target(name, site)
        if (endpoint = @registry.endpoints[name])
          unless endpoint.family == :ipv4
            raise EvaluationError, "#{loc(site)}: firewall masquerade to IPv6 endpoint #{name.inspect} is not supported"
          end
          return [@registry.interface_for(endpoint.via), endpoint.address]
        end
        [require_interface_ref(name, site, "firewall masquerade to:", egress: true), nil]
      end

      def cidr_overlap?(left, right)
        return true if left.nil? || right.nil?

        l = IPAddr.new(left)
        r = IPAddr.new(right)
        l.include?(r) || r.include?(l)
      end

      def loopback?(ip)
        parsed = IPAddr.new(ip)
        if parsed.ipv4?
          IPAddr.new("127.0.0.0/8").include?(parsed)
        else
          parsed == IPAddr.new("::1")
        end
      end
    end
  end
end
