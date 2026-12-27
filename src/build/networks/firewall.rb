module Dotm
  module Networks
    class FirewallDSL < Block
      def initialize(registry, context, firewall)
        super(registry, context)
        @firewall = firewall
        @validate = context.validate
      end

      def role(value)
        site = statement_site(__method__, block_given?)
        unless %i[host gateway].include?(value)
          raise EvaluationError, "#{loc(site)}: firewall role must be :host or :gateway, got #{value.inspect}"
        end
        set_scalar(:role, value, site, "role")
      end

      def input_policy(value)
        site = statement_site(__method__, block_given?)
        unless %i[unmanaged drop].include?(value)
          raise EvaluationError, "#{loc(site)}: firewall input_policy must be :unmanaged or :drop, got #{value.inspect}"
        end
        set_scalar(:input_policy, value, site, "input_policy")
      end

      def forward_policy(value)
        site = statement_site(__method__, block_given?)
        unless %i[accept drop unmanaged].include?(value)
          raise EvaluationError, "#{loc(site)}: firewall forward_policy must be :accept, :drop or :unmanaged, got #{value.inspect}"
        end
        set_scalar(:forward_policy, value, site, "forward_policy")
      end

      def ipv6_forward_policy(value)
        site = statement_site(__method__, block_given?)
        unless %i[accept drop unmanaged].include?(value)
          raise EvaluationError, "#{loc(site)}: firewall ipv6_forward_policy must be :accept, :drop or :unmanaged, got #{value.inspect}"
        end
        set_scalar(:ipv6_forward_policy, value, site, "ipv6_forward_policy")
      end

      def masquerade(from, to:, source: nil, destination: nil, name: nil)
        site = statement_site(__method__, block_given?)
        label = "#{loc(site)}: firewall masquerade"
        Networks.validate_name(from, "#{label} from")
        Networks.validate_name(to, "#{label} to:")
        Networks.validate_name(name, "#{label} name:") unless name.nil?
        src = Address.parse(source, "#{label} source:", family: :ipv4, route: true).subnet unless source.nil?
        dest = if destination.nil?
          nil
        elsif String === destination && destination.include?("/")
          Address.parse(destination, "#{label} destination:", family: :ipv4, route: true).subnet
        else
          Networks.parse_ip(destination, "#{label} destination:", family: :ipv4).first
        end
        @firewall.masquerades << MasqueradeRule.new(
          from: from, to: to, source: src, destination: dest,
          name: name, site: site, auto: false
        )
      end

      def forward(from, to:, ipv6: false, destination: Context::UNSET, protocol: Context::UNSET, ports: Context::UNSET, name: nil)
        site = statement_site(__method__, block_given?)
        label = "#{loc(site)}: firewall forward"
        Networks.validate_name(from, "#{label} from")
        Networks.validate_name(to, "#{label} to:")
        Networks.validate_name(name, "#{label} name:") unless name.nil?
        unless ipv6.equal?(true) || ipv6.equal?(false)
          raise EvaluationError, "#{label} ipv6: must be true or false"
        end
        restrictions = [destination, protocol, ports]
        if restrictions.all? { |value| value.equal?(Context::UNSET) }
          protocol = ports = nil
        elsif !ipv6
          raise EvaluationError, "#{label} IPv4 only supports interface pairs; omit destination:, protocol: and ports:"
        elsif restrictions.any? { |value| value.equal?(Context::UNSET) || value.nil? }
          raise EvaluationError, "#{label} IPv6 requires destination, protocol and ports together"
        else
          dest = Networks.parse_ip(destination, "#{label} destination:", family: :ipv6).first
          if IPAddr.new(dest).ipv4_mapped?
            raise EvaluationError, "#{label} destination cannot be an IPv4-mapped address"
          end
          ports = service_ports(protocol, ports, label)
        end
        @firewall.forwards << ForwardRule.new(
          from: from, to: to, ipv6: ipv6,
          destination: dest, protocol: protocol, ports: ports,
          name: name, site: site, auto: false
        )
      end

      def allow_input(name = nil, protocol:, ports:, interface: nil, source: nil)
        site = statement_site(__method__, block_given?)
        label = "#{loc(site)}: firewall allow_input"
        Networks.validate_name(name, "#{label} name") unless name.nil?
        ports = service_ports(protocol, ports, label)
        unless interface.nil? || Symbol === interface
          interface = Networks.validate_interface(interface, "#{label} interface:", allow_loopback: true)
        end
        source = input_source(source, "#{label} source:") unless source.nil?
        @firewall.allow_inputs << AllowInputRule.new(
          name: name, protocol: protocol, ports: ports,
          interface: interface, source: source, site: site
        )
      end

      def port_forward(name = nil, from:, protocol:, port:, to_address:, to_port: nil, destination: nil)
        site = statement_site(__method__, block_given?)
        label = "#{loc(site)}: firewall port_forward"
        Networks.validate_name(name, "#{label} name") unless name.nil?
        Networks.validate_name(from, "#{label} from:")
        @validate.enum(protocol, [:tcp, :udp, :tcp_udp], "#{label} protocol")
        @validate.port(port, "#{label} port")
        @validate.port(to_port, "#{label} to_port") unless to_port.nil?
        to_address = Networks.parse_ip(to_address, "#{label} to_address:", family: :ipv4).first
        destination = Networks.parse_ip(destination, "#{label} destination:", family: :ipv4).first unless destination.nil?
        @firewall.port_forwards << PortForwardRule.new(
          name: name, from: from, protocol: protocol, port: port,
          to_address: to_address, to_port: to_port, destination: destination, site: site
        )
      end

      def mss_clamp(value)
        site = statement_site(__method__, block_given?)
        @firewall.mss_clamp_site ||= site
        if value.nil? || value.equal?(false)
          @firewall.mss_clamp_disabled = true
          return
        end
        @firewall.mss_clamp_disabled = false
        items = Array === value ? value : [value]
        items.each do |item|
          if Symbol === item
            Networks.validate_name(item, "#{loc(site)}: firewall mss_clamp")
          else
            Networks.validate_interface(item, "#{loc(site)}: firewall mss_clamp")
          end
          @firewall.mss_clamp << item unless @firewall.mss_clamp.include?(item)
        end
      end

      def extra_config(value)
        site = statement_site(__method__, block_given?)
        require_legacy_option!("firewall extra_config", "network/nftables", site)
        set_scalar(:extra_config, value, site, "extra_config")
      end

      private

      def loc(site) = @registry.format_location(site)

      def input_source(value, label)
        host, prefix = value.split("/", 2) if String === value
        ip, family = Networks.parse_ip(host, label)
        return ip unless prefix

        limit = family == :ipv4 ? 32 : 128
        unless prefix.match?(/\A(?:0|[1-9][0-9]{0,2})\z/) && prefix.to_i <= limit
          raise EvaluationError, "#{label} has an invalid CIDR prefix"
        end
        "#{IPAddr.new(ip).mask(prefix.to_i)}/#{prefix}".freeze
      end

      def service_ports(protocol, ports, label)
        @validate.enum(protocol, [:tcp, :udp, :tcp_udp], "#{label} protocol")
        values = @validate.list(ports, "#{label} ports", allow_single: true) do |item, item_label|
          @validate.port(item, item_label)
        end
        values.size == 1 ? values.first : values.sort.freeze
      end

      def set_scalar(attr, value, site, field)
        previous_site = @firewall.public_send("#{attr}_site")
        if previous_site
          previous = @firewall.public_send(attr)
          if previous != value
            raise EvaluationError, "#{loc(site)}: firewall #{field} conflicts with #{previous.inspect} at #{loc(previous_site)}"
          end
        end
        @firewall.public_send("#{attr}=", value)
        @firewall.public_send("#{attr}_site=", site)
      end
    end
  end
end
