module Dotm
  module Networks
    INTERFACE_PATTERN = /\A[A-Za-z0-9_.-]{1,15}\z/.freeze
    NAME_PATTERN = /\A[a-z][a-z0-9_]{0,63}\z/.freeze
    CIDR_PATTERN = /\A([^\/]+)\/(\d{1,3})\z/.freeze
    IP_REJECT_PATTERN = /[[:space:][:cntrl:]\/%\[\]]/.freeze

    module_function

    def validate_name(name, label)
      unless Symbol === name && NAME_PATTERN.match?(name.name)
        raise EvaluationError, "#{label} must be a lowercase symbol matching /[a-z][a-z0-9_]*/ (1..64 chars), got #{name.inspect}"
      end

      name
    end

    def validate_interface(value, label, allow_loopback: false)
      unless String === value && value.valid_encoding? && value.ascii_only? &&
          INTERFACE_PATTERN.match?(value) && !%w[. ..].include?(value) && (allow_loopback || value != "lo")
        suffix = allow_loopback ? "" : ", not lo"
        raise EvaluationError, "#{label} must be a literal Linux interface name (1..15 ASCII chars#{suffix})"
      end

      value.dup.freeze
    end

    def parse_ip(value, label, family: nil)
      unless String === value && value.valid_encoding? && !value.empty? && !IP_REJECT_PATTERN.match?(value)
        raise EvaluationError, "#{label} must be a literal IPv4 or IPv6 address"
      end

      parsed = IPAddr.new(value)
      actual = parsed.ipv4? ? :ipv4 : :ipv6
      if family && actual != family
        raise EvaluationError, "#{label} must be #{family == :ipv4 ? 'IPv4' : 'IPv6'}, got #{value.inspect}"
      end

      [parsed.to_s.freeze, actual]
    rescue IPAddr::Error
      raise EvaluationError, "#{label} must be a literal IPv4 or IPv6 address"
    end

    def format_location(evaluation, site)
      site ? evaluation.format_location(site) : "networks"
    end

    class Address
      attr_reader :address, :prefix, :family

      def self.parse(value, label, family: nil, route: false)
        unless String === value && value.valid_encoding? && (match = CIDR_PATTERN.match(value))
          raise EvaluationError, "#{label} requires a CIDR address like 192.168.10.1/24 or fd00::1/64"
        end

        ip_text, prefix_text = match.captures
        if ip_text.empty? || IP_REJECT_PATTERN.match?(ip_text)
          raise EvaluationError, "#{label} requires a valid IP address before /"
        end

        parsed = IPAddr.new(ip_text)
        actual = parsed.ipv4? ? :ipv4 : :ipv6
        if family && actual != family
          raise EvaluationError, "#{label} must be #{actual == :ipv4 ? 'IPv6' : 'IPv4'}, got #{value.inspect}"
        end

        max_prefix = actual == :ipv4 ? 32 : 128
        min_prefix = route ? 0 : 1
        prefix = Integer(prefix_text, 10)
        unless (min_prefix..max_prefix).cover?(prefix)
          raise EvaluationError, "#{label} prefix must be in #{min_prefix}..#{max_prefix}"
        end

        if route && parsed.mask(prefix) != parsed
          raise EvaluationError, "#{label} must be a network address for its prefix: #{value.inspect}"
        end

        new(parsed, prefix, actual)
      rescue IPAddr::Error, ArgumentError
        raise EvaluationError, "#{label} requires a valid CIDR address, got #{value.inspect}"
      end

      def initialize(ipaddr, prefix, family)
        @network_addr = ipaddr.mask(prefix).freeze
        @ipaddr = ipaddr.freeze
        @family = family
        @prefix = prefix
        @address = @ipaddr.to_s.freeze
        @cidr = "#{@address}/#{@prefix}".freeze
        @network = @network_addr.to_s.freeze
        @subnet = "#{@network}/#{@prefix}".freeze
        @netmask = compute_netmask.freeze
        @broadcast = ipv4? ? compute_broadcast.freeze : nil
        freeze
      end

      def ipv4? = @family == :ipv4
      def ipv6? = @family == :ipv6
      def cidr = @cidr
      def subnet = @subnet
      def network = @network
      def netmask = @netmask
      def to_s = @cidr

      def broadcast
        raise EvaluationError, "broadcast is only defined for IPv4 addresses (#{@cidr})" unless ipv4?

        @broadcast
      end

      def host(offset)
        unless Integer === offset && offset >= 0
          raise EvaluationError, "host offset must be a non-negative integer, got #{offset.inspect}"
        end

        bits = ipv4? ? 32 : 128
        host_bits = bits - @prefix
        size = 1 << host_bits
        if offset >= size
          raise EvaluationError, "host offset #{offset} is out of range for #{@subnet} (0..#{size - 1})"
        end

        IPAddr.new(@network_addr.to_i + offset, @ipaddr.family).to_s.freeze
      end

      def contains?(ip_or_address)
        other = ip_or_address.is_a?(Address) ? IPAddr.new(ip_or_address.address) : IPAddr.new(ip_or_address.to_s)
        return false unless (other.ipv4? ? :ipv4 : :ipv6) == @family

        @network_addr == other.mask(@prefix)
      end

      def overlaps?(other)
        return false unless other.is_a?(Address) && other.family == @family

        min_prefix = [@prefix, other.prefix].min
        IPAddr.new(@network).mask(min_prefix) == IPAddr.new(other.network).mask(min_prefix)
      end

      def to_h
        base = {
          address: @address,
          cidr: @cidr,
          prefix: @prefix,
          subnet: @subnet,
          network: @network,
          netmask: @netmask,
          family: @family
        }
        base[:broadcast] = @broadcast if ipv4?
        base
      end

      def ==(other)
        other.is_a?(Address) &&
          @family == other.family &&
          @address == other.address &&
          @prefix == other.prefix
      end

      def eql?(other)
        self == other
      end

      def hash
        [Address, @family, @address, @prefix].hash
      end

      private

      def compute_netmask
        bits = ipv4? ? 32 : 128
        full = (1 << bits) - 1
        mask_int = @prefix.zero? ? 0 : (full << (bits - @prefix)) & full
        IPAddr.new(mask_int, @ipaddr.family).to_s
      end

      def compute_broadcast
        mask_int = (1 << (32 - @prefix)) - 1
        IPAddr.new(@network_addr.to_i | mask_int, Socket::AF_INET).to_s
      end
    end
  end
end
