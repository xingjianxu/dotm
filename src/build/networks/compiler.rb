module Dotm
  module Networks
    class Compiler
      def initialize(registry, evaluation)
        @registry = registry
        @evaluation = evaluation
      end

      def compile!
        Backends::NetworkManager.new(@registry, @evaluation).compile!
        Backends::Pppoe.new(@registry, @evaluation).compile!
        Backends::Dnsmasq.new(@registry, @evaluation).compile!
        Backends::Sysctl.new(@registry, @evaluation).compile!
        Backends::Nftables.new(@registry, @evaluation).compile!
      end
    end
  end
end
