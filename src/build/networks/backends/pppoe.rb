module Dotm
  module Networks
    module Backends
      class Pppoe
        def initialize(registry, evaluation)
          @registry = registry
          @evaluation = evaluation
        end

        def compile!
          return if @registry.pppoes.empty?

          pppoe = @registry.pppoes.values.first
          carrier = @registry.networks.fetch(pppoe.over)
          args = {
            name: pppoe.peer_name,
            interface: carrier.interface,
            ifname: pppoe.ifname
          }
          args[:username] = pppoe.username unless pppoe.username.nil?
          args[:username_secret] = pppoe.username_secret unless pppoe.username_secret.nil?
          args[:password_secret] = pppoe.password_secret unless pppoe.password_secret.nil?
          args[:enabled] = pppoe.enabled unless pppoe.enabled.nil?
          args[:restart_on_change] = pppoe.restart_on_change unless pppoe.restart_on_change.nil?
          args[:mtu] = pppoe.mtu unless pppoe.mtu.nil?
          args[:mru] = pppoe.mru unless pppoe.mru.nil?
          args[:auth] = pppoe.auth unless pppoe.auth.nil?
          args[:persist] = pppoe.persist unless pppoe.persist.nil?
          args[:default_route] = pppoe.default_route unless pppoe.default_route.nil?
          args[:route_metric] = pppoe.route_metric unless pppoe.route_metric.nil?
          args[:ipv6] = pppoe.ipv6 unless pppoe.ipv6.nil?
          args[:extra_config] = pppoe.extra_config unless pppoe.extra_config.nil?

          effective_dns = pppoe.effective_use_peer_dns(@registry)
          args[:use_peer_dns] = effective_dns unless effective_dns.nil?

          unless pppoe.delegates.empty?
            downstream = {}
            pppoe.delegates.each do |delegate|
              target = @registry.networks.fetch(delegate.target)
              downstream[target.interface] = delegate.subnet_id
            end
            args[:dhcpv6_pd] = {downstream: downstream.sort.to_h}
          end

          @registry.generate_module(:pppoe, name: pppoe.name, arguments: args,
            sites: pppoe.sites + pppoe.delegates.map(&:site), legacy_module: "network/pppoe")
        end
      end
    end
  end
end
