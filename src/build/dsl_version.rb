# Shared by the full evaluator and the independent disk/installer readers.
# Never execute a host to determine its language version.
require "ripper"

module DotmDsl
  module_function

  def version(source, path, host: true)
    return 1 unless source.include?("dsl")

    tree = Ripper.sexp(source, path)
    unless tree
      RubyVM::InstructionSequence.compile(source, path)
      raise ArgumentError, "#{path}: invalid Ruby syntax"
    end
    markers = []
    pending = [tree]
    until pending.empty?
      node = pending.pop
      token = case node[0]
      when :command, :fcall, :vcall then node[1]
      when :command_call, :call
        node[3] if node.dig(1, 0) == :var_ref && node.dig(1, 1, 1) == "self"
      end
      markers << token if Array === token && token[1] == "dsl"
      node.reverse_each { |child| pending << child if Array === child }
    end
    return 1 if markers.empty?

    location = "#{path}:#{markers.last[2][0]}"
    raise ArgumentError, "#{location}: dsl 2 is only allowed in the host entry" unless host
    raise ArgumentError, "#{location}: duplicate dsl version" if markers.length > 1

    first = tree[1].find { |statement| statement[0] != :void_stmt }
    arguments = case first[0]
    when :command then first[2] if first[1] == markers.first
    when :method_add_arg
      first[2][1] if first[1] == [:fcall, markers.first] && first[2][0] == :arg_paren
    end
    unless arguments && arguments[0] == :args_add_block && arguments[2] == false &&
        Array === arguments[1] && arguments[1].first&.first(2) == [:@int, "2"]
      raise ArgumentError, "#{location}: expected literal dsl 2 as the first statement of the host entry"
    end
    args = arguments[1]
    return 2 if args.length == 1

    kw = args[1]
    pair = kw[1].first if kw[0] == :bare_assoc_hash && kw[1].length == 1
    if args.length == 2 && pair && pair[0] == :assoc_new && pair[1].first(2) == [:@label, "platform:"] &&
        pair[2][0] == :symbol_literal && pair[2][1][0] == :symbol && pair[2][1][1].first(2) == [:@ident, "arch"]
      return 2
    end
    raise ArgumentError, "#{location}: dsl 2 only supports a literal platform: :arch"
  end
end
