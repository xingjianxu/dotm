module Dotm
  module Networks
    AddressEntry = Data.define(:address, :name, :primary, :site)
    RouteEntry = Data.define(:to, :via, :metric, :site)
    Endpoint = Data.define(:name, :address, :family, :via, :site)

    class DnsConfig
      attr_accessor :nameservers, :nameservers_site

      def initialize
        @nameservers = nil
        @nameservers_site = nil
      end
    end

    class Network
      attr_reader :name, :kind, :sites, :addresses, :routes
      attr_accessor :interface, :interface_site,
        :ipv4_method, :ipv4_method_site,
        :ipv6_method, :ipv6_method_site,
        :ipv4_gateway, :ipv4_gateway_site,
        :ipv6_gateway, :ipv6_gateway_site,
        :ipv4_ignore_auto_dns, :ipv4_ignore_auto_dns_site,
        :ipv6_ignore_auto_dns, :ipv6_ignore_auto_dns_site,
        :ipv4_route_metric, :ipv4_route_metric_site,
        :ipv6_route_metric, :ipv6_route_metric_site,
        :ipv4_never_default, :ipv4_never_default_site,
        :ipv6_never_default, :ipv6_never_default_site,
        :autoconnect, :autoconnect_site,
        :autoconnect_priority, :autoconnect_priority_site,
        :activate, :activate_site,
        :extra_config, :extra_config_site

      def initialize(name, kind, site)
        @name = name
        @kind = kind
        @sites = [site]
        @addresses = []
        @routes = []
      end

      def site = @sites.first

      def addresses_for(family)
        @addresses.select { |entry| entry.address.family == family }
      end

      def primary_address(family)
        entries = addresses_for(family)
        explicit = entries.find(&:primary)
        (explicit || entries.first)&.address
      end

      def named_addresses
        @addresses.each_with_object({}) do |entry, result|
          result[entry.name] = entry.address if entry.name
        end
      end

      def routes_for(family)
        @routes.select { |route| route.to.family == family }
      end
    end
  end
end
