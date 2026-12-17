require "json"
require "ripper"

# The AST identifies the exact direct DSL call. Lexing its argument span also
# excludes heredocs and expressions Ruby may fold into an AST string node.
class GitModuleCall
  def initialize(source, line, user)
    @source = source
    @line = line
    @user = user
    @offsets = [0]
    source.each_line { |text| @offsets << @offsets.last + text.bytesize }
    @tokens = Ripper.lex(source).reject { |_, kind, _, _| kind == :on_sp }
    @token_positions = @tokens.each_with_index.to_h { |(position, _, _, _), index| [position, index] }
  end

  def rewrite(changes)
    tree = RubyVM::AbstractSyntaxTree.parse(@source)
    calls = direct_calls(tree).select { |node| node.first_lineno == @line }
    return unless calls.length == 1

    _, args = call(calls.first)
    args = arguments(args)
    return unless args.length == 2

    name, options = args
    return unless literal(name) == "dev/git" && options&.type == :HASH

    keywords = {}
    arguments(options.children.first).each_slice(2) do |key_node, value|
      return unless [:LIT, :SYM].include?(key_node&.type) && value

      key = key_node.children.first
      return unless key.is_a?(Symbol) && !keywords.key?(key)

      keywords[key] = value
    end

    edits = changes.map do |key, (old_value, new_value)|
      node = keywords[key.to_sym]
      return unless literal(node) == old_value

      [*span(node), new_value.dump]
    end
    text = @source
    edits.sort.reverse_each do |start, finish, replacement|
      text = text.byteslice(0, start) + replacement + text.byteslice(finish..)
    end
    text
  end

  private

  def arguments(node)
    node&.type == :LIST ? node.children[0...-1] : []
  end

  def call(node)
    case node&.type
    when :FCALL then node.children
    when :CALL
      receiver, name, args = node.children
      [name, args] if receiver&.type == :SELF
    end
  end

  def span(node)
    [@offsets.fetch(node.first_lineno - 1) + node.first_column,
     @offsets.fetch(node.last_lineno - 1) + node.last_column]
  end

  def literal(node)
    return unless node&.type == :STR && node.first_lineno == node.last_lineno

    first = @token_positions[[node.first_lineno, node.first_column]]
    last = @token_positions[[node.last_lineno, node.last_column - 1]]
    return unless first && last && (1..2).cover?(last - first)
    return unless ["\"", "'"].include?(@tokens[first][2]) &&
      ((last == first + 1) || @tokens[first + 1][1] == :on_tstring_content) &&
      @tokens[first][1] == :on_tstring_beg && @tokens[last][1] == :on_tstring_end
    return if [:on_tstring_beg, :on_heredoc_beg].include?(@tokens[last + 1]&.[](1))

    node.children.first
  end

  def direct_calls(node)
    case node&.type
    when :SCOPE then direct_calls(node.children.last)
    when :BLOCK then node.children.flat_map { |child| direct_calls(child) }
    when :ITER
      invocation, body = node.children
      name, args = call(invocation)
      args = arguments(args)
      if name == :for_user && args.length == 1 && @user && literal(args.first) == @user
        direct_calls(body)
      else
        []
      end
    else
      call(node)&.first == :use_module ? [node] : []
    end
  end
end

request = JSON.parse(STDIN.read)
puts JSON.generate(GitModuleCall.new(request.fetch("source"), request.fetch("line"), request.fetch("user"))
  .rewrite(request.fetch("changes")))
