# Generate the runtime catalog from the built-in entry files and their docs.
require "json"
require "prism"

ROOT = File.expand_path("..", __dir__)
SITE = "https://xingjianxu.github.io/dotm"
INDEX = "docs/site/builtin/index.md"
CATALOG = "builtin/catalog.json"
INDEX_KEYS = %w[name link scope pkg pkgSource summary targets].freeze
PARAM_KEYS = %w[required default values merge type].freeze

class DynamicLiteral < StandardError; end

def parse_ruby(source, origin)
  parsed = Prism.parse(source, filepath: origin)
  unless parsed.success?
    error = parsed.errors.first
    abort "#{origin}:#{error.location.start_line}: #{error.message}"
  end

  parsed.value
end

def dsl_call?(node, name)
  node.is_a?(Prism::CallNode) && node.receiver.nil? && node.name == name
end

def arguments(node)
  node.arguments&.arguments || []
end

def symbol(node)
  node.unescaped if node.is_a?(Prism::SymbolNode)
end

def string(node)
  node.unescaped if node.is_a?(Prism::StringNode)
end

def calls(node, names, &block)
  yield node if node.is_a?(Prism::CallNode) && node.receiver.nil? && names.include?(node.name)
  node.compact_child_nodes.each { |child| calls(child, names, &block) }
end

def literal(node)
  case node
  when Prism::NilNode then nil
  when Prism::TrueNode then true
  when Prism::FalseNode then false
  when Prism::IntegerNode, Prism::FloatNode then node.value
  when Prism::StringNode, Prism::SymbolNode then node.unescaped
  when Prism::ArrayNode then node.elements.map { |element| literal(element) }
  when Prism::HashNode
    result = {}
    node.elements.each do |pair|
      raise DynamicLiteral unless pair.is_a?(Prism::AssocNode)

      key = literal(pair.key)
      raise DynamicLiteral unless key.is_a?(String) && !result.key?(key)

      result[key] = literal(pair.value)
    end
    result
  else raise DynamicLiteral
  end
end

def literal_default(node)
  literal(node)
rescue DynamicLiteral
  nil
end

def value_expression(node)
  # Symbols and strings in %i/%w arrays omit their individual delimiters.
  if node.is_a?(Prism::SymbolNode) && node.opening_loc.nil?
    node.unescaped.to_sym.inspect
  elsif node.is_a?(Prism::StringNode) && node.opening_loc.nil?
    node.unescaped.inspect
  else
    node.slice
  end
end

def param_options(node, origin)
  return {} if node.nil?
  abort "#{origin}: expected literal parameter keywords" unless node.is_a?(Prism::KeywordHashNode)

  options = {}
  node.elements.each do |pair|
    key = pair.is_a?(Prism::AssocNode) ? symbol(pair.key) : nil
    unless PARAM_KEYS.include?(key) && !options.key?(key)
      abort "#{origin}: unexpected or duplicate parameter keyword #{pair.slice.inspect}"
    end

    options[key] = pair.value
  end
  options
end

def parameter(node, path)
  origin = "#{path}:#{node.location.start_line}"
  name, keywords, extra = arguments(node)
  name = symbol(name)
  abort "#{origin}: expected a parameter symbol and optional keywords" unless name && extra.nil?

  options = param_options(keywords, origin)
  required, default, values, merge, type = options.values_at(*PARAM_KEYS)
  if node.block && (default || !node.block.is_a?(Prism::BlockNode))
    abort "#{origin}: expected either default: or a lazy default block"
  end
  if type && !%w[bool port integer string].include?(symbol(type))
    abort "#{origin}: invalid parameter type"
  end
  unless required.nil? || required.is_a?(Prism::TrueNode) || required.is_a?(Prism::FalseNode)
    abort "#{origin}: expected a literal boolean for required:"
  end
  unless merge.nil? || merge.is_a?(Prism::NilNode) || symbol(merge)
    abort "#{origin}: expected a literal symbol for merge:"
  end

  {
    name: name,
    required: required.is_a?(Prism::TrueNode),
    default: literal_default(default),
    default_expr: default&.slice || node.block&.slice,
    values: values.is_a?(Prism::ArrayNode) ? values.elements.map { |element| value_expression(element) } : nil,
    values_expr: values&.slice,
    merge: symbol(merge),
    type: symbol(type),
  }.reject { |key, value| key == :type && value.nil? }
end

def read_index(kind, source)
  variable = "builtin#{kind.capitalize}s"
  array = source[/^const #{variable} = \[\n(.*?)^\]$/m, 1]
  abort "#{INDEX}: expected #{variable} array" unless array

  units = {}
  remaining = array.gsub(/^  \{\n(.*?)^  \},\n/m) do
    values = {}
    Regexp.last_match[1].each_line do |line|
      match = /^    (\w+): '((?:[^'\\]|\\['\\])*)',\n$/.match(line)
      unless match && INDEX_KEYS.include?(match[1]) && !values.key?(match[1])
        abort "#{INDEX}: unexpected or duplicate #{variable} field: #{line.strip.inspect}"
      end
      values[match[1]] = match[2].gsub(/\\(['\\])/, '\1')
    end
    missing = INDEX_KEYS - values.keys
    abort "#{INDEX}: missing #{missing.join(', ')} in #{variable}" unless missing.empty?

    name = values.fetch("name")
    abort "#{INDEX}: duplicate #{kind} #{name}" if units.key?(name)

    units[name] = values
    ""
  end
  abort "#{INDEX}: unexpected entries in #{variable}" unless remaining.strip.empty? && !units.empty?

  units
end

def example_for(kind, name, scope, params)
  request = kind == "feature" ? "builtin/#{name}" : name
  call_name = :"use_#{kind}"
  required = params.filter_map { |param| param[:name] if param[:required] }
  path = "docs/spec/#{name}.md"
  # The scope section contains the authoritative starter call, including any
  # options required by validation beyond DSL required: keywords.
  section = File.read(path)[/^## 定位与作用域\n(.*?)(?=^## |\z)/m, 1]
  section ||= ""
  candidate = nil
  section.scan(/^(```|~~~)ruby[^\n]*\n(.*?)^\1[ \t]*$/m) do |_, source|
    calls(parse_ruby(source, path), [call_name]) do |call|
      call_args = arguments(call)
      next unless [name, request].include?(string(call_args.first))

      keys = call_args.last
      provided = if keys.is_a?(Prism::KeywordHashNode)
        keys.elements.filter_map { |pair| symbol(pair.key) if pair.is_a?(Prism::AssocNode) }
      else
        []
      end
      next unless (required - provided).empty?

      # Replace a bare feature name with the explicit built-in spelling.
      relative = call_args.first.location.start_offset - call.location.start_offset
      suffix = relative + call_args.first.location.length
      candidate ||= call.slice.byteslice(0...relative) + request.inspect + call.slice.byteslice(suffix..)
    end
  end
  if candidate.nil? && !required.empty?
    abort "#{path}: missing #{call_name} example with required parameters #{required.join(', ')}"
  end

  invocation = candidate || "#{call_name} #{request.inspect}"
  return invocation if scope == "system"

  "for_user \"alice\" do\n#{invocation.lines.map { |line| "  #{line}" }.join}\nend"
end

def unit(kind, path, index)
  collection = "builtin/#{kind}s/"
  name = File.dirname(path).delete_prefix(collection)
  metadata = index.delete(name) or abort "#{INDEX}: missing #{kind} #{name}"
  doc_link = "/#{collection}#{name}.html"
  unless metadata.fetch("link") == doc_link
    abort "#{INDEX}: expected #{doc_link} for #{kind} #{name}"
  end

  program = parse_ruby(File.read(path), path)
  top = program.statements.body
  scopes = top.select { |node| dsl_call?(node, :scope) }
  scope = symbol(arguments(scopes.first).first) if scopes.size == 1
  unless %w[system user].include?(scope) && arguments(scopes.first).size == 1
    abort "#{path}: expected one top-level scope :system or scope :user"
  end
  abort "#{INDEX}: scope differs from #{path}" unless metadata.fetch("scope") == scope

  parameters = top.filter_map { |node| parameter(node, path) if dsl_call?(node, :param) }
  unless parameters.map { |param| param[:name] }.uniq.size == parameters.size
    abort "#{path}: duplicate parameter declarations"
  end

  ports = []
  outputs = []
  dependencies = []
  calls(program, %i[port output use_module use_feature]) do |call|
    argument = arguments(call).first
    if call.name == :port
      port = symbol(argument)
      ports << port if port
    elsif call.name == :output
      output = symbol(argument)
      outputs << output if output
    else
      dependency = string(argument)
      if dependency && !dependency.start_with?("@/")
        dependencies << {kind: call.name.to_s.delete_prefix("use_"), name: dependency.delete_prefix("builtin/")}
      end
    end
  end

  targets = metadata.fetch("targets")
  {
    kind: kind,
    name: name,
    scope: scope,
    summary: metadata.fetch("summary"),
    packages: metadata.fetch("pkg"),
    package_source: metadata.fetch("pkgSource"),
    targets: targets == "无" ? [] : targets.split(" · "),
    ports: ports.uniq.sort,
    outputs: outputs.uniq.sort,
    dependencies: dependencies.uniq.sort_by { |dependency| dependency.values_at(:name, :kind) },
    params: parameters,
    example: example_for(kind, name, scope, parameters),
    doc_url: "#{SITE}#{doc_link}",
  }
end

Dir.chdir(ROOT) do
  source = File.read(INDEX)
  units = %w[module feature].flat_map do |kind|
    index = read_index(kind, source)
    pattern = kind == "module" ? "**/module.rb" : "*/feature.rb"
    units = Dir.glob("builtin/#{kind}s/#{pattern}").map { |path| unit(kind, path, index) }
    unless index.empty?
      abort "#{INDEX}: missing #{kind} source for #{index.keys.sort.join(', ')}"
    end

    units
  end
  units.sort_by! { |entry| entry.values_at(:name, :kind) }
  data = JSON.pretty_generate({schema_version: 1, units: units}) + "\n"
  case ARGV
  when [] then $stdout.write(data)
  when ["--write"] then File.write(CATALOG, data)
  else abort "Usage: ruby --disable-gems scripts/gen-builtin-catalog.rb [--write]"
  end
end
