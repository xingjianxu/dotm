module Dotm
  module Networks
    module Backends
      class Sysctl
        def initialize(registry, evaluation)
          @registry = registry
          @evaluation = evaluation
        end

        def compile!
          sysctl = {}
          sites = []
          if @registry.router_mode?
            sites << @registry.router_site if @registry.router_site
            sites.concat(@registry.pppoes.values.map(&:site))
            # Match the system/base keys used by the compatibility evaluator.
            sysctl["net.ipv4.ip_forward"] = true
            sysctl["net.ipv4.conf.all.send_redirects"] = false

            @registry.networks.each_value do |network|
              sites << network.site if network.kind == :lan || network.ra || network.dhcp || network.internet_via
              next unless network.kind == :lan

              sysctl["net/ipv4/conf/#{network.interface}/send_redirects"] = false
            end

            if @registry.ipv6_routing?
              sysctl["net.ipv6.conf.all.forwarding"] = true
              @registry.pppoes.each_value do |pppoe|
                next unless pppoe.ipv6_enabled?

                sysctl["net/ipv6/conf/#{pppoe.ifname}/accept_ra"] = 2
              end
            end
          end

          dae_lans = @registry.proxies.values.flat_map do |proxy|
            next [] unless proxy.module_path.nil? && !proxy.lan.empty?

            interfaces = proxy.lan.filter_map { |item| Symbol === item ? @registry.egress_interface_for(item) : item }
            sites << proxy.site unless interfaces.empty?
            interfaces
          end.uniq
          unless dae_lans.empty?
            sysctl["net.ipv4.ip_forward"] = true
            sysctl["net.ipv4.conf.all.send_redirects"] = false
            dae_lans.each do |iface|
              sysctl["net/ipv4/conf/#{iface}/send_redirects"] = false
              sysctl["net/ipv6/conf/#{iface}/forwarding"] = true
            end
          end

          return if sysctl.empty?

          site = @registry.router_site ||
            @registry.proxies.values.first&.site ||
            @registry.pppoes.values.first&.site ||
            @registry.networks.values.first&.site
          @registry.generate_module(:sysctl, name: :routing, arguments: {sysctl: sysctl},
            sites: [site, *sites], legacy_module: "system/base", dependency: !@registry.router?)
        end
      end
    end
  end
end
