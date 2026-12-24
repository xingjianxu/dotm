module Dotm
  module Networks
    module Backends
      class EasyTier
        def initialize(registry, evaluation)
          @registry = registry
          @evaluation = evaluation
        end

        def compile!
          return if @registry.easytiers.empty?

          et = @registry.easytiers.values.first
          args = {
            network_name: et.network_name,
            network_key_secret: et.network_key_secret
          }
          args[:interface] = et.interface unless et.interface.nil?
          args[:ipv4] = et.address.cidr if et.address
          args[:dhcp] = et.dhcp unless et.dhcp.nil?
          args[:peers] = et.peers unless et.peers.empty?
          args[:listeners] = et.listeners unless et.listeners.empty?
          args[:proxy_networks] = et.proxy_networks unless et.proxy_networks.empty?
          args[:extra_config] = et.extra_config unless et.extra_config.nil?

          call = ModuleCall.new(et.site, [], nil, nil, args, [et.site], true)
          @evaluation.modules.add("network/easytier", nil, call)
        end
      end
    end
  end
end
