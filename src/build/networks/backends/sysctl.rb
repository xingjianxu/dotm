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
          if @registry.router_mode?
            # Match system/base default global key names exactly to avoid duplicate key conflicts.
            sysctl["net.ipv4.ip_forward"] = true
            sysctl["net.ipv4.conf.all.send_redirects"] = false

            @registry.networks.each_value do |network|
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

          return if sysctl.empty?

          site = @registry.router_site || @registry.pppoes.values.first&.site || @registry.networks.values.first&.site
          call = ModuleCall.new(site, [], nil, nil, {sysctl: sysctl}, [site], true)
          @evaluation.modules.add("system/base", nil, call)
        end
      end
    end
  end
end
