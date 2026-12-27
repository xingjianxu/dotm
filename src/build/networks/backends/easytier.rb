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
          args = {}
          unless @registry.dsl_v2?
            args[:network_name] = et.network_name
            args[:network_key_secret] = et.network_key_secret
          end
          args[:interface] = et.interface unless et.interface.nil?
          args[:ipv4] = et.address.cidr if et.address
          args[:dhcp] = et.dhcp unless et.dhcp.nil?
          args[:peers] = et.peers unless et.peers.empty?
          args[:listeners] = et.listeners unless et.listeners.empty?
          args[:proxy_networks] = et.proxy_networks unless et.proxy_networks.empty?
          args[:extra_config] = et.extra_config unless et.extra_config.nil?

          @registry.generate_module(:mesh, name: et.name, arguments: args, sites: et.sites, legacy_module: "network/easytier")
        end
      end
    end
  end
end
