module Dotm
  module Networks
    class DnsDSL < Block
      def nameservers(*values)
        site = statement_site(__method__, block_given?)
        label = "#{loc(site)}: dns nameservers"
        flat = values.flatten
        raise EvaluationError, "#{label} requires one or more IP addresses" if flat.empty?

        parsed = flat.map { |item| Networks.parse_ip(item, label).first }.uniq
        if parsed.length > 3
          raise EvaluationError, "#{label} accepts up to three distinct nameservers"
        end
        @registry.set_dns_nameservers(parsed, site)
      end

      def domain(value)
        site = statement_site(__method__, block_given?)
        label = "#{loc(site)}: dns domain"
        check_domain(value, label)
        dns = @registry.dns
        if dns.domain && dns.domain != value.downcase
          raise EvaluationError, "#{label} conflicts with #{dns.domain.inspect} at #{loc(dns.domain_site)}"
        end
        dns.domain = value.downcase.freeze
        dns.domain_site = site
      end

      def search(*values)
        site = statement_site(__method__, block_given?)
        label = "#{loc(site)}: dns search"
        flat = values.flatten
        raise EvaluationError, "#{label} requires one or more domain names" if flat.empty?

        domains = flat.map { |item| check_domain(item, label).downcase.freeze }.uniq
        dns = @registry.dns
        if dns.search && dns.search != domains
          raise EvaluationError, "#{label} conflicts with #{dns.search.inspect} at #{loc(dns.search_site)}"
        end
        dns.search = domains.freeze
        dns.search_site = site
      end

      def upstream(*values)
        site = statement_site(__method__, block_given?)
        label = "#{loc(site)}: dns upstream"
        flat = values.flatten
        raise EvaluationError, "#{label} requires a network symbol or one or more IP addresses" if flat.empty?

        dns = @registry.dns
        if flat.length == 1 && Symbol === flat.first
          sym = Networks.validate_name(flat.first, label)
          if dns.upstream_ips
            raise EvaluationError, "#{label} conflicts with IP upstream at #{loc(dns.upstream_site)}"
          end
          if dns.upstream_network && dns.upstream_network != sym
            raise EvaluationError, "#{label} conflicts with #{dns.upstream_network.inspect} at #{loc(dns.upstream_site)}"
          end
          dns.upstream_network = sym
          dns.upstream_site = site
        else
          ips = flat.map { |item| Networks.parse_ip(item, label).first }.uniq
          if dns.upstream_network
            raise EvaluationError, "#{label} conflicts with network upstream #{dns.upstream_network.inspect} at #{loc(dns.upstream_site)}"
          end
          if dns.upstream_ips && dns.upstream_ips != ips
            raise EvaluationError, "#{label} conflicts with previous upstream at #{loc(dns.upstream_site)}"
          end
          dns.upstream_ips = ips.freeze
          dns.upstream_site = site
        end
      end

      def hosts(entries)
        site = statement_site(__method__, block_given?)
        merge_domain_map(:hosts, entries, "#{loc(site)}: dns hosts", site)
      end

      def forward_zones(entries)
        site = statement_site(__method__, block_given?)
        merge_domain_map(:forward_zones, entries, "#{loc(site)}: dns forward_zones", site)
      end

      private

      def loc(site) = @registry.format_location(site)

      def check_domain(value, label)
        unless String === value && value.ascii_only? &&
            value.match?(/\A[A-Za-z0-9](?:[A-Za-z0-9-]*[A-Za-z0-9])?(?:\.[A-Za-z0-9](?:[A-Za-z0-9-]*[A-Za-z0-9])?)*\z/) &&
            value.bytesize <= 253
          raise EvaluationError, "#{label} must be a valid ASCII domain name, got #{value.inspect}"
        end

        value
      end

      def merge_domain_map(kind, entries, label, site)
        target = @registry.dns.public_send(kind)
        sites = @registry.dns.record_sites
        raise EvaluationError, "#{label} must be a Hash" unless Hash === entries

        entries.each do |domain, value|
          key = check_domain(domain.to_s, "#{label} key").downcase
          list = Array === value ? value : [value]
          raise EvaluationError, "#{label}[#{key.inspect}] must not be empty" if list.empty?

          ips = list.map { |ip| Networks.parse_ip(ip, "#{label}[#{key.inspect}]").first }.uniq.freeze
          if @registry.dsl_v2?
            @registry.dns.record_candidates << [kind, key, ips, site]
          elsif target.key?(key) && target[key] != ips
            raise EvaluationError, "#{label}[#{key.inspect}] conflicts with previous declaration (#{loc(sites.fetch([kind, key]))})"
          end
          sites[[kind, key]] ||= site
          target[key] ||= ips
        end
      end
    end

    class DhcpDSL < Block
      def initialize(registry, context, dhcp)
        super(registry, context)
        @dhcp = dhcp
      end

      def reservation(mac, address, hostname: nil)
        site = statement_site(__method__, block_given?)
        label = "#{@registry.format_location(site)}: dhcp reservation"
        unless String === mac && mac.ascii_only? && mac.downcase.match?(/\A(?:[0-9a-f]{2}:){5}[0-9a-f]{2}\z/)
          raise EvaluationError, "#{label} MAC must be colon-separated hex (aa:bb:cc:dd:ee:ff), got #{mac.inspect}"
        end

        normalized_mac = mac.downcase.freeze
        addr = if Integer === address
          raise EvaluationError, "#{label} host offset must be >= 0" if address < 0

          address
        else
          Networks.parse_ip(address, "#{label} address", family: :ipv4).first
        end
        unless hostname.nil? || (String === hostname && hostname.ascii_only? && hostname.match?(/\A[A-Za-z0-9][A-Za-z0-9-]{0,62}\z/))
          raise EvaluationError, "#{label} hostname must be a single DNS label, got #{hostname.inspect}"
        end
        @dhcp.reservations << Reservation.new(normalized_mac, addr, hostname&.downcase&.freeze, site)
      end
    end
  end
end
