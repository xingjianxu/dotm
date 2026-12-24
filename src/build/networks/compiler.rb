module Dotm
  module Networks
    class Compiler
      def initialize(registry, evaluation)
        @registry = registry
        @evaluation = evaluation
      end

      def compile!
        Backends::NetworkManager.new(@registry, @evaluation).compile!
      end
    end
  end
end
