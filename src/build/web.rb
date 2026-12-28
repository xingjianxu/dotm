module Dotm
  module Web
    module Queries
      include ContextQueries
      def params = super.dup.freeze
    end

    class Sites
      include Queries

      def initialize(context, evaluation, validator, &register)
        @context = context
        @evaluation = evaluation
        @validator = validator
        @register = register
      end

      def site(address, &block)
        site = @context.__send__(:source_location)
        label = "#{@evaluation.format_location(site)}: web site"
        raise EvaluationError, "#{label} requires a block" unless block

        Web.validate_address(@validator, address, "#{label} address", upstream: false)
        address = address.dup.freeze
        definition = Site.new(@context, @evaluation, @validator, label)
        definition.instance_eval(&block)
        @register.call(address, definition.options, site)
        nil
      end
    end

    class Site
      include Queries

      def initialize(context, evaluation, validator, label)
        @context = context
        @evaluation = evaluation
        @validator = validator
        @label = label
      end

      def reverse_proxy(address)
        label = method_label(:reverse_proxy)
        raise EvaluationError, "#{label} does not accept a block" if block_given?

        Web.validate_address(@validator, address, label, upstream: true)
        set(:reverse_proxy, address, label)
      end

      def file_server(path)
        label = method_label(:file_server)
        raise EvaluationError, "#{label} does not accept a block" if block_given?

        unless String === path && path.valid_encoding? && path.start_with?("/") &&
            !path.match?(/[[:cntrl:]"\\{}`]/) && !path.split("/").include?("..")
          raise EvaluationError, "#{label} requires a literal absolute directory"
        end
        set(:file_server, path, label)
      end

      def options
        @options || raise(EvaluationError, "#{@label} requires reverse_proxy or file_server")
      end

      private

      def method_label(name)
        source = @context.__send__(:source_location)
        "#{@evaluation.format_location(source)}: web site #{name}"
      end

      def set(mode, value, label)
        if @options
          raise EvaluationError, "#{label}: web site accepts exactly one reverse_proxy or file_server"
        end

        @options = {mode => value.dup.freeze}.freeze
        nil
      end
    end

    HOST_AND_PORT = /\A([A-Za-z0-9.-]+|\[[0-9A-Fa-f:.]+\])(?::([0-9]{1,5}))?\z/

    def self.validate_address(validator, address, label, upstream:)
      if String === address && address.ascii_only?
        endpoint = upstream ? address : address.sub(%r{\Ahttps?://}, "")
        match = HOST_AND_PORT.match(endpoint)
      end
      unless match && (!upstream || match[2])
        expected = upstream ? "a single host:port" : "a single hostname or IP with optional HTTP(S) protocol and port"
        raise EvaluationError, "#{label} requires #{expected}"
      end

      host, port = match.captures
      if host.start_with?("[")
        ip = host[1...-1]
        raise EvaluationError, "#{label} requires IPv6 inside brackets" unless ip.include?(":")

        validator.ip(ip, label)
      elsif /\A[0-9.]+\z/.match?(host) && host.include?(".")
        validator.ip(host, label)
      else
        validator.domain(host, label)
      end
      validator.port(Integer(port, 10), label) if port
    end
  end

  class Context
    def web(&block)
      site = source_location
      label = "#{@evaluation.format_location(site)}: web"
      raise EvaluationError, "#{label} requires dsl 2" unless dsl_v2?
      raise EvaluationError, "#{label} is available in hosts and features; use a module dependency with hosts: inside modules" if @module_origin
      raise EvaluationError, "#{label} requires a block" unless block
      if @user_override
        STDERR.puts "warning: #{label} is system-only; ignoring for_user #{@user_override.inspect} and evaluating in system scope"
      end

      receiver = Web::Sites.new(self, @evaluation, validate) do |address, options, source|
        @evaluation.generate_module(:web, name: address, arguments: {hosts: {address => options}},
          sites: [source], user: nil, feature_calls: @feature_calls, workspace_callers: workspace_callers(source))
      end
      receiver.instance_eval(&block)
      nil
    end
  end
end
