module Dotm
  # Shared by nested DSL receivers. Only read operations are forwarded.
  module ContextQueries
    def host_id = @context.host_id
    def params = @context.params
    def param_provided?(name) = @context.param_provided?(name)

    def port(name, host: Context::UNSET)
      raise EvaluationError, "port does not accept a block" if block_given?
      @context.port(name, host: host)
    end
  end
end
