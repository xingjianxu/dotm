module DotmDisk
  class Files
    attr_reader :read_files

    def initialize(evaluation: nil)
      @evaluation = evaluation
      @root = without_tracking { File.realpath(Dir.pwd) }
      @prefix = @root.end_with?("/") ? @root : "#{@root}/"
      @stack = []
      @read_files = {}
      @sources = {}
    end

    def read(path)
      logical, real = without_tracking { resolve(path) }
      [logical, source(logical, real)]
    end

    def evaluate(context, path, code: nil, line: 1)
      logical, real = without_tracking { resolve(path) }
      duplicate = @stack.index { |_, ancestor| ancestor == real }
      if duplicate
        cycle = @stack.drop(duplicate).map(&:first) + [logical]
        raise Invalid, "include_file cycle: #{cycle.join(' -> ')}"
      end

      @stack.push([logical, real])
      begin
        context.instance_eval(code || source(logical, real), logical, line)
      ensure
        @stack.pop
      end
    end

    private

    def without_tracking(&block)
      return yield unless @evaluation

      @evaluation.without_external_input_tracking(&block)
    end

    def source(logical, real)
      return @evaluation.read_code(logical).dup.force_encoding(Encoding::UTF_8) if @evaluation

      @sources[logical] ||= begin
        bytes = File.binread(real)
        @read_files[logical] = Digest::SHA256.hexdigest(bytes)
        bytes.force_encoding(Encoding::UTF_8).freeze
      end
    end

    def resolve(path)
      unless path.is_a?(String) && !path.empty? && !path.start_with?("/") && !path.include?("\0")
        raise Invalid, "include_file path must be relative to the workspace: #{path.inspect}"
      end
      absolute = File.absolute_path(path, @root)
      unless absolute.start_with?(@prefix) && absolute != @root
        raise Invalid, "include_file path leaves workspace: #{path.inspect}"
      end

      real = File.realpath(absolute)
      raise Invalid, "input link leaves workspace: #{path.inspect}" unless real.start_with?(@prefix)
      raise Invalid, "not a regular input file: #{path}" unless File.file?(real)

      logical = absolute.delete_prefix(@prefix)
      @evaluation&.track_workspace_containment(logical)
      [logical, real]
    rescue SystemCallError => error
      raise Invalid, "cannot read #{path.inspect}: #{error.message}"
    end
  end

  module Inline
    def self.find(source, path, name = "disks")
      ast = Ripper.sexp(source, path)
      unless ast
        RubyVM::InstructionSequence.compile(source, path)
        raise Invalid, "#{path}: invalid Ruby syntax"
      end
      allowed = ast[1].filter_map { |statement| direct_block_identifier(statement, name) }
      allowed_positions = allowed.map { |identifier| identifier[2] }
      each_node(ast) do |node|
        identifier = call_identifier(node, name)
        if identifier && !allowed_positions.include?(identifier[2])
          raise Invalid, "#{path}:#{identifier[2][0]}: use one top-level #{name} do ... end block without arguments"
        end
      end
      if allowed.length > 1
        locations = allowed.map { |identifier| "#{path}:#{identifier[2][0]}" }
        raise Invalid, "multiple #{name} blocks at #{locations.join(' and ')}"
      end
      return if allowed.empty?

      # Ripper identifies the exact top-level call. The VM parser supplies its
      # byte range, including the closing end and any Ruby heredoc in the body.
      line, column = allowed_positions.first
      body = RubyVM::AbstractSyntaxTree.parse(source).children[2]
      nodes = body.type == :BLOCK ? body.children : [body]
      block = nodes.find { |node| node&.type == :ITER && node.first_lineno == line && node.first_column == column }
      unless block
        raise Invalid, "#{path}:#{line}: unable to locate the complete #{name} block"
      end

      lines = source.lines
      start = lines.take(line - 1).sum(&:bytesize) + column
      finish = lines.take(block.last_lineno - 1).sum(&:bytesize) + block.last_column
      [line, source.byteslice(start...finish)]
    end

    def self.direct_block_identifier(node, name)
      return unless node[0] == :method_add_block && node[2][0] == :do_block && node[2][1].nil?

      call = node[1]
      return unless call[0] == :method_add_arg && [[], [:arg_paren, nil]].include?(call[2])
      return unless call[1][0] == :fcall

      call_identifier(call[1], name)
    end

    def self.call_identifier(node, name)
      identifier = case node[0]
      when :fcall, :vcall, :command
        node[1]
      when :call, :command_call
        receiver = node[1]
        node[3] if receiver[0] == :var_ref && receiver[1][0, 2] == [:@kw, "self"]
      end
      identifier if Array === identifier && identifier[0, 2] == [:@ident, name]
    end

    def self.each_node(ast)
      stack = [ast]
      until stack.empty?
        node = stack.pop
        next unless node.is_a?(Array)

        yield node
        node.reverse_each { |child| stack << child if child.is_a?(Array) }
      end
    end
  end

  def self.declared_layout(host, files, host_path, source, independent_path, dsl_version: DotmDsl.version(source, host_path))
    inline = Inline.find(source, host_path)
    if inline && independent_path
      raise Invalid, "conflicting disk declarations at #{host_path}:#{inline[0]} and #{independent_path}:1"
    end
    return unless inline || independent_path

    context = Declarations.new(files, host, dsl_version: dsl_version)
    if inline
      line, block = inline
      files.evaluate(context, host_path, line: line, code: block)
      location = {path: host_path, line: line}
    else
      files.evaluate(context, independent_path)
      location = {path: independent_path, line: 1}
    end
    compiler = Layout.new(dsl_version: dsl_version)
    layout = compiler.compile(context.entries)
    [layout, {source: location, disks: compiler.fstab_config(context.entries)}]
  end
end
