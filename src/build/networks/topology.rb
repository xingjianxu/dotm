module Dotm
  module Networks
    AddressEntry = Data.define(:address, :name, :primary, :site)
    RouteEntry = Data.define(:to, :via, :metric, :site)
    Endpoint = Data.define(:name, :address, :family, :via, :site)
    Reservation = Data.define(:mac, :address, :hostname, :site)
    RaConfig = Data.define(:mode, :start_ip, :end_ip, :site)
    DelegateEntry = Data.define(:target, :subnet_id, :site)
    MasqueradeRule = Data.define(:from, :to, :source, :destination, :name, :site, :auto)
    ForwardRule = Data.define(:from, :to, :ipv6, :destination, :protocol, :ports, :name, :site, :auto)
    AllowInputRule = Data.define(:name, :protocol, :ports, :interface, :source, :site)
    PortForwardRule = Data.define(:name, :from, :protocol, :port, :to_address, :to_port, :destination, :site)
    CustomBackend = Data.define(:module_path, :options, :block, :site)
    DdnsUpdate = Data.define(:name, :options, :site)

    class EasyTier
      attr_reader :name, :sites, :peers, :listeners, :remote_subnets, :proxy_networks
      attr_accessor :interface, :interface_site,
        :address, :address_site,
        :dhcp, :dhcp_site,
        :network_name, :network_name_site,
        :network_key_secret, :network_key_secret_site,
        :extra_config, :extra_config_site

      def initialize(name, site)
        @name = name
        @sites = [site]
        @peers = []
        @listeners = []
        @remote_subnets = []
        @proxy_networks = []
      end

      def site = @sites.first

      def all_subnets
        list = []
        list << @address.subnet if @address
        list.concat(@remote_subnets)
        list.uniq.freeze
      end
    end

    class ProxyConfig
      attr_reader :name, :sites, :lan, :wan, :direct, :options
      attr_accessor :module_path, :module_path_site,
        :dns, :dns_site,
        :node_secrets, :node_secrets_site,
        :subscription_secrets, :subscription_secrets_site

      def initialize(name, site, module_path: nil)
        @name = name
        @sites = [site]
        @module_path = module_path
        @module_path_site = site if module_path
        @lan = []
        @wan = []
        @direct = []
        @options = {}
      end

      def site = @sites.first
    end

    class FirewallConfig
      attr_reader :sites, :masquerades, :forwards, :allow_inputs, :port_forwards, :mss_clamp, :auto_mss_clamp
      attr_accessor :role, :role_site,
        :input_policy, :input_policy_site,
        :forward_policy, :forward_policy_site,
        :ipv6_forward_policy, :ipv6_forward_policy_site,
        :extra_config, :extra_config_site,
        :mss_clamp_disabled, :mss_clamp_site

      def initialize(site)
        @sites = [site]
        @masquerades = []
        @forwards = []
        @allow_inputs = []
        @port_forwards = []
        @mss_clamp = []
        @auto_mss_clamp = []
        @mss_clamp_disabled = false
      end

      def site = @sites.first
      def mss_clamp_disabled? = @mss_clamp_disabled

      def effective_role(registry)
        return @role unless @role.nil?
        return :gateway if registry.router_mode? ||
          !@masquerades.empty? || !@forwards.empty? || !@port_forwards.empty? ||
          !@mss_clamp.empty? || !@auto_mss_clamp.empty? ||
          !@forward_policy.nil? || !@ipv6_forward_policy.nil?

        :host
      end
    end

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
        :upstream_network, :upstream_ips, :upstream_site, :upstream_inferred
      attr_reader :hosts, :forward_zones, :record_sites, :record_candidates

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
        @record_sites = {}
        @record_candidates = []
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
        :dhcp, :ra, :pppoe,
        :internet_via, :internet_via_ipv6, :internet_via_site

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
