# Inspect the selected file without running it. Keep control-flow context even
# for branches that the currently selected host would never execute.
require "json"
require "ripper"

class ImportDeclarations
  NODE = RubyVM::AbstractSyntaxTree::Node
  SYSTEM = Object.new.freeze

  def initialize
    @declarations = []
    @default_user = nil
  end

  def inspect_source(text)
    @text = text
    @offsets = [0]
    text.each_line { |line| @offsets << @offsets.last + line.bytesize }
    tree = RubyVM::AbstractSyntaxTree.parse(text)
    walk(tree, nil, false)
    marker = Ripper.lex(text).find { |_, event, _, _| event == :on___end__ }
    offset = text.lines.take(marker.first.first - 1).sum(&:bytesize) if marker
    {declarations: @declarations, end_offset: offset}
  end

  private

  def string(node)
    node.children.first if node&.type == :STR
  end

  def span(node)
    [@offsets.fetch(node.first_lineno - 1) + node.first_column,
     @offsets.fetch(node.last_lineno - 1) + node.last_column]
  end

  def exclude_info(options)
    node = options[:exclude]
    unless options.key?(:exclude)
      finish = span(options.values.last).last
      return {exclude: [], exclude_edit: {kind: :keyword, start: finish, finish: finish}}
    end
    if (value = string(node))
      start, finish = span(node)
      return {exclude: [value], exclude_edit: {kind: :string, start: start, finish: finish}}
    end
    if [:LIST, :ZLIST].include?(node&.type)
      elements = arguments(node)
      patterns = elements.map { |part| string(part) }
      if patterns.all?
        start, finish = span(node)
        if @text.getbyte(start) != "[".ord
          return {exclude: patterns, exclude_edit: {kind: :word_array, start: start, finish: finish}}
        end
        finish = elements.empty? ? finish - 1 : span(elements.last).last
        kind = elements.empty? ? :empty_array : :append
        return {exclude: patterns, exclude_edit: {kind: kind, start: finish, finish: finish}}
      end
    end
    {exclude: nil}
  end

  def symbol(node)
    node.children.first if node && [:LIT, :SYM].include?(node.type) && node.children.first.is_a?(Symbol)
  end

  def literal_mode(node)
    value = node.children.first if node && [:LIT, :INTEGER].include?(node.type)
    return value if Integer === value && (0..0o7777).cover?(value)

    name, args = call(node)
    literal_mode(arguments(args).first) if [:default, :force].include?(name)
  end

  def arguments(node)
    node&.type == :LIST ? node.children.compact : []
  end

  def keywords(node)
    return {} unless node&.type == :HASH
    arguments(node.children.first).each_slice(2).to_h { |key, value| [symbol(key), value] }
  end

  def call(node)
    return unless node.is_a?(NODE)
    case node.type
    when :FCALL then node.children
    when :VCALL then [node.children.first, nil]
    when :CALL, :QCALL
      receiver, name, args = node.children
      [name, args] if receiver&.type == :SELF
    end
  end

  def secret_item(node, user, raw_only: false)
    name, args = call(node)
    return unless name == :secret
    positional = arguments(args)
    return unless (1..2).cover?(positional.length)
    value, options = positional
    opts = {}
    if options
      return unless options.type == :HASH
      opts = keywords(options)
      return unless (opts.keys - [:scope, :format]).empty?
    end
    item = string(value)
    return unless item
    if opts.key?(:format)
      format_name = symbol(opts[:format])
      return unless [:raw, :json_string, :toml_string, :url_userinfo, :nm_psk].include?(format_name)
      return if raw_only && format_name != :raw
    end
    scope = opts[:scope]
    if scope
      scope_name = symbol(scope)
      return unless [:system, :user].include?(scope_name)
      return if scope_name == :user && user.nil?
      return {name: item, user: scope_name == :system ? nil : user}
    end
    {name: item, user: user}
  end

  def secrets(node, user)
    return [] unless node.is_a?(NODE)
    [secret_item(node, user)].compact + node.children.flat_map { |child| secrets(child, user) }
  end

  # A literal or a combination of known literal/secret fragments cannot
  # reference other items. Templates and arbitrary expressions need runtime
  # evidence before a secret name can be reused.
  def uncertain_secret?(node, user)
    return false if node.nil? || string(node) || secret_item(node, user)
    name, args = call(node)
    return arguments(args).any? { |arg| uncertain_secret?(arg, user) } if name == :concat
    true
  end

  def walk(node, user, conditional)
    return unless node.is_a?(NODE)
    case node.type
    when :SCOPE
      walk(node.children.last, user, conditional)
    when :BLOCK, :BEGIN
      node.children.each { |child| walk(child, user, conditional) }
    when :ITER
      method, body = node.children
      name, args = call(method)
      if name == :for_user
        account = string(arguments(args).first)
        walk(body, account, conditional || !account)
      elsif name == :for_system
        walk(body, SYSTEM, conditional)
      else
        node.children.each { |child| walk(child, user, true) }
      end
    else
      name, args = call(node)
      positional = arguments(args)
      if name == :default_user && !conditional
        @default_user = string(positional.first)
      elsif name == :scope && !conditional
        nil
      elsif [:file, :directory, :symlink].include?(name)
        options = keywords(positional.last)
        path = string(positional.first)
        source = string(options[:source])
        metadata = string(options[:metadata])
        content = options[:content]
        template, template_args = call(content)
        resolved_user = user.equal?(SYSTEM) ? nil : (user || @default_user)
        @declarations << {
          kind: name, path: path, user: resolved_user, source: source, metadata: metadata,
          legacy_metadata: options.key?(:metadata),
          mode: literal_mode(options[:mode]), has_mode: options.key?(:mode),
          file_mode: literal_mode(options[:file_mode]), has_file_mode: options.key?(:file_mode),
          recursive: name == :directory && options.key?(:source),
          generated: !!content, secret: secret_item(content, resolved_user, raw_only: true),
          secret_uses: secrets(content, resolved_user), uncertain_secret: uncertain_secret?(content, resolved_user),
          template: template == :template ? string(arguments(template_args).first) : nil,
          conditional: conditional || !path || (!!options[:source] && !source) || (!!options[:metadata] && !metadata) || options.key?(nil),
          **(name == :directory && source && !options.key?(nil) ? exclude_info(options) : {}),
          line: node.first_lineno
        }
      else
        node.children.each { |child| walk(child, user, true) }
      end
    end
  end
end

begin
  text = STDIN.read.force_encoding("UTF-8")
  puts JSON.generate(ImportDeclarations.new.inspect_source(text))
rescue SyntaxError, StandardError => e
  warn "#{ARGV.first}: #{e.message}"
  exit 1
end
