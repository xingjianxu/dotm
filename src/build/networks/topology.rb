module Dotm
  module Networks
    AddressEntry = Data.define(:address, :name, :primary, :site)
    RouteEntry = Data.define(:to, :via, :metric, :site)
    Endpoint = Data.define(:name, :address, :family, :via, :site)
    Reservation = Data.define(:mac, :address, :hostname, :site)
    RaConfig = Data.define(:mode, :start_ip, :end_ip, :site)
    DelegateEntry = Data.define(:target, :subnet_id, :site)

    class DhcpConfig
      attr_reader :range, :start_ip, :end_ip, :lease, :gateway, :dns_servers, :reservations, :site

      def initialize(range:, start_ip:, end_ip:, lease:, gateway:, dns_servers:, site:)
        @range = range
        @start_ip = start_ip
        @end_ip = end_ip
        @lease = lease
        @gateway = gateway
        @dns_servers = dns_servers
        @reservations = []
        @site = site
      end
    end

    class Pppoe
      attr_reader :name, :sites, :delegates
      attr_accessor :over, :over_site,
        :peer_name, :peer_name_site,
        :ifname, :ifname_site,
        :username, :username_site,
        :username_secret, :username_secret_site,
        :password_secret, :password_secret_site,
        :enabled, :enabled_site,
        :restart_on_change, :restart_on_change_site,
        :mtu, :mtu_site,
        :mru, :mru_site,
        :auth, :auth_site,
        :persist, :persist_site,
        :default_route, :default_route_site,
        :route_metric, :route_metric_site,
        :use_peer_dns, :use_peer_dns_site,
        :ipv6, :ipv6_site,
        :extra_config, :extra_config_site

      def initialize(name, site)
        @name = name
        @sites = [site]
        @delegates = []
        @ifname = "ppp0"
      end

      def site = @sites.first
      def peer_name = @peer_name || @name.to_s
      def ipv6_enabled? = @ipv6.nil? ? true : @ipv6

      def effective_use_peer_dns(registry)
        return @use_peer_dns unless @use_peer_dns.nil?
        return :file if registry.dns_upstream_points_to?(self)

        nil
      end
    end

    class DnsConfig
      attr_accessor :nameservers, :nameservers_site,
        :domain, :domain_site,
        :search, :search_site,
        :upstream_network, :upstream_ips, :upstream_site
      attr_reader :hosts, :forward_zones

      def initialize
        @nameservers = nil
        @nameservers_site = nil
        @domain = nil
        @domain_site = nil
        @search = nil
        @search_site = nil
        @upstream_network = nil
        @upstream_ips = nil
        @upstream_site = nil
        @hosts = {}
        @forward_zones = {}
      end

      def has_upstream?
        !@upstream_network.nil? || !@upstream_ips.nil?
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
        :extra_config, :extra_config_site,
        :dhcp, :ra, :pppoe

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
