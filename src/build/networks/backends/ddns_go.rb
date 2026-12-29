module Dotm
  module Networks
    module DdnsRecords
      module_function

      def address_source(validator, value, label, logical_interfaces: false)
        source = validator.mapping(value, [:domains, :interface, :urls], label, required: [:domains])
        source[:domains] = validator.list(source[:domains], "#{label} domains", allow_single: true) do |domain, at|
          canonical = validator.domain(domain, at).downcase
          if !canonical.include?(".") || canonical.bytesize > 253 ||
              canonical.split(".").any? { |part| part.bytesize > 63 } || canonical.match?(/\A[0-9.]+\z/)
            raise EvaluationError, "#{at} must be a fully qualified DNS name"
          end
          canonical
        end

        interface = source[:interface]
        urls = source[:urls]
        raise EvaluationError, "#{label} interface and urls are mutually exclusive" if interface && urls

        if !interface.nil?
          if logical_interfaces && Symbol === interface
            Networks.validate_name(interface, "#{label} interface")
          elsif !(String === interface && interface.ascii_only? && interface.match?(/\A[A-Za-z0-9_][A-Za-z0-9_.-]{0,14}\z/))
            raise EvaluationError, "#{label} interface must be a Linux network interface name"
          end
        elsif !urls.nil?
          source[:urls] = validator.list(urls, "#{label} urls", allow_single: true) do |url, at|
            https_url(validator, url, at)
          end
        end
        source
      end

      def https_url(validator, url, label)
        match = %r{\Ahttps://(?:\[([0-9A-Fa-f:.]+)\]|([A-Za-z0-9.-]+))(?::([0-9]{1,5}))?(?:[/?][A-Za-z0-9._~:/?@!$&'()*+;=%\[\]-]*)?\z}.match(url) if String === url && url.ascii_only?
        unless match && !url.match?(/%(?![0-9A-Fa-f]{2})/)
          raise EvaluationError, "#{label} must be an HTTPS URL without credentials, fragments or commas"
        end

        ipv6, host, port = match.captures
        if ipv6
          raise EvaluationError, "#{label} bracketed host must be IPv6" unless ipv6.include?(":")

          validator.ip(ipv6, "#{label} host")
        elsif host.match?(/\A[0-9.]+\z/)
          validator.ip(host, "#{label} host")
        else
          validator.domain(host, "#{label} host")
        end
        validator.port(port.to_i, "#{label} port") if port
        url
      end
    end

    module Backends
      class DdnsGo
        MODULE = "network/ddns-go"

        def initialize(registry, evaluation)
          @registry = registry
          @evaluation = evaluation
        end

        def compile!
          @registry.ddns_updates.sort_by(&:name).map do |update|
            options = update.options.dup
            details = {name: update.name.to_s, site: @registry.format_location(update.site)}
            [:ipv4, :ipv6].each do |family|
              config = options[family]
              next unless config

              interface = config[:interface]
              network = Symbol === interface ? interface.to_s : nil
              if network
                interface = resolve_interface(interface, update, family)
                options[family] = config.merge(interface: interface)
              end

              details[family] = {source: interface.nil? ? "url" : "interface"}
              details[family][:network] = network if network
              details[family][:interface] = interface if String === interface
            end

            details[:implementation] = @registry.generate_module(:ddns, name: update.name,
              arguments: {updates: {update.name => options}}, sites: [update.site], legacy_module: MODULE)
            details
          end
        end

        private

        def resolve_interface(name, update, family)
          label = "#{@registry.diagnostic_location(update.site)}: ddns #{update.name.inspect} #{family} interface"
          Networks.validate_name(name, label)
          if @registry.endpoints.key?(name)
            raise EvaluationError, "#{label} cannot use remote endpoint #{name.inspect}"
          end

          interface = @registry.egress_interface_for(name)
          if interface.nil? && @registry.easytiers.key?(name)
            raise EvaluationError, "#{label} references #{name.inspect}, which has no declared local interface"
          end
          raise EvaluationError, "#{label} references undeclared network #{name.inspect}" if interface.nil?

          interface
        end
      end
    end
  end
end
