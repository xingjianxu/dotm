module Dotm
  class EvaluationError < StandardError; end

  Entry = Data.define(:path, :resources, :name, :builtin)
  Modifier = Data.define(:kind, :value)

  class ModuleOutputRef
    attr_reader :entry, :user, :key, :site

    def initialize(entry, user, key, site)
      @entry = entry
      @user = user
      @key = key
      @site = site
      freeze
    end

    def producer_key
      [user, entry]
    end

    def label
      scope = user.nil? ? "" : " (target user #{user.inspect})"
      "module_output(#{entry.name.inspect}, #{key.inspect})#{scope}"
    end

    def to_s
      raise EvaluationError, "#{label} can only be passed as a module parameter; cannot convert to String"
    end

    def to_str
      to_s
    end

    def ==(other)
      other.is_a?(ModuleOutputRef) &&
        entry == other.entry &&
        user == other.user &&
        key == other.key
    end

    def eql?(other)
      self == other
    end

    def hash
      [ModuleOutputRef, entry, user, key].hash
    end
  end

  class Template < String
    attr_reader :path

    def initialize(path, bytes)
      super(bytes)
      @path = path
    end
  end

  class OpaqueContent < BasicObject
    def initialize(parts)
      @parts = parts
    end

    def dotm_parts
      @parts
    end

    def method_missing(method, *, **)
      ::Kernel.raise EvaluationError, "opaque secret content cannot use #{method}; place the secret directly in ERB, content: or concat"
    end
  end

  class Secret < OpaqueContent; end
  class Parts < OpaqueContent; end

  class SensitiveTemplate < OpaqueContent
    def initialize(path, parts)
      super(parts)
      @path = path
    end

    def dotm_path
      @path
    end
  end

  class TemplateOutput
    attr_reader :parts

    def initialize
      @parts = []
    end

    def <<(literal)
      if String === parts.last
        parts.last << literal
      elsif !literal.empty?
        parts << ((+"") << literal)
      end
      self
    end

    def append_expression(value)
      if ModuleOutputRef === value
        raise EvaluationError, "#{value.label} can only be passed as a module parameter; cannot place in ERB templates"
      elsif OpaqueContent === value
        value.dotm_parts.each do |part|
          if String === part
            self << part
          else
            parts << part
          end
        end
      else
        self << value.to_s
      end
    end
  end

  def self.string_keyed_entries(value, label, case_insensitive:, references: nil)
    raise EvaluationError, "#{label} must be a Hash" unless Hash === value

    value.each_with_object({}) do |(key, item), entries|
      unless String === key || Symbol === key
        raise EvaluationError, "#{label} keys must be strings or symbols"
      end

      name = case_insensitive ? key.to_s.downcase : key.to_s
      name = yield name if block_given?
      raise EvaluationError, "#{label} has duplicate key #{name.inspect}" if entries.key?(name)

      if !name.frozen? && (name.equal?(key) || block_given?)
        locations = SecretPath.sources(name, references: references)
        name = SecretPath.with_sources(name, locations).freeze unless locations.empty?
      end
      entries[name] = item
    end
  end

  module JsonContent
    MAX_DEPTH = 64

    module_function

    def normalize(value, label, allow_secret: false, ancestors: [], references: nil)
      case value
      when Hash, Array
        depth = ancestors.length + 1
        raise EvaluationError, "#{label} exceeds maximum nesting depth (#{MAX_DEPTH})" if depth > MAX_DEPTH

        id = value.__id__
        raise EvaluationError, "#{label} cannot contain circular values" if ancestors.include?(id)

        nested = ancestors + [id]
        normalize_item = ->(item) { normalize(item, label, allow_secret: allow_secret, ancestors: nested, references: references) }
        if Hash === value
          entries = Dotm.string_keyed_entries(value, label, case_insensitive: false) { |key| utf8(key, label, references) }
          entries.transform_values(&normalize_item)
        else
          value.map(&normalize_item)
        end
      when String
        utf8(value, label, references)
      when Integer, TrueClass, FalseClass, NilClass
        value
      when Float
        raise EvaluationError, "#{label} requires finite numbers" unless value.finite?

        value
      when ModuleOutputRef
        raise EvaluationError, "#{value.label} can only be passed as a module parameter; cannot place in #{label}"
      when OpaqueContent
        unless allow_secret && Secret === value
          raise EvaluationError, "#{label} cannot contain opaque content"
        end

        parts = value.dotm_parts
        part = parts.first
        unless parts.size == 1 && Hash === part && part[:kind] == "secret" && part[:format] == "json_string"
          raise EvaluationError, "#{label} requires secret(..., format: :json_string)"
        end
        value
      else
        raise EvaluationError, "#{label} requires JSON-compatible values"
      end
    end

    def utf8(value, label, references)
      text = value.encode(Encoding::UTF_8)
      raise EvaluationError, "#{label} requires valid UTF-8 text" unless text.valid_encoding?

      sources = SecretPath.sources(value, references: references)
      sources.empty? ? text : SecretPath.with_sources(text, sources)
    rescue EncodingError
      raise EvaluationError, "#{label} requires valid UTF-8 text"
    end

    def render(object, merge:)
      if !nil.equal?(merge) && !(Hash === object && Hash === merge)
        raise EvaluationError, "json_content with merge: requires two Hash values"
      end

      value = normalize(object, "json_content", allow_secret: true)
      unless nil.equal?(merge)
        overlay = normalize(merge, "json_content merge", allow_secret: true)
        value = deep_merge(value, overlay)
      end
      output = TemplateOutput.new
      append(output, value, "")
      output << "\n"
      output.parts.any? { |part| Hash === part } ? Parts.new(output.parts) : output.parts.join
    rescue JSON::GeneratorError, EncodingError => error
      raise EvaluationError, "json_content: #{error.message}"
    end

    def deep_merge(base, overlay)
      base.merge(overlay) do |_key, previous, replacement|
        if Hash === previous && Hash === replacement
          deep_merge(previous, replacement)
        else
          replacement
        end
      end
    end

    def append(output, value, indent)
      nested_indent = indent + "  "
      case value
      when Hash
        output << "{"
        value.keys.sort.each_with_index do |key, index|
          output << "," unless index.zero?
          output << "\n#{nested_indent}#{JSON.generate(key)}: "
          append(output, value[key], nested_indent)
        end
        output << "\n#{indent}" unless value.empty?
        output << "}"
      when Array
        output << "["
        value.each_with_index do |item, index|
          output << "," unless index.zero?
          output << "\n#{nested_indent}"
          append(output, item, nested_indent)
        end
        output << "\n#{indent}" unless value.empty?
        output << "]"
      when Secret
        output.append_expression(value)
      else
        output << JSON.generate(value)
      end
    end
  end

  class TemplateERB < ERB
    class Compiler < ERB::Compiler
      # Only a direct <%= expression %> may emit an opaque placeholder.
      def add_insert_cmd(out, content)
        out.push("#{@insert_cmd}((#{content}))")
      end
    end

    def make_compiler(trim_mode)
      Compiler.new(trim_mode)
    end

    def set_eoutvar(compiler, output = "_erbout")
      super
      compiler.pre_cmd = ["#{output} = ::Dotm::TemplateOutput.new"]
      compiler.insert_cmd = "#{output}.append_expression"
    end
  end

  class TemplateContext
    RESERVED_LOCALS = %i[host_id target_user params param_provided? port net validate secret concat json_content binding].freeze

    def initialize(context, locals)
      @context = context
      @template_binding = capture_binding
      define = ::Kernel.instance_method(:define_singleton_method)
      locals.each do |key, value|
        if key == :port
          @template_binding.local_variable_set(key, value)
          next
        end
        unless Symbol === key && !RESERVED_LOCALS.include?(key)
          raise EvaluationError, "invalid template local name #{key.inspect}"
        end
        define.bind_call(self, key) { value }
      end
    end

    def host_id = @context.host_id
    def target_user = @context.target_user
    def params = @context.params
    def param_provided?(name) = @context.param_provided?(name)
    def port(name = Context::UNSET, host: Context::UNSET)
      if Context::UNSET.equal?(name) && Context::UNSET.equal?(host) && @template_binding.local_variable_defined?(:port)
        return @template_binding.local_variable_get(:port)
      end
      @context.port(name, host: host)
    end
    def net(name) = @context.net(name)
    def validate = @context.validate
    def secret(path, format: :raw) = @context.secret(path, format: format)
    def concat(*values) = @context.concat(*values)
    def json_content(object, merge: nil) = @context.json_content(object, merge: merge)

    private

    def capture_binding
      binding
    end
  end
end
