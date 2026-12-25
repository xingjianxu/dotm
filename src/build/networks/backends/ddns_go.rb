module Dotm
  module Networks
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

            call = ModuleCall.new(update.site, [], nil, nil, {updates: {update.name => options}}, [update.site], true)
            @evaluation.modules.add(MODULE, nil, call)
            details
          end
        end

        private

        def resolve_interface(name, update, family)
          label = "#{@registry.format_location(update.site)}: ddns #{update.name.inspect} #{family} interface"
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
