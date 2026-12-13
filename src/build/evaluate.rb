# Keep the protocol on the original stdout descriptor. Ruby scripts and their
# own subprocesses can use stdout normally without writing into the protocol.
protocol = STDOUT.dup
STDOUT.reopen(STDERR)

require "json"
require "ripper"
require "ipaddr"
require "open3"

if (RUBY_VERSION.split(".").first(2).map(&:to_i) <=> [3, 2]) < 0
  protocol.puts JSON.generate(status: "error", diagnostic: "requires system Ruby 3.2 or newer; found #{RUBY_VERSION}")
  exit 2
end

begin
  require "erb"
rescue LoadError
  protocol.puts JSON.generate(status: "error", diagnostic: "system Ruby is missing ERB")
  exit 2
end

module Dotm
  class EvaluationError < StandardError; end

  Entry = Data.define(:path, :resources, :name, :builtin)
  Modifier = Data.define(:kind, :value)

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
      if OpaqueContent === value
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

  def self.string_keyed_entries(value, label, case_insensitive:)
    raise EvaluationError, "#{label} must be a Hash" unless Hash === value

    value.each_with_object({}) do |(key, item), entries|
      unless String === key || Symbol === key
        raise EvaluationError, "#{label} keys must be strings or symbols"
      end

      name = case_insensitive ? key.to_s.downcase : key.to_s
      name = yield name if block_given?
      raise EvaluationError, "#{label} has duplicate key #{name.inspect}" if entries.key?(name)

      entries[name] = item
    end
  end

  module JsonContent
    MAX_DEPTH = 64

    module_function

    def normalize(value, label, allow_secret: false, ancestors: [])
      case value
      when Hash, Array
        depth = ancestors.length + 1
        raise EvaluationError, "#{label} exceeds maximum nesting depth (#{MAX_DEPTH})" if depth > MAX_DEPTH

        id = value.__id__
        raise EvaluationError, "#{label} cannot contain circular values" if ancestors.include?(id)

        nested = ancestors + [id]
        normalize_item = ->(item) { normalize(item, label, allow_secret: allow_secret, ancestors: nested) }
        if Hash === value
          entries = Dotm.string_keyed_entries(value, label, case_insensitive: false) { |key| utf8(key, label) }
          entries.transform_values(&normalize_item)
        else
          value.map(&normalize_item)
        end
      when String
        utf8(value, label)
      when Integer, TrueClass, FalseClass, NilClass
        value
      when Float
        raise EvaluationError, "#{label} requires finite numbers" unless value.finite?

        value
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

    def utf8(value, label)
      text = value.encode(Encoding::UTF_8)
      raise EvaluationError, "#{label} requires valid UTF-8 text" unless text.valid_encoding?

      text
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

  class Validator
    OPENSSH_KEY_TYPES = %w[ssh-ed25519 ssh-rsa ssh-dss ecdsa-sha2-nistp256 ecdsa-sha2-nistp384
      ecdsa-sha2-nistp521 sk-ssh-ed25519@openssh.com sk-ecdsa-sha2-nistp256@openssh.com].freeze
    ECDSA_CURVES = {
      "nistp256" => [32,
        0xffffffff_00000001_00000000_00000000_00000000_ffffffff_ffffffff_ffffffff,
        0x5ac635d8_aa3a93e7_b3ebbd55_769886bc_651d06b0_cc53b0f6_3bce3c3e_27d2604b].freeze,
      "nistp384" => [48,
        0xffffffff_ffffffff_ffffffff_ffffffff_ffffffff_ffffffff_ffffffff_fffffffe_ffffffff_00000000_00000000_ffffffff,
        0xb3312fa7_e23ee7e4_988e056b_e3f82d19_181d9c6e_fe814112_0314088f_5013875a_c656398d_8a2ed19d_2a85c8ed_d3ec2aef].freeze,
      "nistp521" => [66, (1 << 521) - 1,
        0x051_953eb961_8e1c9a1f_929a21a0_b68540ee_a2da725b_99b315f3_b8b48991_8ef109e1_56193951_ec7e937b_1652c0bd_3bb1bf07_3573df88_3d2c34f1_ef451fd4_6b503f00].freeze
    }.freeze

    def initialize(evaluation)
      @evaluation = evaluation
    end

    def port(value, label)
      unless Integer === value && (1..65535).cover?(value)
        raise EvaluationError, "#{label} must be an integer in 1..65535"
      end

      value
    end

    def ip(value, label)
      unless text?(value) && !value.empty? && !value.match?(%r{[[:space:][:cntrl:]/%\[\]]})
        raise EvaluationError, "#{label} must be a literal IPv4 or IPv6 address"
      end

      IPAddr.new(value)
      value
    rescue IPAddr::Error
      raise EvaluationError, "#{label} must be a literal IPv4 or IPv6 address"
    end

    def hostname(value, label)
      return ip(value, label) if text?(value) && value.include?(":")

      domain(value, label)
    end

    def domain(value, label)
      unless text?(value) && value.match?(/\A[A-Za-z0-9](?:[A-Za-z0-9-]*[A-Za-z0-9])?(?:\.[A-Za-z0-9](?:[A-Za-z0-9-]*[A-Za-z0-9])?)*\z/)
        raise EvaluationError, "#{label} must be an ASCII domain name"
      end

      value
    end

    def unix_name(value, label)
      unless text?(value) && value.match?(/\A[a-z_][a-z0-9_-]*\$?\z/)
        raise EvaluationError, "#{label} must be a Unix account name"
      end

      value
    end

    def secret_name(value, label)
      unless String === value && !value.empty? && !value.include?("/") &&
          !value.include?("\0") && ![".", ".."].include?(value)
        raise EvaluationError, "invalid secret #{label}; expected one path component"
      end

      value
    end

    def bool(value, label)
      unless value.equal?(true) || value.equal?(false)
        raise EvaluationError, "#{label} must be true or false"
      end

      value
    end

    def enum(value, allowed, label)
      unless Array === allowed && !allowed.empty?
        raise EvaluationError, "#{label} allowed values must be a nonempty array"
      end
      unless allowed.any? { |candidate| candidate.eql?(value) }
        raise EvaluationError, "#{label} must be one of #{allowed.inspect}"
      end

      value
    end

    def list(value, label, allow_single: false, allow_empty: false, uniq: true)
      items = if Array === value
        value
      elsif allow_single && !nil.equal?(value)
        [value]
      else
        raise EvaluationError, "#{label} must be an array"
      end
      raise EvaluationError, "#{label} must not be empty" if !allow_empty && items.empty?

      if block_given?
        items = items.each_with_index.map { |item, index| yield item, "#{label} entry #{index + 1}" }
      end
      uniq ? items.uniq : items
    end

    def mapping(value, allowed_keys, label, required: [])
      entries = keyed_entries(value, label, case_insensitive: false).transform_keys(&:to_sym)
      unknown = entries.keys - allowed_keys.map(&:to_sym)
      raise EvaluationError, "#{label} has unknown keys #{unknown.inspect}" unless unknown.empty?

      missing = required.map(&:to_sym) - entries.keys
      raise EvaluationError, "#{label} requires keys #{missing.inspect}" unless missing.empty?

      entries
    end

    def keyed_entries(hash, label, case_insensitive: true)
      Dotm.string_keyed_entries(hash, label, case_insensitive: case_insensitive)
    end

    def openssh_public_key(value, label)
      error = "#{label} must be a single valid OpenSSH public-key line"
      raise EvaluationError, error unless text?(value) && !value.match?(/[\r\n\x00]/)

      match = /\A([^ \t]+)[ \t]+([A-Za-z0-9+\/]+={0,2})(?:[ \t].*)?\z/.match(value)
      raise EvaluationError, error unless match && !match[1].match?(/-cert(?:-|\z)/)

      type, base64 = match.captures
      bytes = decode_key(base64)
      raise EvaluationError, error unless bytes

      line = "#{value}\n"
      begin
        _, _, status = @evaluation.without_external_input_tracking do
          Open3.capture3("ssh-keygen", "-l", "-f", "-", stdin_data: line)
        end
      rescue Errno::ENOENT
        @evaluation.mark_non_reusable!
        raise EvaluationError, error unless OPENSSH_KEY_TYPES.include?(type) && valid_key_blob?(type, bytes)

        return value
      end
      raise EvaluationError, error unless status.success?

      value
    end

    def extra_lines(value, label = "extra_config")
      case value
      when nil
        []
      when String
        if text?(value) && !value.match?(/(?![\n\t])[[:cntrl:]]/)
          return value.each_line("\n").map { |line| line.chomp("\n") }
        end
        raise EvaluationError, "#{label} contains invalid text or control characters"
      when Array
        unless value.all? { |line| text?(line) && !line.match?(/(?!\t)[[:cntrl:]]/) }
          raise EvaluationError, "#{label} entries must be single lines without control characters"
        end
        value
      else
        raise EvaluationError, "#{label} must be nil, a string or an array of lines"
      end
    end

    def extra_json(value, label = "extra_config")
      raise EvaluationError, "#{label} must be a Hash" unless Hash === value

      JsonContent.normalize(value, label).reject { |_key, item| item.nil? }
    end

    private

    def text?(value)
      String === value && value.valid_encoding? && value.encoding.ascii_compatible?
    end

    def decode_key(base64)
      return unless (base64.bytesize % 4).zero?

      bytes = base64.unpack1("m0")
      bytes if [bytes].pack("m0") == base64
    rescue ArgumentError
      nil
    end

    def valid_key_blob?(type, bytes)
      offset = 0
      field = proc do
        length = bytes.byteslice(offset, 4)&.unpack1("N")
        return false unless length && length <= bytes.bytesize - offset - 4

        offset += 4 + length
        bytes.byteslice(offset - length, length)
      end
      return false unless field.call == type

      case type
      when "ssh-ed25519", "sk-ssh-ed25519@openssh.com"
        return false unless field.call.bytesize == 32
      when "ssh-rsa"
        exponent = field.call
        modulus = field.call
        return false unless positive_mpint?(exponent) && positive_mpint?(modulus) && modulus.bytesize >= 65
      when "ssh-dss"
        return false unless 4.times.all? { positive_mpint?(field.call) }
      else
        curve = type.delete_prefix("sk-").delete_prefix("ecdsa-sha2-").delete_suffix("@openssh.com")
        return false unless field.call == curve

        return false unless valid_ecdsa_point?(curve, field.call)
      end
      if type.start_with?("sk-")
        application = field.call
        return false if application.empty? || application.include?("\0")
      end

      offset == bytes.bytesize
    end

    def valid_ecdsa_point?(curve, point)
      size, prime, b = ECDSA_CURVES.fetch(curve)
      return false unless point.getbyte(0) == 0x04 && point.bytesize == 1 + 2 * size

      x = point.byteslice(1, size).unpack1("H*").to_i(16)
      y = point.byteslice(1 + size, size).unpack1("H*").to_i(16)
      return false unless x.positive? && x < prime && y.positive? && y < prime

      ((y * y - (x * x * x - 3 * x + b)) % prime).zero?
    end

    def positive_mpint?(value)
      first = value.getbyte(0)
      return false unless first
      return value.bytesize > 1 && value.getbyte(1) >= 0x80 if first.zero?

      first < 0x80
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
    RESERVED_LOCALS = %i[host_id target_user params param_provided? port validate secret concat json_content binding].freeze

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
    def validate = @context.validate
    def secret(name, scope: nil, format: :raw) = @context.secret(name, scope: scope, format: format)
    def concat(*values) = @context.concat(*values)
    def json_content(object, merge: nil) = @context.json_content(object, merge: merge)

    private

    def capture_binding
      binding
    end
  end

  class PortRegistry
    Declaration = Data.define(:kind, :value, :site)
    PORT_NUMBERS = 1..65535

    def initialize(evaluation)
      @evaluation = evaluation
      @global = {}
      @hosts = Hash.new { |hosts, host| hosts[host] = {} }
      @catalog_closed = false
      @overrides = {}
      @candidate_overrides = {}
      @candidates = {}
      @defaults = {}
      @bindings = {}
      @claims = Hash.new { |claims, name| claims[name] = {} }
      @reads = {}
    end

    def self.validate_host(host)
      unless String === host && !host.empty? && !host.include?("/") &&
          !host.include?("\0") && ![".", ".."].include?(host)
        raise EvaluationError, "invalid port host name: #{host.inspect}"
      end
    end

    def read(name, site, host: Context::UNSET)
      validate_name(name, site)
      unless Context::UNSET.equal?(host)
        self.class.validate_host(host)
        if host != @evaluation.host
          declaration = catalog_override(name, host)
          unless declaration
            raise EvaluationError, "#{location(site)}: port #{name.inspect} for host #{host.inspect} must be defined in ports.rb"
          end
          return declaration.value.dup
        end
      end

      declaration = @bindings[name] || override_for(name) || @candidate_overrides[name] || @defaults[name] || @candidates[name]
      raise EvaluationError, "#{location(site)}: port #{name.inspect} is not registered" unless declaration

      value = declaration.value
      check_frozen(name, value, site)
      @reads[name] ||= [value, site, declaration.site]
      Range === value ? value.to_a : value.dup
    end

    def close_catalog!
      @catalog_closed = true
    end

    def ensure_catalog_open!
      raise EvaluationError, "ports.rb catalog is closed" if @catalog_closed
    end

    def override(name, value, site, catalog: false, host: nil)
      ensure_catalog_open! if catalog
      declaration = normalize(name, :override, value, site)
      layer = catalog ? (host ? @hosts[host] : @global) : @overrides
      previous = layer[name]
      check_frozen(name, declaration.value, site) unless catalog
      if previous && !same_ports?(previous.value, declaration.value)
        conflict(name, "override", previous, declaration)
      end
      unless catalog
        binding = @bindings[name]
        check_override(name, binding, declaration) if binding
      end
      layer[name] ||= declaration
      declaration.value.dup
    end

    def candidate(name, kind, value, site)
      candidates = kind == :override ? @candidate_overrides : @candidates
      candidates[name] ||= normalize(name, kind, value, site)
    rescue EvaluationError
      nil
    end

    def register(name, kind, value, shared, site)
      declaration = normalize(name, kind, value, site)
      override = override_for(name)
      binding = @bindings[name]
      if kind == :default
        previous = @defaults[name]
        if !override && previous && !same_ports?(previous.value, declaration.value)
          conflict(name, "default", previous, declaration)
        end
        resolved = binding || override || declaration
        check_frozen(name, resolved.value, site)
        @defaults[name] ||= declaration
      else
        check_override(name, declaration, override) if override
        if binding && (!same_ports?(binding.value, declaration.value) ||
            (binding.kind != kind && [binding.kind, kind].include?(:reserve)))
          conflict(name, "#{kind} and #{binding.kind}", binding, declaration)
        end
        check_frozen(name, declaration.value, site)
        @bindings[name] = declaration if !binding || (kind == :fixed && binding.kind == :claim)
        resolved = declaration
      end
      @claims[name][site] = @claims[name].fetch(site, true) && shared
      @reads[name] ||= [resolved.value, site, resolved.site]
      resolved.value.dup
    end

    def finalize!(check_conflicts: true)
      definitions = @global.merge(@hosts.fetch(@evaluation.host, {})).merge(@overrides)
      if check_conflicts
        @reads.each do |name, (value, site)|
          actual = @bindings[name] || definitions[name] || @defaults[name]
          unless actual
            candidate = @candidate_overrides[name] || @candidates.fetch(name)
            raise EvaluationError, "port #{name.inspect} first read at #{location(site)} as #{value.inspect}, but its declaration at #{location(candidate.site)} did not execute"
          end
          check_frozen(name, actual.value, actual.site)
        end
      end
      occupied = {}
      (definitions.keys | @claims.keys).sort.map do |name|
        claims = @claims.fetch(name, {})
        declaration = @bindings[name] || definitions[name] || @defaults.fetch(name)
        status = case @bindings[name]&.kind
        when :fixed then "fixed"
        when :reserve then "reserved"
        else claims.empty? ? "defined" : "active"
        end
        shared = !claims.empty? && claims.values.all?
        if check_conflicts && !claims.empty?
          numbers(declaration.value).each do |number|
            previous = occupied[number]
            if previous && !(previous[1] && shared)
              other, _, site = previous
              raise EvaluationError, "port #{number} conflict: #{other.inspect} at #{location(site)} and #{name.inspect} at #{location(declaration.site)}"
            end
            occupied[number] ||= [name, shared, declaration.site]
          end
        end
        {
          name: name.to_s, status: status, value: export_value(declaration.value),
          shared: shared, source: declaration.site, claims: claims.keys.sort_by { |site| site.values_at(:path, :line) }
        }
      end
    end

    private

    def catalog_override(name, host)
      @hosts.fetch(host, nil)&.[](name) || @global[name]
    end

    def override_for(name)
      @overrides[name] || catalog_override(name, @evaluation.host)
    end

    def validate_name(name, site)
      unless Symbol === name && /\A[a-z][a-z0-9_]{0,63}\z/.match?(name.to_s)
        raise EvaluationError, "#{location(site)}: invalid port name #{name.inspect}; expected a lowercase Symbol of 1 to 64 characters"
      end
    end

    def normalize(name, kind, value, site)
      validate_name(name, site)
      if kind == :reserve && Range === value
        first = value.begin
        last = value.end
        if Integer === first && Integer === last
          last -= 1 if value.exclude_end?
          return Declaration.new(kind, first..last, site) if first <= last && port_number?(first) && port_number?(last)
        end
      elsif Array === value
        return Declaration.new(kind, value.uniq.sort, site) if !value.empty? && value.all? { |port| port_number?(port) }
      elsif port_number?(value)
        return Declaration.new(kind, value, site)
      end
      allowed = "an integer or a nonempty array of integers"
      allowed += " or a bounded nonempty integer range" if kind == :reserve
      raise EvaluationError, "#{location(site)}: port #{name.inspect} #{kind} requires #{allowed} in 1..65535"
    end

    def port_number?(value)
      Integer === value && PORT_NUMBERS.cover?(value)
    end

    def numbers(value)
      Integer === value ? [value] : value
    end

    def same_ports?(left, right)
      left == right || numbers(left).to_a == numbers(right).to_a
    end

    def check_override(name, binding, override)
      if binding.kind == :reserve || !same_ports?(binding.value, override.value)
        conflict(name, "#{binding.kind} and override", binding, override)
      end
    end

    def check_frozen(name, value, site)
      read = @reads[name]
      if read && !same_ports?(read[0], value)
        raise EvaluationError, "#{location(site)}: port #{name.inspect} is frozen at #{read[0].inspect} by its first read at #{location(read[1])}; cannot change it to #{value.inspect}. Value from #{location(read[2])}. Place overrides before the first read"
      end
    end

    def conflict(name, kind, left, right)
      raise EvaluationError, "port #{name.inspect} #{kind} conflict: #{left.value.inspect} at #{location(left.site)} and #{right.value.inspect} at #{location(right.site)}"
    end

    def location(site)
      @evaluation.format_location(site)
    end

    def export_value(value)
      case value
      when Integer then {kind: "single", port: value}
      when Array then {kind: "list", ports: value}
      when Range then {kind: "range", start: value.begin, end: value.end}
      end
    end
  end

  class PortsBlock
    def self.apply(receiver, overrides, block)
      if overrides.empty? == block.nil?
        raise EvaluationError, "ports requires keyword overrides or a block"
      end

      block ? receiver.instance_eval(&block) : receiver.ports(**overrides)
    end

    def initialize(evaluation, catalog: false, host: nil)
      @evaluation = evaluation
      @catalog = catalog
      @host = host
    end

    def port(name, value)
      @evaluation.ports.override(name, value, @evaluation.source_location, catalog: @catalog, host: @host)
    end

    def ports(**overrides, &block)
      raise EvaluationError, "ports in a ports block requires keyword overrides" if overrides.empty? || block

      overrides.each { |name, value| port(name, value) }
    end
  end

  class PortsCatalog < PortsBlock
    def initialize(evaluation, host = nil)
      super(evaluation, catalog: true, host: host)
    end

    def ports(**overrides, &block)
      @evaluation.ports.ensure_catalog_open!
      PortsBlock.apply(PortsBlock.new(@evaluation, catalog: true, host: @host), overrides, block)
    end

    def for_host(host, &block)
      @evaluation.ports.ensure_catalog_open!
      raise EvaluationError, "for_host cannot be nested in ports.rb" if @host
      raise EvaluationError, "for_host requires a block" unless block

      PortRegistry.validate_host(host)
      PortsCatalog.new(@evaluation, host).instance_eval(&block)
    end
  end

  ModuleCall = Data.define(:site, :feature_calls, :parent, :parent_user, :arguments) do
    def host?
      parent.nil? && feature_calls.empty?
    end

    def origin
      {site: site, feature_calls: feature_calls, parent: parent}
    end
  end

  class Modules
    def initialize(evaluation)
      @evaluation = evaluation
      @calls = Hash.new { |hash, key| hash[key] = [] }
      @dependencies = {}
    end

    def add(name, user, call, explicit_for_user: nil)
      entry = resolve(name, call.site)
      analysis = @evaluation.unit_analysis(entry, "module", call.site, feature_calls: call.feature_calls)
      resolved_user = @evaluation.resolve_unit_user(
        "module", entry, analysis[:scope], user, call.site,
        explicit_for_user: explicit_for_user, feature_calls: call.feature_calls
      )
      @calls[[resolved_user, entry]] << call
    end

    def evaluate
      order = []
      active = {}
      @calls.keys.sort_by { |user, entry| [user ? 1 : 0, user.to_s, entry.name] }.each do |key|
        call = @calls.fetch(key).first
        visit(key, call.site, active, order)
      rescue EvaluationError => error
        raise if call.feature_calls.empty?

        sites = call.feature_calls.map { |feature| "  called at #{location(feature[:site])}" }
        raise EvaluationError, ([error.message] + sites).join("\n")
      end
      origins = {}
      order.reverse_each do |key|
        user, entry = key
        name = entry.name
        calls = @calls.fetch(key)
        parents = calls.filter_map { |call| origins.fetch([call.parent_user, call.parent]) if call.parent }
        origin = {
          name: name,
          user: user,
          calls: calls.map(&:origin),
          ancestor_calls: parents.flat_map { |parent| parent[:calls].flat_map { |call|
            [call[:site], *call[:feature_calls].map { |feature| feature[:site] }]
          } + parent[:ancestor_calls] }.uniq,
          module_ancestors: parents.flat_map { |parent| [parent[:name], *parent[:module_ancestors]] }.uniq.sort,
          feature_ancestors: (calls.flat_map { |call| call.feature_calls.map { |feature| feature[:name] } } +
            parents.flat_map { |parent| parent[:feature_ancestors] }).uniq.sort
        }
        origins[[user, name]] = origin
        begin
          analysis = @evaluation.unit_analysis(entry, "module")
          Context.new(@evaluation, entry, [], user, {},
            module_origin: origin, module_calls: calls, dependencies: @dependencies.fetch(key),
            unit_scope: analysis[:scope]).evaluate
        rescue StandardError, ScriptError => error
          sites = origin[:ancestor_calls] + calls.flat_map { |call| [call.site, *call.feature_calls.map { |feature| feature[:site] }] }
          raise error.exception(([error.message] + sites.uniq.map { |site| "  called at #{location(site)}" }).join("\n"))
        end
      end
    end

    def canonical_set(value, parameter)
      return nil if nil.equal?(value)

      items = Array === value ? value : [value]
      unless !items.empty? && (items.all? { |v| String === v } || items.all? { |v| Symbol === v })
        raise EvaluationError, "#{parameter} requires a nonempty list of strings or symbols of one type"
      end
      items.uniq.sort
    end

    def parameter(origin, calls, name, merge, site, unset)
      entries = calls.filter_map do |call|
        [call.arguments.fetch(name), call] if call.arguments.key?(name)
      end
      return unset if entries.empty?
      return select(origin, name.inspect, entries, merge) unless merge == :by_key

      values = {}
      entries.each do |value, call|
        unless Hash === value && value.keys.all? { |key| String === key || Symbol === key }
          raise EvaluationError, "#{location(call.site)}: module #{origin[:name].inspect} parameter #{name.inspect} requires a map with string or symbol keys (#{location(site)})"
        end
        value.each { |key, item| (values[key] ||= []) << [item, call] }
      end
      values.keys.sort_by { |key| [key.class.name, key.to_s] }.to_h do |key|
        [key, select(origin, "#{name.inspect}[#{key.inspect}]", values.fetch(key))]
      end
    end

    private

    def select(origin, parameter, entries, merge = nil)
      host_values = entries.select { |_, call| call.host? }
      candidates = host_values.empty? ? entries : host_values
      if merge == :set
        candidates = candidates.map { |value, call| [canonical_set(value, parameter), call] }
      end
      value = candidates.first.first
      if candidates.any? { |other, _| !value.eql?(other) }
        sites = candidates.map { |_, call| location(call.site) }.uniq
        raise EvaluationError, "module #{origin[:name].inspect} (target user #{origin[:user].inspect}): conflicting parameter #{parameter} at #{sites.join(', ')}"
      end
      value
    end

    def resolve(name, site)
      @evaluation.module_entry(name)
    rescue EvaluationError => error
      raise EvaluationError, "#{location(site)}: #{error.message}"
    end

    def visit(key, site, active, order)
      if active.key?(key)
        sites = active.values.drop(active.keys.index(key)) + [site]
        raise EvaluationError, "module cycle: #{sites.map { |item| location(item) }.join(' -> ')} (#{key.last.name.inspect})"
      end
      return if @dependencies.key?(key)

      user, entry = key
      active[key] = site
      analysis = @evaluation.unit_analysis(entry, "module")
      @dependencies[key] = analysis[:dependencies]
      @dependencies[key].each do |line, child|
        child_site = {path: entry.path, line: line}
        child_entry = resolve(child, child_site)
        child_analysis = @evaluation.unit_analysis(child_entry, "module", child_site)
        child_user = @evaluation.resolve_unit_user("module", child_entry, child_analysis[:scope], user, child_site)
        visit([child_user, child_entry], child_site, active, order)
      end
      active.delete(key)
      order << key
    rescue EvaluationError, SyntaxError => error
      raise EvaluationError, "#{location(site)}: #{error.message}"
    end

    def location(site)
      @evaluation.format_location(site)
    end
  end

  class Evaluation
    attr_accessor :default_user
    KERNEL_INPUT = %i[` exec fork load open rand require require_relative spawn syscall system test].freeze
    IO_INPUT = %i[each each_byte each_char each_codepoint each_line eof eof? getbyte getc gets pread
      read read_nonblock readbyte readchar readline readlines readpartial sysread].freeze
    INPUT_METHODS = {
      Kernel => KERNEL_INPUT,
      Kernel.singleton_class => KERNEL_INPUT,
      Time.singleton_class => %i[now],
      Time => %i[initialize],
      Random.singleton_class => %i[rand bytes new_seed urandom],
      Random::Formatter => %i[random_number],
      IO => IO_INPUT
    }.freeze
    INPUT_CLASSES = [IO.singleton_class, File, File.singleton_class, FileTest, FileTest.singleton_class,
      File::Stat, File::Stat.singleton_class, Dir, Dir.singleton_class, Process.singleton_class].freeze

    attr_reader :host, :workspace, :modules, :ports

    def initialize(host, entry_path, missing_entry_path, mode, builtin_root, feature = nil, user = nil)
      @host = host
      @entry = Entry.new(entry_path, feature ? "features/#{feature}" : "hosts/#{host}", feature || host, false)
      @initial_user = user
      @initial_calls = feature ? [{name: feature, site: {path: entry_path, line: 1}, order: 0}] : []
      @active_features = {}
      @workspace_includes = {}
      @unit_entries = {}
      @unit_analyses = {}
      @builtin_root = File.realpath(builtin_root) unless builtin_root.empty?
      @builtin_index = @builtin_root ? JSON.parse(File.binread(File.join(@builtin_root, "index.json"))) : {}
      @builtin_definitions = {}
      @modules = Modules.new(self)
      @ports = PortRegistry.new(self)
      @inspect_imports = mode == "import"
      @workspace = Dir.pwd
      @declarations = []
      @authorizations = {host_key: nil, user_keys: {}, grants: []}
      @file_bytes = {}
      @read_files = {}
      @missing_paths = {missing_entry_path => true}
      @next_order = @initial_calls.length
    end

    def run
      port_entries = nil
      reusable = track_external_inputs do
        if present?("ports.rb")
          source = read("ports.rb").dup.force_encoding(Encoding::UTF_8)
          PortsCatalog.new(self).instance_eval(source, "ports.rb", 1)
        end
        ports.close_catalog!
        if @initial_calls.empty?
          precollect_ports
          Context.new(self, @entry, @initial_calls, @initial_user).evaluate
        else
          analysis = unit_analysis(@entry, "feature")
          resolved_user = resolve_unit_user(
            "feature", @entry, analysis[:scope], @initial_user, @initial_calls.first[:site]
          )
          Context.new(self, @entry, @initial_calls, resolved_user, {}, unit_scope: analysis[:scope]).evaluate
        end
        modules.evaluate
        port_entries = ports.finalize!(check_conflicts: !@inspect_imports)
      end
      {
        host: host,
        default_user: default_user,
        declarations: @declarations,
        ports: port_entries,
        active_features: @active_features.keys,
        workspace_module_entries: @inspect_imports ? @unit_entries.values.filter_map { |entry|
          entry.path if entry.path.start_with?("modules/")
        } : [],
        workspace_includes: @workspace_includes.keys,
        authorizations: @authorizations,
        inputs: {read_files: @read_files.sort.to_h, missing_paths: @missing_paths.keys.sort,
          builtin_definitions: @builtin_definitions, reusable: reusable}
      }
    end

    def without_external_input_tracking
      previous = @external_input_tracking_suspended
      @external_input_tracking_suspended = true
      yield
    ensure
      @external_input_tracking_suspended = previous
    end

    def mark_non_reusable!
      @reusable = false
    end

    def feature_entry(request, activate: true)
      explicit = String === request && request.start_with?("builtin/")
      name = explicit ? request.delete_prefix("builtin/") : request
      unless String === name && !name.empty? && !name.include?("/") &&
          !name.include?("\0") && ![".", ".."].include?(name)
        raise EvaluationError, "invalid feature name: #{request.inspect}"
      end

      key = ["features", request.dup.freeze]
      entry = (@port_scan_entries || @unit_entries)[key] ||= begin
        resources = "features/#{name}"
        candidates = entry_paths(resources, "feature")
        local = workspace_entry(name, resources, "feature", candidates) unless explicit
        local || builtin_entry(name, resources, "feature", explicit ? request : name,
          workspace_paths: explicit ? [] : candidates)
      end
      @active_features[entry.name] = true if activate
      entry
    end

    def module_entry(request)
      local = String === request && request.start_with?("@/")
      name = local ? request.delete_prefix("@/") : request
      segments = name.split("/", -1) if String === name
      unless segments && !segments.empty? && !name.start_with?("@") &&
          segments.first != "builtin" && !name.include?("\0") &&
          segments.none? { |segment| ["", ".", ".."].include?(segment) }
        raise EvaluationError, "invalid module name: #{request.inspect}"
      end

      key = ["modules", request.dup.freeze]
      (@port_scan_entries || @unit_entries)[key] ||= begin
        resources = "modules/#{name}"
        candidates = entry_paths(resources, "module")
        if local
          prefix = "modules"
          segments[0...-1].each do |segment|
            prefix = "#{prefix}/#{segment}"
            parent = entry_paths(prefix, "module").find { |path| present?(path) }
            if parent
              raise EvaluationError, "module #{request.inspect} is inside the module at #{parent}"
            end
          end
          workspace_entry(name, resources, "module", candidates) ||
            raise(EvaluationError, "no workspace module #{request.inspect}; checked #{candidates.join(' and ')}")
        else
          builtin_entry(name, resources, "module", request)
        end
      end
    end

    def entry_paths(resources, kind)
      ["#{resources}.rb", "#{resources}/#{kind}.rb"]
    end

    def workspace_entry(name, resources, kind, candidates)
      present = candidates.select { |path| present?(path) }
      if present.size == 2
        raise EvaluationError, "two entries for #{kind} #{name.inspect}: #{candidates.join(' and ')}"
      end
      Entry.new(present.first, resources, name.dup.freeze, false) unless present.empty?
    end

    def builtin_entry(name, resources, kind, request, workspace_paths: [])
      entry = "builtin/#{resources}/#{kind}.rb"
      digest = @builtin_index[entry]
      @builtin_definitions[entry] = digest if digest || !@port_scan_entries
      if digest
        return Entry.new(entry, "builtin/#{resources}", "builtin/#{name}".freeze, true)
      end
      checked = [*workspace_paths, entry]
      label = kind == "module" ? "built-in module" : kind
      raise EvaluationError, "no #{label} #{request.inspect}; checked #{checked.join(' and ')}"
    end

    def builtin_location?(path)
      @builtin_root && path.start_with?("#{@builtin_root}/")
    end

    def logical_path(path)
      return path.delete_prefix("#{@builtin_root}/") if builtin_location?(path)
      return File.absolute_path(path, @workspace).delete_prefix("#{@workspace}/") if path.end_with?(".rb")

      path
    end

    def logical_message(message)
      @builtin_root ? message.gsub("#{@builtin_root}/", "") : message
    end

    def physical_path(path, builtin)
      File.join(builtin ? @builtin_root : @workspace, path)
    end

    def present?(path)
      return true if @file_bytes.key?([false, path])
      return false if @missing_paths.key?(path)

      File.lstat(File.join(@workspace, path))
      true
    rescue Errno::ENOENT, Errno::ENOTDIR
      @missing_paths[path] = true unless @port_scan_entries
      false
    rescue SystemCallError => error
      raise EvaluationError, "cannot check #{path}: #{error.message}"
    end

    def read(path, builtin_resources: nil)
      builtin = !builtin_resources.nil?
      @file_bytes.fetch([builtin, path]) do
        absolute = physical_path(path, builtin)
        if builtin
          # A direct read through a link must stay inside the definition whose
          # digest is tracked. Recursive sources keep the link text instead.
          definition = physical_path(builtin_resources, true)
          unless File.realpath(absolute).start_with?("#{definition}/")
            raise EvaluationError, "input link leaves #{logical_path(definition)}: #{path}"
          end
        end
        raise EvaluationError, "not a regular input file: #{path}" unless File.stat(absolute).file?

        bytes = File.binread(absolute).freeze
        @read_files[path] = Digest::SHA256.hexdigest(bytes) unless builtin
        @file_bytes[[builtin, path]] = bytes
      rescue SystemCallError => error
        raise EvaluationError, "cannot read #{path}: #{logical_message(error.message)}"
      end
    end

    def source_bytes(path, builtin_resources:)
      @inspect_imports ? "".b : read(path, builtin_resources: builtin_resources)
    end

    def resource_path(resources, name)
      unless name.is_a?(String) && !name.empty? && !name.start_with?("/") && !name.include?("\0")
        raise EvaluationError, "resource path must be relative to #{resources}: #{name.inspect}"
      end

      directory = File.absolute_path(resources, @workspace)
      absolute = File.absolute_path(name, directory)
      unless absolute.start_with?("#{directory}/")
        raise EvaluationError, "resource path leaves #{resources}: #{name.inspect}"
      end

      absolute.delete_prefix("#{@workspace}/")
    end

    def workspace_include(name)
      path = workspace_path(name)
      @workspace_includes[path] = true if @inspect_imports
      path
    end

    def workspace_path(name)
      unless name.is_a?(String) && !name.empty? && !name.start_with?("/") && !name.include?("\0")
        raise EvaluationError, "include_file path must be relative to the workspace: #{name.inspect}"
      end

      absolute = File.absolute_path(name, @workspace)
      unless absolute.start_with?("#{@workspace}/")
        raise EvaluationError, "include_file path leaves workspace: #{name.inspect}"
      end

      absolute.delete_prefix("#{@workspace}/")
    end

    def feature_call(name, site)
      order = @next_order
      @next_order += 1
      {name: name.dup.freeze, site: site, order: order}
    end

    def authorize_host(key)
      raise EvaluationError, "duplicate age_key for host" if @authorizations[:host_key]
      @authorizations[:host_key] = key
    end

    def authorize_user(user, key)
      if @authorizations[:user_keys].key?(user)
        raise EvaluationError, "duplicate age_key for user #{user.inspect}"
      end
      @authorizations[:user_keys][user] = key
    end

    def grant(item, key)
      @authorizations[:grants] << {item: item, key: key}
    end

    def declare(declaration)
      @declarations << declaration
    end

    def format_location(site)
      "#{site[:path]}:#{site[:line]}"
    end

    def source_location(builtin_resources: nil)
      location = caller_locations.find { |frame| frame.path != __FILE__ }
      site = {path: logical_path(location.path), line: location.lineno}
      site[:builtin] = true if builtin_resources && site[:path].start_with?("#{builtin_resources}/")
      site
    end

    def unit_analysis(entry, kind, site = nil, feature_calls: [])
      key = [entry.builtin, entry.path]
      @unit_analyses[key] ||= analyze_unit(entry, kind)
    rescue EvaluationError, SyntaxError => error
      raise unless site

      message = "#{format_location(site)}: #{error.message}"
      sites = feature_calls.map { |feature| "  called at #{format_location(feature[:site])}" }
      raise EvaluationError, ([message] + sites).join("\n")
    end

    def resolve_unit_user(kind, entry, unit_scope, user, site, explicit_for_user: nil, feature_calls: [])
      return user if unit_scope.nil?

      case unit_scope[:value]
      when :system
        if explicit_for_user
          STDERR.puts "warning: #{format_location(site)}: #{kind} #{entry.name.inspect} declares scope :system (at #{entry.path}:#{unit_scope[:line]}); ignoring for_user #{explicit_for_user.inspect} and evaluating in system scope"
        end
        nil
      when :user
        if user.nil?
          message = "#{format_location(site)}: #{kind} #{entry.name.inspect} requires a target user (declared scope :user at #{entry.path}:#{unit_scope[:line]})"
          sites = feature_calls.map { |feature| "  called at #{format_location(feature[:site])}" }
          raise EvaluationError, ([message] + sites).join("\n")
        end
        user
      else
        raise EvaluationError, "invalid unit scope #{unit_scope[:value].inspect}"
      end
    end

    private

    def precollect_ports
      @port_scan_entries = {}
      precollect_host_ports(@entry.path, {})
    ensure
      @port_scan_entries = nil
    end

    def precollect_host_ports(name, seen)
      begin
        path = workspace_path(name)
        return if seen[path]

        seen[path] = true
        source = read(path).dup.force_encoding(Encoding::UTF_8)
        ast = parse_ruby(source, path)
      rescue EvaluationError, SyntaxError
        return
      end
      return unless ast

      ast[1].each do |statement|
        statement = statement[2] if statement[0] == :assign
        call = statement[0] == :method_add_block ? statement[1] : statement
        identifier, args = top_level_call(call)
        next unless identifier

        site = {path: path, line: identifier[2][0]}
        case identifier[1]
        when "port", "ports"
          precollect_port_override(source, statement, identifier, args, site)
        when "include_file", "use_module", "use_feature"
          next if statement[0] == :method_add_block

          name = optional_literal_name(source, positional_arguments(args).first)
          next unless name

          if identifier[1] == "include_file"
            precollect_host_ports(name, seen)
          else
            precollect_unit_ports(identifier[1], name, seen)
          end
        end
      end
    end

    def precollect_unit_ports(call, name, seen)
      key = [call, name]
      return if seen[key]

      seen[key] = true
      begin
        kind = call.delete_prefix("use_")
        entry = kind == "module" ? module_entry(name) : feature_entry(name, activate: false)
        analysis = unit_analysis(entry, kind)
      rescue EvaluationError, SyntaxError
        return
      end
      analysis[:port_dependencies].each do |child_call, child_name|
        precollect_unit_ports(child_call, child_name, seen)
      end
    end

    def precollect_port_override(source, statement, identifier, args, site)
      arguments = positional_arguments(args)
      if statement[0] == :method_add_block
        return unless identifier[1] == "ports" && arguments.empty? && args.nil?

        block = statement[2]
        body = block[0] == :do_block ? block[2][1] : block[2]
        body.each do |item|
          nested, nested_args = top_level_call(item)
          next unless nested && ["port", "ports"].include?(nested[1])

          precollect_port_override(source, item, nested, nested_args, site.merge(line: nested[2][0]))
        end
      elsif identifier[1] == "port" && arguments.length == 2
        name, value = arguments.map { |argument| port_literal(source, argument) }
        ports.candidate(name, :override, value, site) unless name.nil? || value.nil?
      elsif identifier[1] == "ports" && arguments.length == 1
        literal_keywords(source, arguments.first).each do |name, node|
          value = port_literal(source, node)
          ports.candidate(name, :override, value, site) unless value.nil?
        end
      end
    end

    def parse_ruby(source, path)
      Ripper.sexp(source, path)
    rescue ArgumentError => error
      raise EvaluationError, "#{path}: #{error.message}"
    end

    def analyze_unit(entry, kind)
      source = read(entry.path, builtin_resources: (entry.resources if entry.builtin)).dup.force_encoding(Encoding::UTF_8)
      ast = parse_ruby(source, entry.path)
      unless ast
        RubyVM::InstructionSequence.compile(source, entry.path)
        raise EvaluationError, "#{entry.path}: invalid Ruby #{kind} syntax"
      end

      direct_modules = []
      unit_scope = nil
      scope_position = nil

      ast[1].each do |statement|
        identifier, args = top_level_call(statement)
        next unless identifier

        case identifier[1]
        when "scope"
          line = identifier[2][0]
          unless Array === args && args[0] == :args_add_block && args[2] == false &&
              Array === args[1] && args[1].length == 1
            raise EvaluationError, "#{entry.path}:#{line}: scope requires a single literal :system or :user argument"
          end
          begin
            value = literal_scope(args[1][0])
          rescue EvaluationError => error
            raise EvaluationError, "#{entry.path}:#{line}: #{error.message}"
          end
          if unit_scope
            raise EvaluationError, "#{entry.path}:#{line}: duplicate scope declaration"
          end
          scope_position = identifier[2]
          unit_scope = {value: value, line: line}
        when "use_module"
          next unless kind == "module"

          line = identifier[2][0]
          literal = args[1][0] if Array === args && args[0] == :args_add_block
          begin
            name = literal_name(source, literal)
          rescue EvaluationError => error
            raise EvaluationError, "#{entry.path}:#{line}: #{error.message}"
          end
          direct_modules << [identifier[2], name]
        end
      end

      module_positions = direct_modules.map(&:first)
      port_dependencies = []
      each_unit_node(ast) do |node|
        check_unit_call(node, entry.path, kind, module_positions, scope_position)
        identifier, args = top_level_call(node)
        case identifier&.[](1)
        when "port"
          collect_unit_port(source, entry, identifier, args)
        when "use_feature", "use_module"
          name = optional_literal_name(source, positional_arguments(args).first)
          port_dependencies << [identifier[1], name] if name
        end
      end
      {
        scope: unit_scope,
        port_dependencies: port_dependencies,
        dependencies: direct_modules.map { |(line, _), name| [line, name] }
      }
    end

    def each_unit_node(node, &block)
      return unless Array === node

      yield node
      node.each { |child| each_unit_node(child, &block) }
    end

    def collect_unit_port(source, entry, identifier, args)
      arguments = positional_arguments(args)
      return unless arguments.length == 2

      name = port_literal(source, arguments.first)
      keywords = literal_keywords(source, arguments.last)
      modes = keywords.keys - [:shared]
      return unless Symbol === name && modes.length == 1 && %i[default fixed reserve].include?(modes.first)

      mode = modes.first
      value = port_literal(source, keywords[mode])
      return if value.nil?

      site = {path: entry.path, line: identifier[2][0]}
      site[:builtin] = true if entry.builtin
      ports.candidate(name, mode, value, site)
    end

    def positional_arguments(args)
      Array === args && args[0] == :args_add_block && Array === args[1] && args[2] == false ? args[1] : []
    end

    def literal_keywords(source, node)
      return {} unless Array === node && node[0] == :bare_assoc_hash
      return {} if node[1].any? { |entry| entry[0] == :assoc_splat }

      node[1].each_with_object({}) do |entry, keywords|
        next unless entry[0] == :assoc_new

        key = entry[1]
        name = key[0] == :@label ? key[1].delete_suffix(":").to_sym : port_literal(source, key)
        keywords[name] = entry[2] unless name.nil?
      end
    end

    def optional_literal_name(source, node)
      literal_name(source, node)
    rescue EvaluationError
      nil
    end

    def port_literal(source, node)
      return unless Array === node

      case node[0]
      when :@int
        Integer(node[1], 0)
      when :symbol_literal
        node[1][1][1].to_sym
      when :dyna_symbol
        optional_literal_name(source, [:string_literal, node[1]])&.to_sym
      when :string_literal, :string_concat
        optional_literal_name(source, node)
      when :paren
        port_literal(source, node[1].first) if node[1]&.length == 1
      when :unary
        value = port_literal(source, node[2])
        -value if node[1] == :-@ && Integer === value
      when :array
        values = (node[1] || []).map { |item| port_literal(source, item) }
        values unless values.any?(&:nil?)
      when :dot2, :dot3
        first = port_literal(source, node[1])
        last = port_literal(source, node[2])
        Range.new(first, last, node[0] == :dot3) if Integer === first && Integer === last
      end
    end

    def top_level_call(statement)
      return nil unless Array === statement

      case statement[0]
      when :command
        statement[1, 2]
      when :command_call
        statement[3, 2] if self_receiver?(statement[1])
      when :method_add_arg
        call = statement[1]
        identifier = call[1] if call[0] == :fcall
        identifier = call[3] if call[0] == :call && self_receiver?(call[1]) && Array === call[3]
        [identifier, statement[2][1]]
      end
    end

    def self_receiver?(node)
      Array === node && node[0] == :var_ref && node[1][0, 2] == [:@kw, "self"]
    end

    def literal_scope(node)
      if Array === node
        case node[0]
        when :paren
          return literal_scope(node[1].first) if node[1]&.length == 1
        when :symbol_literal
          symbol = node[1]
          if Array === symbol && symbol[0] == :symbol && Array === symbol[1] && symbol[1][0] == :@ident
            name = symbol[1][1]
            return name.to_sym if name == "system" || name == "user"
          end
        end
      end
      raise EvaluationError, "scope requires a single literal :system or :user argument"
    end

    def literal_name(source, node)
      if Array === node
        case node[0]
        when :paren
          return literal_name(source, node[1].first) if node[1]&.length == 1
        when :string_concat
          return literal_name(source, node[1]) + literal_name(source, node[2])
        when :string_literal
          content = node[1].drop(1)
          if content.all? { |token| token[0] == :@tstring_content }
            value = content.map { |token| token[1] }.join
            return value unless value.include?("\\")

            return escaped_literal_name(source, content)
          end
        end
      end
      raise EvaluationError, "use_module requires a literal module name"
    end

    def escaped_literal_name(source, content)
      tokens = Ripper.lex(source)
      first = tokens.index { |position, kind| position == content.first[2] && kind == :on_tstring_content }
      last = tokens.index { |position, kind| position == content.last[2] && kind == :on_tstring_content }
      unless first && first > 0 && last && tokens[first - 1][1] == :on_tstring_beg &&
          tokens[last + 1]&.[](1) == :on_tstring_end
        raise EvaluationError, "use_module requires an inline literal module name"
      end

      # The parser already verified this literal has no embedded expressions.
      eval(tokens[(first - 1)..(last + 1)].map { |part| part[2] }.join, TOPLEVEL_BINDING)
    end

    def check_unit_call(node, path, kind, allowed_modules, allowed_scope)
      identifier = case node[0]
      when :command, :fcall, :vcall then node[1]
      when :command_call, :call then node[3] if self_receiver?(node[1])
      end
      if Array === identifier
        if kind == "module" && identifier[1] == "use_module" && !allowed_modules.include?(identifier[2])
          raise EvaluationError, "#{path}:#{identifier[2][0]}: use_module must be a top-level call in a module entry"
        elsif identifier[1] == "scope" && identifier[2] != allowed_scope
          raise EvaluationError, "#{path}:#{identifier[2][0]}: scope must be a top-level call in a #{kind} entry"
        end
      end
    end

    def track_external_inputs
      @reusable = true
      trace = TracePoint.new(:call, :c_call) do |event|
        next if @external_input_tracking_suspended || event.path == __FILE__

        owner = event.defined_class
        # Built-in File.join only combines path components; Ruby callbacks are still traced.
        next if event.event == :c_call && owner == File.singleton_class && event.method_id == :join

        random_input = Random === event.self && %i[initialize rand bytes].include?(event.method_id)
        if random_input || INPUT_CLASSES.include?(owner) || INPUT_METHODS[owner]&.include?(event.method_id) || event.self.equal?(ENV)
          # The snapshot covers the DSL's own reads. A path and the bytes read
          # are unavailable here for arbitrary Ruby and subprocess inputs.
          mark_non_reusable!
          trace.disable
        end
      end
      trace.enable { yield }
      @reusable
    end
  end

  module ContextDelegation
    def host_id = @context.host_id
    def target_user = @context.target_user
    def params = @context.params
    def param_provided?(name) = @context.param_provided?(name)
    def port(name, host: Context::UNSET) = @context.port(name, host: host)
    def validate = @context.validate
    def default(value) = @context.default(value)
    def force(value) = @context.force(value)
    def first(value) = @context.first(value)
    def last(value) = @context.last(value)
  end

  class UnitDefinition
    include ContextDelegation

    DURATION = /\A[0-9]+(?:\.[0-9]+)?(?:us|ms|s|m|min|h|d|w)?\z/
    TARGET = /\A[A-Za-z0-9_:@.-]+\.target\z/
    UNIT_REF = /\A(?:[A-Za-z0-9_.:@-]|\\x[0-9A-Fa-f]{2})+\.(?:service|timer|socket|path|target|slice|mount|automount|swap|device|scope)\z/
    DIRECTIVE_KEY = /\A[A-Za-z][A-Za-z0-9-]*\z/
    SERVICE_NAME = /\A(?:[A-Za-z0-9_.:@-]|\\x[0-9A-Fa-f]{2})+\.service\z/
    OCTAL_MODE = /\A0?[0-7]{3,4}\z/

    def initialize(context, drop_in, primary_section = nil)
      @context = context
      @drop_in = drop_in
      @primary_section = primary_section
      @sections = {"Unit" => {}}
      @sections[primary_section] = {} if primary_section
      @sections["Install"] = {}
      @reset_keys = {}
    end

    def description(value)
      unless text?(value) && !value.strip.empty? && !value.rstrip.end_with?("\\")
        raise EvaluationError, "invalid description"
      end
      assign("Unit", "Description", [value.gsub("%", "%%")])
    end

    def after(value)
      unit_ref_list("After", "after", value)
    end

    def wants(value)
      unit_ref_list("Wants", "wants", value)
    end

    def requires(value)
      unit_ref_list("Requires", "requires", value)
    end

    def wanted_by(value)
      targets = Array === value ? value : [value]
      if targets.empty? || !targets.all? { |item| String === item && item.bytesize <= 255 && TARGET.match?(item) && !item.start_with?(".", "@") && item.count("@") <= 1 }
        raise EvaluationError, "invalid wanted_by target"
      end

      assign("Install", "WantedBy", targets.map(&:dup))
    end

    def unit(values)
      assign_section("Unit", values)
    end

    def install(values)
      assign_section("Install", values)
    end

    def render
      validate_complete!

      @sections.filter_map do |name, fields|
        next if fields.empty?

        lines = fields.sort.flat_map do |key, values|
          prefix = @drop_in && @reset_keys[[name, key]] ? ["#{key}=\n"] : []
          prefix + values.map { |value| "#{key}=#{value}\n" }
        end
        "[#{name}]\n#{lines.join}"
      end.join("\n")
    end

    private

    def validate_complete!
      if @sections.values.all?(&:empty?)
        raise EvaluationError, "systemd.dropin requires at least one field"
      end
    end

    def text?(value)
      String === value && value.valid_encoding? && !value.match?(/[\x00-\x1f\x7f]/)
    end

    def unit_ref_list(directive, label, value)
      units = Array === value ? value : [value]
      valid = !units.empty? && units.all? do |item|
        String === item && item.bytesize <= 255 && UNIT_REF.match?(item) &&
          !item.start_with?(".", "@") && item.count("@") <= 1
      end
      raise EvaluationError, "invalid #{label} unit" unless valid

      assign("Unit", directive, units.map(&:dup))
    end

    def format_octal_mode(value, label = "directory_mode")
      if Integer === value && (0..0o7777).cover?(value)
        format("%04o", value)
      elsif String === value && OCTAL_MODE.match?(value)
        value.dup
      else
        raise EvaluationError, "invalid #{label}"
      end
    end

    def duration_list(name, value, reset_on_dropin: false)
      items = Array === value ? value : [value]
      if items.empty? || !items.all? { |item| String === item && DURATION.match?(item) }
        raise EvaluationError, "invalid #{name} duration"
      end

      assign(@primary_section, directive_for(name), items.map(&:dup), reset_on_dropin: reset_on_dropin)
    end

    def directive_for(name)
      name.split("_").map(&:capitalize).join
    end

    def assign(section_name, name, values, reset_on_dropin: false)
      section = @sections.fetch(section_name)
      raise EvaluationError, "duplicate systemd field #{name}" if section.key?(name)

      section[name] = values
      @reset_keys[[section_name, name]] = true if reset_on_dropin
      nil
    end

    def assign_section(section_name, values)
      unless Hash === values && !values.empty?
        raise EvaluationError, "systemd #{section_name.downcase} options must be a nonempty hash"
      end

      values.each do |key, raw|
        unless String === key && DIRECTIVE_KEY.match?(key)
          raise EvaluationError, "invalid systemd directive name #{key.inspect}"
        end

        formatted = if Array === raw
          raise EvaluationError, "systemd directive #{key} array must be nonempty" if raw.empty?
          raw.map { |item| format_directive_scalar(key, item, allow_empty: @drop_in) }
        else
          [format_directive_scalar(key, raw, allow_empty: @drop_in)]
        end
        assign(section_name, key, formatted)
      end
      nil
    end

    def format_directive_scalar(key, value, allow_empty:)
      case value
      when true then "yes"
      when false then "no"
      when Integer then value.to_s
      when String
        if !text?(value) || value.rstrip.end_with?("\\")
          raise EvaluationError, "invalid systemd value for #{key}"
        end
        if value.empty?
          raise EvaluationError, "invalid systemd value for #{key}" unless allow_empty
          ""
        elsif value.strip.empty?
          raise EvaluationError, "invalid systemd value for #{key}"
        else
          value.dup
        end
      else
        raise EvaluationError, "invalid systemd value for #{key}"
      end
    end
  end

  class ServiceDefinition < UnitDefinition
    RESTART_POLICIES = %w[no on-success on-failure on-abnormal on-watchdog on-abort always].freeze
    SERVICE_TYPES = %w[simple exec forking oneshot dbus notify notify-reload idle].freeze
    ACCOUNT_TOKEN = /\A(?:0|[1-9][0-9]*|[A-Za-z_][A-Za-z0-9_.-]*\$?)\z/

    attr_reader :env_entries

    def initialize(context, drop_in, scope: :system)
      super(context, drop_in, "Service")
      @scope = scope
      @env_entries = {}
    end

    def service(values)
      assign_section("Service", values)
    end

    def type(value)
      raise EvaluationError, "invalid service type" unless SERVICE_TYPES.include?(value)

      assign("Service", "Type", [value.dup])
    end

    def working_directory(value)
      unless text?(value) && (value.start_with?("/") || value.start_with?("-/")) && !value.rstrip.end_with?("\\")
        raise EvaluationError, "invalid working_directory: expected an absolute path"
      end

      assign("Service", "WorkingDirectory", [value.gsub("%", "%%")])
    end

    def user(value)
      unless @scope == :system
        raise EvaluationError, "service user is only valid for scope: :system"
      end
      formatted = format_account_token(value, "user")
      assign("Service", "User", [formatted])
    end

    def group(value)
      unless @scope == :system
        raise EvaluationError, "service group is only valid for scope: :system"
      end
      formatted = format_account_token(value, "group")
      assign("Service", "Group", [formatted])
    end

    def env(values)
      if @drop_in
        raise EvaluationError, "env is only available in systemd.service, not drop-ins; use systemd.env instead"
      end
      unless Hash === values && !values.empty?
        raise EvaluationError, "service env requires a nonempty hash of variables"
      end

      values.each do |key, val|
        raise EvaluationError, "duplicate systemd service env variable #{key.inspect}" if @env_entries.key?(key)
        @env_entries[key] = val
      end
      nil
    end

    def exec_start(argv)
      valid = Array === argv && argv.all? { |arg| text?(arg) }
      unless valid && argv.first&.start_with?("/") && !argv.first.end_with?("/")
        raise EvaluationError, "invalid exec_start: expected an absolute executable path and string arguments"
      end

      command = argv.map do |arg|
        escaped = arg.gsub(/["\\%]/) { |char| char == "%" ? "%%" : "\\#{char}" }
        %("#{escaped}")
      end.join(" ")
      # The colon prefix disables systemd's environment expansion.
      assign("Service", "ExecStart", [":#{command}"], reset_on_dropin: true)
    end

    def restart(value)
      raise EvaluationError, "invalid restart policy" unless RESTART_POLICIES.include?(value)

      assign("Service", "Restart", [value.dup])
    end

    def restart_sec(value)
      raise EvaluationError, "invalid restart_sec duration" unless String === value && DURATION.match?(value)

      assign("Service", "RestartSec", [value.dup])
    end

    private

    def format_account_token(value, label)
      if Integer === value && value >= 0
        value.to_s
      elsif String === value && ACCOUNT_TOKEN.match?(value)
        value.dup
      else
        raise EvaluationError, "invalid service #{label} #{value.inspect}"
      end
    end

    def validate_complete!
      return super if @drop_in
      return if @sections["Service"].key?("ExecStart")

      raise EvaluationError, "systemd.service requires exec_start"
    end
  end

  class TimerDefinition < UnitDefinition
    TRIGGER_KEYS = %w[
      OnCalendar
      OnBootSec
      OnStartupSec
      OnActiveSec
      OnUnitActiveSec
      OnUnitInactiveSec
      OnClockChange
      OnTimezoneChange
    ].freeze

    def initialize(context, drop_in)
      super(context, drop_in, "Timer")
    end

    def timer(values)
      assign_section("Timer", values)
    end

    def on_calendar(value)
      items = Array === value ? value : [value]
      if items.empty? || !items.all? { |item| text?(item) && !item.strip.empty? && !item.rstrip.end_with?("\\") }
        raise EvaluationError, "invalid on_calendar specification"
      end

      assign("Timer", "OnCalendar", items.map(&:dup), reset_on_dropin: true)
    end

    def on_boot_sec(value)
      duration_list("on_boot_sec", value, reset_on_dropin: true)
    end

    def on_startup_sec(value)
      duration_list("on_startup_sec", value, reset_on_dropin: true)
    end

    def on_active_sec(value)
      duration_list("on_active_sec", value, reset_on_dropin: true)
    end

    def on_unit_active_sec(value)
      duration_list("on_unit_active_sec", value, reset_on_dropin: true)
    end

    def on_unit_inactive_sec(value)
      duration_list("on_unit_inactive_sec", value, reset_on_dropin: true)
    end

    def accuracy_sec(value)
      raise EvaluationError, "invalid accuracy_sec duration" unless String === value && DURATION.match?(value)

      assign("Timer", "AccuracySec", [value.dup])
    end

    def randomized_delay_sec(value)
      raise EvaluationError, "invalid randomized_delay_sec duration" unless String === value && DURATION.match?(value)

      assign("Timer", "RandomizedDelaySec", [value.dup])
    end

    def persistent(value)
      unless value.equal?(true) || value.equal?(false)
        raise EvaluationError, "persistent must be true or false"
      end

      assign("Timer", "Persistent", [value ? "yes" : "no"])
    end

    def wake_system(value)
      unless value.equal?(true) || value.equal?(false)
        raise EvaluationError, "wake_system must be true or false"
      end

      assign("Timer", "WakeSystem", [value ? "yes" : "no"])
    end

    def target_unit(value)
      unless String === value && value.bytesize <= 255 && SERVICE_NAME.match?(value) &&
          !value.start_with?(".", "@") && value.count("@") <= 1
        raise EvaluationError, "invalid target_unit: expected a .service unit name"
      end

      assign("Timer", "Unit", [value.dup])
    end

    private

    def validate_complete!
      return super if @drop_in
      return if TRIGGER_KEYS.any? { |key| @sections["Timer"].key?(key) }

      raise EvaluationError, "systemd.timer requires at least one trigger"
    end
  end

  class GenericDropinDefinition < UnitDefinition
    SECTIONS = {
      "socket" => "Socket",
      "path" => "Path",
      "target" => nil,
      "slice" => "Slice",
      "mount" => "Mount",
      "automount" => "Automount",
      "swap" => "Swap"
    }.freeze

    def initialize(context, suffix)
      super(context, true, SECTIONS.fetch(suffix))
    end

    %w[socket path slice mount automount swap].each do |section|
      title = section.capitalize
      define_method(section) do |values|
        unless @primary_section == title
          raise EvaluationError, "#{section} options are only valid for .#{section} drop-ins"
        end
        assign_section(title, values)
      end
    end
  end

  class MountDefinition < UnitDefinition
    FS_TYPE = /\A[A-Za-z0-9._-]+\z/

    def initialize(context, where)
      super(context, false, "Mount")
      assign("Mount", "Where", [where.dup])
    end

    def mount(values)
      assign_section("Mount", values)
    end

    def what(value)
      unless text?(value) && !value.strip.empty? && !value.rstrip.end_with?("\\")
        raise EvaluationError, "invalid mount what source"
      end

      assign("Mount", "What", [value.dup])
    end

    def type(value)
      unless String === value && FS_TYPE.match?(value)
        raise EvaluationError, "invalid mount filesystem type"
      end

      assign("Mount", "Type", [value.dup])
    end

    def options(value)
      items = Array === value ? value : [value]
      if items.empty? || !items.all? { |item| text?(item) && !item.strip.empty? && !item.rstrip.end_with?("\\") }
        raise EvaluationError, "invalid mount options"
      end

      assign("Mount", "Options", [items.join(",")])
    end

    def directory_mode(value)
      assign("Mount", "DirectoryMode", [format_octal_mode(value, "directory_mode")])
    end

    def timeout_sec(value)
      unless value == "infinity" || (String === value && DURATION.match?(value))
        raise EvaluationError, "invalid timeout_sec duration"
      end

      assign("Mount", "TimeoutSec", [value.dup])
    end

    private

    def validate_complete!
      return if @sections["Mount"].key?("What")

      raise EvaluationError, "systemd.mount requires what"
    end
  end

  class AutomountDefinition < UnitDefinition
    def initialize(context, where)
      super(context, false, "Automount")
      assign("Automount", "Where", [where.dup])
    end

    def automount(values)
      assign_section("Automount", values)
    end

    def directory_mode(value)
      assign("Automount", "DirectoryMode", [format_octal_mode(value, "directory_mode")])
    end

    def timeout_idle_sec(value)
      raise EvaluationError, "invalid timeout_idle_sec duration" unless String === value && DURATION.match?(value)

      assign("Automount", "TimeoutIdleSec", [value.dup])
    end

    private

    def validate_complete!
      nil
    end
  end

  class TmpfilesDefinition
    include ContextDelegation

    ENTRY_TYPE = /\A[fFwWdDevqQpLcbCxXrRzZtThHaA][+!\-~=^]*\z/
    MODE_STR = /\A[~:]?0?[0-7]{3,4}\z/
    AGE_STR = /\A~?[0-9]+(?:\.[0-9]+)?(?:us|ms|s|m|min|h|d|w)?\z/
    TOKEN = /\A(?:-|0|[1-9][0-9]*|[A-Za-z_][A-Za-z0-9_.-]*\$?)\z/

    def initialize(context)
      @context = context
      @lines = []
    end

    def entry(type, path, mode: "-", owner: "-", group: "-", age: "-", argument: nil)
      unless String === type && ENTRY_TYPE.match?(type) && type[1..].chars.uniq.length == type.length - 1
        raise EvaluationError, "invalid tmpfiles entry type #{type.inspect}"
      end
      unless text?(path) && !path.strip.empty? && path != "-"
        raise EvaluationError, "invalid tmpfiles path"
      end
      formatted_path = format_path(path)
      formatted_mode = format_mode(mode)
      formatted_owner = format_token(owner, "owner")
      formatted_group = format_token(group, "group")
      formatted_age = format_age(age)
      columns = [type, formatted_path, formatted_mode, formatted_owner, formatted_group, formatted_age]
      unless argument.nil?
        unless text?(argument) && !argument.strip.empty? && !argument.start_with?(" ")
          raise EvaluationError, "invalid tmpfiles argument"
        end
        columns << argument
      end
      @lines << "#{columns.join(" ")}\n"
      nil
    end

    def render
      raise EvaluationError, "systemd.tmpfiles requires at least one entry" if @lines.empty?

      @lines.join
    end

    private

    def text?(value)
      String === value && value.valid_encoding? && !value.match?(/[\x00-\x1f\x7f]/)
    end

    def format_path(path)
      if path.match?(/[\s"'\\#]/)
        escaped = path.gsub(/["\\]/) { |char| "\\#{char}" }
        %("#{escaped}")
      else
        path.dup
      end
    end

    def format_mode(value)
      if Integer === value && (0..0o7777).cover?(value)
        format("%04o", value)
      elsif value == "-" || (String === value && MODE_STR.match?(value))
        value.dup
      else
        raise EvaluationError, "invalid tmpfiles mode #{value.inspect}"
      end
    end

    def format_token(value, label)
      if Integer === value && value >= 0
        value.to_s
      elsif String === value && TOKEN.match?(value)
        value.dup
      else
        raise EvaluationError, "invalid tmpfiles #{label} #{value.inspect}"
      end
    end

    def format_age(value)
      if value == "-" || (String === value && AGE_STR.match?(value))
        value.dup
      else
        raise EvaluationError, "invalid tmpfiles age #{value.inspect}"
      end
    end
  end

  class SystemdScope
    include ContextDelegation

    def initialize(context, scope = nil)
      unless scope.nil? || scope == :system || scope == :user
        raise EvaluationError, "systemd scope must be :system or :user"
      end
      @context = context
      @scope = scope
    end

    def service(name, scope: @scope, enabled: Context::UNSET, &block)
      @context.__send__(:declare_systemd_service, name, scope: scope, enabled: enabled, &block)
    end

    def timer(name, scope: @scope, enabled: Context::UNSET, &block)
      @context.__send__(:declare_systemd_timer, name, scope: scope, enabled: enabled, &block)
    end

    def mount(where, scope: @scope, enabled: Context::UNSET, &block)
      @context.__send__(:declare_systemd_mount, where, scope: scope, enabled: enabled, &block)
    end

    def automount(where, scope: @scope, enabled: Context::UNSET, &block)
      @context.__send__(:declare_systemd_automount, where, scope: scope, enabled: enabled, &block)
    end

    def tmpfiles(name, scope: @scope, &block)
      @context.__send__(:declare_systemd_tmpfiles, name, scope: scope, &block)
    end

    def dropin(name, fragment, scope: @scope, &block)
      @context.__send__(:declare_systemd_dropin, name, fragment, scope: scope, &block)
    end

    def enable(*names, scope: @scope, priority: nil, refuse_if_active: nil)
      @context.__send__(
        :declare_systemd_enablement_list, names, true,
        scope: scope, priority: priority, refuse_if_active: refuse_if_active
      )
    end

    def disable(*names, scope: @scope, priority: nil)
      @context.__send__(:declare_systemd_enablement_list, names, false, scope: scope, priority: priority)
    end

    def env(name, values, scope: @scope)
      @context.__send__(:declare_systemd_env, name, values, scope: scope)
    end
  end

  class CaddySites
    def initialize(context)
      @context = context
    end

    def host(address, **site)
      @context.use_module("network/caddy", hosts: {address => site})
    end
  end

  class Context
    UNSET = Object.new.freeze

    attr_reader :params

    def initialize(evaluation, entry, feature_calls = [], user = nil, arguments = {},
      module_origin: nil, module_calls: [], dependencies: [], unit_scope: nil)
      @evaluation = evaluation
      @entry = entry
      @feature_calls = feature_calls
      @default_user = user
      @user_override = nil
      @system_override = false
      @arguments = arguments
      @module_origin = module_origin
      @module_calls = module_calls
      @dependencies = dependencies.dup
      @unit_scope = unit_scope
      @unit_scope_executed = false
      @include_stack = [entry.path]
      @params = {}
      @provided_params = {}
    end

    def evaluate
      evaluate_file(@entry.path)

      if @unit_scope && !@unit_scope_executed
        raise EvaluationError, "#{@entry.path}:#{@unit_scope[:line]}: scope #{@unit_scope[:value].inspect} must execute once"
      end

      if @module_origin
        unless @dependencies.empty?
          line, name = @dependencies.first
          raise EvaluationError, "#{@entry.path}:#{line}: use_module #{name.inspect} must execute once"
        end
        @module_calls.each do |call|
          unknown = call.arguments.keys - params.keys
          next if unknown.empty?

          raise EvaluationError, "#{call.site[:path]}:#{call.site[:line]}: unknown module parameter(s) for #{@module_origin[:name].inspect}: #{unknown.join(', ')}"
        end
      else
        unknown = @arguments.keys - params.keys
        unless unknown.empty?
          raise EvaluationError, "#{@entry.path}: unknown feature parameter(s): #{unknown.join(', ')}"
        end
      end
    end

    def host_id
      @evaluation.host
    end

    def port(name, value = UNSET, default: UNSET, fixed: UNSET, reserve: UNSET, claim: UNSET, host: UNSET, shared: UNSET)
      modes = {override: value, default: default, fixed: fixed, reserve: reserve, claim: claim, host: host}
      modes.delete_if { |_, option| UNSET.equal?(option) }
      if modes.length > 1
        raise EvaluationError, "port accepts only one of a value, default:, fixed:, reserve:, claim: or host:"
      end

      kind, selected = modes.first
      unless UNSET.equal?(shared)
        unless true.equal?(shared) || false.equal?(shared)
          raise EvaluationError, "port shared: must be true or false"
        end
        unless %i[default fixed claim].include?(kind)
          raise EvaluationError, "port shared: requires default:, fixed: or claim:"
        end
      end

      site = source_location
      case kind
      when nil, :host
        @evaluation.ports.read(name, site, host: host)
      when :override
        require_host_ports!
        @evaluation.ports.override(name, selected, site)
      else
        @evaluation.ports.register(name, kind, selected, true.equal?(shared), site)
      end
    end

    def ports(**overrides, &block)
      require_host_ports!
      PortsBlock.apply(PortsBlock.new(@evaluation), overrides, block)
    end

    def target_user
      return nil if @system_override

      @user_override || @default_user
    end

    def scope(value = UNSET)
      site = source_location
      unless @unit_scope && site[:path] == @entry.path && site[:line] == @unit_scope[:line] &&
          value == @unit_scope[:value] && !@unit_scope_executed && !block_given?
        raise EvaluationError, "scope must be a top-level call in a module or feature entry"
      end
      @unit_scope_executed = true
      nil
    end

    def default_user(user)
      unless @feature_calls.empty? && !@module_origin && @user_override.nil? && !@system_override
        raise EvaluationError, "default_user is only available at the top level of host declarations"
      end

      @evaluation.default_user = @default_user = validate_user(user)
    end

    def for_user(user, &block)
      raise EvaluationError, "for_user requires a block" unless block

      previous_user = @user_override
      previous_system = @system_override
      begin
        @user_override = validate_user(user)
        @system_override = false
        yield
      ensure
        @user_override = previous_user
        @system_override = previous_system
      end
    end

    def for_system(&block)
      raise EvaluationError, "for_system requires a block" unless block

      previous_user = @user_override
      previous_system = @system_override
      begin
        @user_override = nil
        @system_override = true
        yield
      ensure
        @user_override = previous_user
        @system_override = previous_system
      end
    end

    def param(name, required: false, default: UNSET, merge: nil, values: UNSET)
      return module_param(name, required, default, merge, values) if @module_origin

      raise EvaluationError, "merge is only available for module parameters" unless merge.nil?
      unless !@feature_calls.empty? && name.is_a?(Symbol)
        raise EvaluationError, "param requires a symbol in a feature"
      end
      raise EvaluationError, "duplicate feature parameter #{name.inspect}" if params.key?(name)

      provided = @arguments.key?(name)
      resolved = if provided
        @arguments[name]
      elsif !default.equal?(UNSET)
        default
      elsif required
        raise EvaluationError, "missing required feature parameter #{name.inspect}"
      end
      store_param(name, resolved, provided, values)
    end

    def param_provided?(name)
      unless Symbol === name && @provided_params.key?(name)
        raise EvaluationError, "param_provided? requires a declared parameter Symbol: #{name.inspect}"
      end

      @provided_params.fetch(name)
    end

    def validate
      @validator ||= Validator.new(@evaluation)
    end

    def json_content(object, merge: nil)
      JsonContent.render(object, merge: merge)
    end

    def caddy
      raise EvaluationError, "caddy.host is available in hosts and features. Use a top-level use_module with hosts: in modules" if @module_origin

      CaddySites.new(self)
    end

    def use_module(name, **arguments)
      site = source_location
      if @module_origin
        dependency = @dependencies.index([site[:line], name]) if site[:path] == @entry.path &&
          target_user == @module_origin[:user]
        unless dependency
          raise EvaluationError, "use_module must use a fixed name in a top-level call in the module entry"
        end
        @dependencies.delete_at(dependency)
      end
      snapshot = arguments.to_h { |key, value| [key, snapshot_parameter(value)] }
      call = ModuleCall.new(
        site, @feature_calls, @module_origin&.fetch(:name), @module_origin&.fetch(:user), snapshot
      )
      @evaluation.modules.add(name, target_user, call, explicit_for_user: @user_override)
    end

    def use_feature(name, **arguments)
      raise EvaluationError, "module entries cannot enable features" if @module_origin

      site = source_location
      entry = @evaluation.feature_entry(name)
      call = @evaluation.feature_call(entry.name, site)
      calls = @feature_calls + [call]
      if @feature_calls.any? { |ancestor| ancestor[:name] == entry.name }
        trace = calls.map { |item| "#{item[:name]} (#{item[:site].values_at(:path, :line).join(':')})" }
        raise EvaluationError, "feature cycle: #{trace.join(' -> ')}"
      end

      analysis = @evaluation.unit_analysis(entry, "feature", site, feature_calls: @feature_calls)
      resolved_user = @evaluation.resolve_unit_user(
        "feature", entry, analysis[:scope], target_user, site,
        explicit_for_user: @user_override, feature_calls: @feature_calls
      )
      Context.new(@evaluation, entry, calls, resolved_user, arguments, unit_scope: analysis[:scope]).evaluate
    end

    def include_file(path)
      resolved = if @entry.builtin
        @evaluation.resource_path(@entry.resources, path)
      else
        @evaluation.workspace_include(path)
      end
      if @include_stack.include?(resolved)
        cycle = @include_stack.drop(@include_stack.index(resolved)) + [resolved]
        raise EvaluationError, "include_file cycle: #{cycle.join(' -> ')}"
      end

      @include_stack.push(resolved)
      begin
        evaluate_file(resolved)
      ensure
        @include_stack.pop
      end
    end

    def packages(*names)
      list = flatten_nonempty_strings(names, "packages")
      declare("packages", list)
    end

    def aur_packages(*names)
      list = flatten_nonempty_strings(names, "aur_packages")
      declare("aur_packages", list)
    end

    def login_env(*services)
      unless @feature_calls.empty? && !@module_origin && @user_override.nil?
        raise EvaluationError, "login_env must be declared in host scope (not inside for_user, features, or modules)"
      end
      list = flatten_nonempty_strings(services, "login_env")
      declare("login_env", list, {}, nil, nil)
    end

    def env(name, value = UNSET, scope: nil, prepend: UNSET, append: UNSET)
      unless String === name && /\A[A-Za-z_][A-Za-z0-9_]*\z/.match?(name)
        raise EvaluationError, "invalid environment name #{name.inspect}"
      end
      resolved_scope, target_account = resolve_scope(scope, "environment #{name}")
      if UNSET.equal?(prepend) && UNSET.equal?(append)
        body, = priority_value(value)
        valid = if name == "PATH"
          Array === body && body.all? { |dir| valid_environment_directory?(dir) }
        else
          String === body && !body.match?(/[\x00\r\n]/)
        end
        raise EvaluationError, "invalid environment value for #{name}" unless valid

        attribute = {value: value}
      else
        unless name == "PATH" && UNSET.equal?(value)
          raise EvaluationError, "environment #{name}: prepend and append require PATH without a replacement"
        end
        attribute = {}
        {prepend: prepend, append: append}.each do |kind, raw_entries|
          next if UNSET.equal?(raw_entries)

          entries = Array === raw_entries ? raw_entries : [raw_entries]
          valid = entries.all? do |entry|
            directory = Modifier === entry && ["first", "last"].include?(entry.kind) ? entry.value : entry
            valid_environment_directory?(directory) || (target_account && valid_home_fragment?(directory))
          end
          raise EvaluationError, "invalid PATH #{kind} directory" unless valid

          attribute[kind] = entries
        end
      end
      declare("env", [name], attribute.merge(scope: resolved_scope), nil, target_account)
    end

    def first(value)
      Modifier.new("first", value)
    end

    def last(value)
      Modifier.new("last", value)
    end

    def action(name, watch:, command:, timeout: 120, scope: nil)
      unless name.is_a?(String) && !name.empty? && !name.include?("\0")
        raise EvaluationError, "action name must be a nonempty string"
      end
      _resolved_scope, target_account = resolve_scope(scope, "action #{name.inspect}")
      paths = String === watch ? [watch] : watch
      unless paths.is_a?(Array) && !paths.empty?
        raise EvaluationError, "action watch must be a path string or nonempty array of paths"
      end
      paths.each do |path|
        validate_target_path(path, user: target_account)
        unless path.is_a?(String) && (path.start_with?("/") || path.start_with?("~/")) &&
            !path.split("/").include?("..")
          raise EvaluationError, "action watch requires absolute or home-relative paths without '..'"
        end
      end
      unless command.is_a?(Array) && !command.empty? && command.first.is_a?(String) &&
          !command.first.empty? && command.all? { |arg| arg.is_a?(String) && !arg.include?("\0") }
        raise EvaluationError, "action command must be a nonempty array of strings"
      end
      unless timeout.is_a?(Integer) && timeout.between?(1, (1 << 63) - 1)
        raise EvaluationError, "action timeout must be a positive number of seconds"
      end
      declare("action", [name], {watch: paths, command: command, timeout: timeout}, nil, target_account)
    end

    SYSTEMD_UNIT_TYPES = %w[service timer socket path target slice mount automount swap].freeze
    SYSTEM_ONLY_UNIT_TYPES = %w[mount automount swap].freeze
    SYSTEMD_UNIT_NAME = /\A(?:[A-Za-z0-9_.:@-]|\\x[0-9A-Fa-f]{2})+\.(?:#{SYSTEMD_UNIT_TYPES.join("|")})\z/

    def systemd(scope: nil, &block)
      proxy = SystemdScope.new(self, scope)
      if block
        proxy.instance_eval(&block)
        nil
      else
        raise EvaluationError, "systemd(scope: ...) requires a block" unless scope.nil?
        proxy
      end
    end

    def account(user, linger: UNSET, system: UNSET, uid: UNSET, primary_group: UNSET,
                home: UNSET, create_home: UNSET, move_home: UNSET, comment: UNSET,
                groups: UNSET, groups_mode: UNSET, remove_groups: UNSET,
                nologin: UNSET, password_hash: UNSET, locked: UNSET)
      user = validate_user(user)
      attributes = {}
      {
        linger: linger, system: system, uid: uid, primary_group: primary_group,
        home: home, create_home: create_home, move_home: move_home, comment: comment,
        groups: groups, groups_mode: groups_mode, remove_groups: remove_groups,
        nologin: nologin, locked: locked
      }.each do |key, raw|
        next if UNSET.equal?(raw)

        label = "account #{key}"
        if user == "root" && [:uid, :primary_group, :home, :system, :create_home, :move_home].include?(key)
          raise EvaluationError, "#{label} cannot be set for root"
        end

        value, priority = priority_value(raw)
        case key
        when :linger, :system, :create_home, :move_home, :nologin, :locked
          validate.bool(value, label)
        when :uid
          unless Integer === value && (1..4_294_967_294).cover?(value)
            raise EvaluationError, "#{label} must be an integer in 1..4294967294"
          end
        when :primary_group
          if Integer === value
            unless (1..4_294_967_294).cover?(value)
              raise EvaluationError, "#{label} GID must be in 1..4294967294"
            end
          else
            validate.unix_name(value, label)
          end
        when :home
          unless String === value && value.valid_encoding? && value.encoding.ascii_compatible? &&
              (value == "/" || value.match?(%r{\A(?:/[^/:[:space:][:cntrl:]]+)+\z})) &&
              (value.split("/") & [".", ".."]).empty?
            raise EvaluationError, "#{label} must be a canonical absolute path without whitespace, colons or control characters"
          end
        when :comment
          unless String === value && value.valid_encoding? &&
              (value.encoding == Encoding::UTF_8 || value.ascii_only?) && !value.match?(/[:[:cntrl:]]/)
            raise EvaluationError, "#{label} must be a UTF-8 string without colons or control characters"
          end
        when :groups_mode
          validate.enum(value, [:append, :exact], label)
          if value == :exact
            raise EvaluationError, "#{label} :exact cannot be set for root" if user == "root"
            raise EvaluationError, "account remove_groups cannot be used with groups_mode: :exact" unless UNSET.equal?(remove_groups)
          end
          value = value.to_s
        when :groups, :remove_groups
          value = validate.list(value, label, allow_single: true, allow_empty: key == :groups) do |name, entry|
            validate.unix_name(name, entry)
          end.sort
        end
        attributes[key] = priority == "normal" ? value : Modifier.new(priority, value)
      end

      added, = priority_value(attributes.fetch(:groups, []))
      removed, = priority_value(attributes.fetch(:remove_groups, []))
      if added.intersect?(removed)
        raise EvaluationError, "account groups and remove_groups must not overlap"
      end

      unless UNSET.equal?(password_hash)
        value, priority = priority_value(password_hash)
        fragments = value.dotm_parts if Secret === value
        unless (fragments in [{kind: "secret", item: {user: nil}}]) && [nil, "raw"].include?(fragments.first[:format])
          raise EvaluationError, "account password_hash must be a single system-level :raw secret"
        end
        body = {fragments: fragments, origin: {kind: "literal"}, priority: priority}
      end

      declare("ensure_user", [user], attributes, body)
    end

    def login_shell(path, on_withdrawal: nil)
      _, user = resolve_scope(:user, "login_shell")
      value, priority = priority_value(path)
      [value, on_withdrawal].compact.each do |shell|
        unless String === shell && shell.valid_encoding? &&
            shell.match?(%r{\A/(?:[^/:[:space:][:cntrl:]]+/)*[^/:[:space:][:cntrl:]]+\z}) &&
            (shell.split("/") & [".", ".."]).empty?
          raise EvaluationError, "login_shell requires an absolute executable path"
        end
      end
      if value.nil? && !on_withdrawal.nil?
        raise EvaluationError, "login_shell nil cannot specify on_withdrawal"
      end
      setting = value.nil? ? nil : {path: value, on_withdrawal: on_withdrawal}
      setting = Modifier.new(priority, setting) unless priority == "normal"
      declare("login_shell", [], {shell: setting}, nil, user)
    end

    def age_key(user: nil, key: UNSET, path: UNSET)
      validate_authorization_context
      if user.nil?
        @evaluation.authorize_host(key_declaration(key, path, "#{@entry.resources}/keys/host.pub"))
      else
        name = secret_component(user, "user")
        @evaluation.authorize_user(name, key_declaration(key, path, "#{@entry.resources}/keys/users/#{name}.pub"))
      end
    end

    def age_recipient(name, admin:, user: nil, key: UNSET, path: UNSET)
      validate_authorization_context
      admin = secret_component(admin, "administrator")
      item = secret_item(name, user)
      @evaluation.grant(item, key_declaration(key, path, "keys/admins/#{admin}.pub"))
    end

    def secret(name, scope: nil, format: :raw)
      _resolved_scope, target_account = resolve_scope(scope, "secret #{name.inspect}")
      unless [:raw, :json_string, :toml_string, :url_userinfo].include?(format)
        raise EvaluationError, "secret #{name.inspect}: format must be :raw, :json_string, :toml_string or :url_userinfo"
      end
      item = secret_item(name, target_account)
      part = {kind: "secret", item: item, source: source_location}
      part[:format] = format.to_s unless format == :raw
      Secret.new([part])
    end

    def concat(*values)
      result = TemplateOutput.new
      values.each { |value| result.append_expression(value) }
      if result.parts.any? { |part| Hash === part }
        Parts.new(result.parts)
      else
        result.parts.join
      end
    end

    # For dependencies the Ruby runtime cannot trace.
    def disable_cache!
      @evaluation.mark_non_reusable!
    end

    def file(path, source: UNSET, content: UNSET, mode: UNSET, owner: UNSET, group: UNSET, validate: UNSET)
      if !source.equal?(UNSET) && !content.equal?(UNSET)
        raise EvaluationError, "file accepts only one of source and content"
      end

      validate_target_path(path)
      attributes = {}
      attributes[:mode] = validate_mode_attribute(mode, "file mode") unless UNSET.equal?(mode)
      attributes[:owner] = validate_identity_attribute(owner, "file owner") unless UNSET.equal?(owner)
      attributes[:group] = validate_identity_attribute(group, "file group") unless UNSET.equal?(group)
      attributes[:validate] = validate_command_attribute(validate, "file validate") unless UNSET.equal?(validate)
      body = if !source.equal?(UNSET)
        resource, priority = priority_value(source)
        resource = @evaluation.resource_path(source_directory, resource)
        file_content(@evaluation.source_bytes(resource, builtin_resources: (@entry.resources if @entry.builtin)), {kind: "source", path: resource}, priority)
      elsif !content.equal?(UNSET)
        value, priority = priority_value(content)
        if nil.equal?(value)
          raise EvaluationError, 'file content cannot be nil. Omit content to inherit it or pass "" to write an empty file'
        end
        if OpaqueContent === value
          origin = SensitiveTemplate === value ? {kind: "template", path: value.dotm_path} : {kind: "literal"}
          fragments = value.dotm_parts.map do |part|
            if String === part
              {kind: "literal", bytes: [part].pack("m0")}
            elsif part[:item][:user].nil? || part[:item][:user] == target_user
              part
            else
              raise EvaluationError, "opaque secret content belongs to a different target user"
            end
          end
          {fragments: fragments, origin: origin, priority: priority}
        elsif value.is_a?(Template)
          file_content(value, {kind: "template", path: value.path}, priority)
        else
          file_content(value.to_s, {kind: "literal"}, priority)
        end
      end
      declare("file", [path], attributes, body)
    end

    def directory(path, source: UNSET, mode: UNSET, file_mode: UNSET, owner: UNSET, group: UNSET, exclude: UNSET, metadata: UNSET)
      validate_target_path(path)
      unless metadata.equal?(UNSET)
        raise EvaluationError, "legacy directory metadata #{metadata.inspect}; migrate permissions to Ruby and empty directories to .keep"
      end
      attributes = {}
      attributes[:mode] = validate_mode_attribute(mode, "directory mode") unless UNSET.equal?(mode)
      attributes[:owner] = validate_identity_attribute(owner, "directory owner") unless UNSET.equal?(owner)
      attributes[:group] = validate_identity_attribute(group, "directory group") unless UNSET.equal?(group)
      if source.equal?(UNSET)
        raise EvaluationError, "directory file_mode requires source" unless file_mode.equal?(UNSET)
        raise EvaluationError, "directory exclude requires source" unless exclude.equal?(UNSET)
        return declare("directory", [path], attributes)
      end
      unless file_mode.equal?(UNSET)
        attributes[:file_mode] = validate_mode_attribute(file_mode, "directory file_mode")
      end
      resource, priority = priority_value(source)
      resource = @evaluation.resource_path(source_directory, resource)
      unless exclude.equal?(UNSET)
        exclude = [exclude] if String === exclude
        unless Array === exclude && exclude.all? { |pattern| String === pattern }
          raise EvaluationError, "directory exclude must be a string or an array of strings"
        end
        attributes[:exclude] = exclude
      end
      declare("directory_tree", [path, resource, priority, @entry.builtin], attributes)
    end

    def symlink(path, to:, owner: UNSET, group: UNSET, validate: UNSET)
      validate_target_path(path)
      target_value, = priority_value(to)
      unless String === target_value && !target_value.empty? && !target_value.include?("\0")
        raise EvaluationError, "symlink to must be a nonempty path string"
      end
      attributes = {to: to}
      attributes[:owner] = validate_identity_attribute(owner, "symlink owner") unless UNSET.equal?(owner)
      attributes[:group] = validate_identity_attribute(group, "symlink group") unless UNSET.equal?(group)
      attributes[:validate] = validate_command_attribute(validate, "symlink validate") unless UNSET.equal?(validate)
      declare("symlink", [path], attributes)
    end

    def resource_text(name)
      path = @evaluation.resource_path(source_directory, name)
      bytes = @evaluation.read(path, builtin_resources: (@entry.resources if @entry.builtin))
      text = bytes.dup.force_encoding(Encoding::UTF_8)
      raise EvaluationError, "resource_text requires valid UTF-8: #{path}" unless text.valid_encoding?

      text
    end

    def template(name, **locals)
      path = @evaluation.resource_path(source_directory, name)
      erb = TemplateERB.new(@evaluation.read(path, builtin_resources: (@entry.resources if @entry.builtin)).dup.force_encoding(Encoding::UTF_8))
      erb.filename = path
      context = TemplateContext.new(self, locals)
      template_binding = ::Kernel.instance_method(:instance_variable_get).bind_call(context, :@template_binding)
      output = erb.result(template_binding).parts
      if output.any? { |part| Hash === part }
        SensitiveTemplate.new(path, output)
      else
        Template.new(path, output.join)
      end
    end

    def default(value)
      Modifier.new("default", value)
    end

    def force(value)
      Modifier.new("force", value)
    end

    private

    def require_host_ports!
      unless @feature_calls.empty? && !@module_origin
        raise EvaluationError, "port overrides are only available in host entries and ports.rb"
      end
    end

    def resolve_scope(scope, label)
      resolved = scope.nil? ? (target_user ? :user : :system) : scope
      unless resolved == :system || (resolved == :user && target_user)
        raise EvaluationError, "#{label} requires :system or :user with a target account"
      end
      [resolved, resolved == :user ? target_user : nil]
    end

    def flatten_nonempty_strings(values, label)
      list = values.flatten
      if list.empty? || !list.all? { |item| String === item && !item.empty? && !item.include?("\0") }
        raise EvaluationError, "#{label} requires one or more nonempty strings"
      end
      list
    end

    def validate_mode_attribute(value, label)
      mode, = priority_value(value)
      unless Integer === mode && (0..0o7777).cover?(mode)
        raise EvaluationError, "#{label} must be an integer between 0 and 0o7777"
      end
      value
    end

    def validate_identity_attribute(value, label)
      identity, = priority_value(value)
      valid = (String === identity && !identity.empty? && !identity.include?("\0")) ||
        (Integer === identity && identity.between?(0, 0xffff_fffe))
      unless valid
        raise EvaluationError, "#{label} must be a nonempty string or nonnegative integer below 4294967295"
      end
      value
    end

    def validate_command_attribute(value, label)
      command, = priority_value(value)
      return value if nil.equal?(command)

      unless Array === command && !command.empty? &&
          command.all? { |item| String === item && !item.include?("\0") } &&
          command.first.start_with?("/") && !command.first.match?(/[[:cntrl:]]/) &&
          command.include?("%s")
        raise EvaluationError, "#{label} must be nil or a nonempty command array starting with an absolute path and containing \"%s\""
      end
      value
    end

    def declare_systemd_service(name, scope: nil, enabled: UNSET, &block)
      declare_unit_file("service", name, nil, scope, block)
      declare_unit_enablement(name, enabled, scope) unless UNSET.equal?(enabled)
      name.dup
    end

    def declare_systemd_timer(name, scope: nil, enabled: UNSET, &block)
      declare_unit_file("timer", name, nil, scope, block)
      declare_unit_enablement(name, enabled, scope) unless UNSET.equal?(enabled)
      name.dup
    end

    def declare_systemd_mount(where, scope: nil, enabled: UNSET, &block)
      unless scope.nil? || scope == :system
        raise EvaluationError, "systemd.mount requires scope: :system"
      end
      raise EvaluationError, "systemd.mount definition requires a block" unless block

      unit_name = mount_unit_name(where, "mount")
      if scope.nil? && @user_override
        STDERR.puts "warning: #{@evaluation.format_location(source_location)}: systemd.mount #{where.inspect} is system-only; ignoring for_user #{@user_override.inspect} and using scope :system"
      end
      definition = MountDefinition.new(self, where)
      definition.instance_eval(&block)
      body = file_content(definition.render, {kind: "literal"}, "normal")
      declare("systemd_unit_file", [unit_name], {scope: "system"}, body, nil)
      declare_unit_enablement(unit_name, enabled, :system) unless UNSET.equal?(enabled)
      unit_name
    end

    def declare_systemd_automount(where, scope: nil, enabled: UNSET, &block)
      unless scope.nil? || scope == :system
        raise EvaluationError, "systemd.automount requires scope: :system"
      end
      raise EvaluationError, "systemd.automount definition requires a block" unless block

      unit_name = mount_unit_name(where, "automount")
      if scope.nil? && @user_override
        STDERR.puts "warning: #{@evaluation.format_location(source_location)}: systemd.automount #{where.inspect} is system-only; ignoring for_user #{@user_override.inspect} and using scope :system"
      end
      definition = AutomountDefinition.new(self, where)
      definition.instance_eval(&block)
      body = file_content(definition.render, {kind: "literal"}, "normal")
      declare("systemd_unit_file", [unit_name], {scope: "system"}, body, nil)
      declare_unit_enablement(unit_name, enabled, :system) unless UNSET.equal?(enabled)
      unit_name
    end

    def declare_systemd_tmpfiles(name, scope: nil, &block)
      unless String === name && name.bytesize <= 255 &&
          name.match?(/\A[A-Za-z0-9_-][A-Za-z0-9_.-]*\.conf\z/)
        raise EvaluationError, "invalid tmpfiles name: expected a .conf filename"
      end
      resolved_scope, target_account = resolve_scope(scope, "systemd.tmpfiles")
      raise EvaluationError, "systemd.tmpfiles definition requires a block" unless block

      definition = TmpfilesDefinition.new(self)
      definition.instance_eval(&block)
      body = file_content(definition.render, {kind: "literal"}, "normal")
      declare("systemd_tmpfiles", [name], {scope: resolved_scope.to_s}, body, target_account)
      name.dup
    end

    def declare_systemd_dropin(name, fragment, scope: nil, &block)
      unless String === fragment && fragment.bytesize <= 255 &&
          fragment.match?(/\A[A-Za-z0-9_-][A-Za-z0-9_.-]*\.conf\z/)
        raise EvaluationError, "invalid drop-in name: expected a .conf filename"
      end
      suffix = systemd_unit_suffix(name, max_bytes: 253)
      raise EvaluationError, "invalid systemd unit name for drop-in" unless suffix

      declare_unit_file(suffix, name, fragment, scope, block)
      name.dup
    end

    def declare_systemd_enablement_list(names, enabled, scope: nil, priority: nil, refuse_if_active: nil)
      label = enabled ? "systemd.enable" : "systemd.disable"
      units = names.flatten
      raise EvaluationError, "#{label} requires one or more systemd unit names" if units.empty?

      priority_name = case priority
      when nil then "normal"
      when :default then "default"
      when :force then "force"
      else
        raise EvaluationError, "#{label}: invalid priority #{priority.inspect}; expected :default or :force"
      end

      guards = unless refuse_if_active.nil?
        validate.list(refuse_if_active, "refuse_if_active") do |name, entry|
          unless systemd_unit_suffix(name) == "service" && !name.end_with?("@.service")
            raise EvaluationError, "#{entry} must be a concrete .service name"
          end
          name
        end
      end
      wrapped = wrap_priority(enabled, priority_name)
      units.each do |unit_name|
        if Modifier === unit_name
          raise EvaluationError, "#{label}: use priority: :default or priority: :force instead of wrapping the unit name"
        end
        declare_unit_enablement(unit_name, wrapped, scope, refuse_if_active: guards)
      end
      nil
    end

    def declare_systemd_env(name, values, scope: nil)
      unless systemd_unit_suffix(name, max_bytes: 253) == "service" && Hash === values
        raise EvaluationError, "systemd.env requires a .service name and a hash of variables"
      end
      resolved_scope, target_account = resolve_systemd_scope("service", scope, "systemd.env")
      values.each do |key, raw|
        value, = priority_value(raw)
        valid = String === key && /\A[A-Za-z_][A-Za-z0-9_]*\z/.match?(key)
        valid &&= if key == "PATH"
          Array === value && value.all? { |path| valid_environment_directory?(path) }
        else
          String === value && !value.match?(/[\x00\r\n]/)
        end
        raise EvaluationError, "invalid systemd environment value for #{key.inspect} in #{name}" unless valid
      end
      declare("systemd_unit", [name], {scope: resolved_scope.to_s, environment: values}, nil, target_account)
    end

    def module_param(name, required, default, merge, values)
      raise EvaluationError, "module param requires a symbol" unless Symbol === name
      raise EvaluationError, "duplicate module parameter #{name.inspect}" if params.key?(name)
      unless merge.nil? || merge == :by_key || merge == :set
        raise EvaluationError, "module parameter #{name.inspect}: merge must be :by_key or :set"
      end
      if merge == :by_key && !default.equal?(UNSET) &&
          !(Hash === default && default.keys.all? { |key| String === key || Symbol === key })
        raise EvaluationError, "module parameter #{name.inspect}: default must be a map with string or symbol keys"
      end

      if merge == :set && !default.equal?(UNSET)
        default = @evaluation.modules.canonical_set(default, name.inspect)
      end
      value = @evaluation.modules.parameter(@module_origin, @module_calls, name, merge, source_location, UNSET)
      provided = !value.equal?(UNSET)
      resolved = if provided
        value
      elsif !default.equal?(UNSET)
        default
      elsif required
        sites = @module_calls.map { |call| "#{call.site[:path]}:#{call.site[:line]}" }.uniq
        raise EvaluationError, "module #{@module_origin[:name].inspect}: missing required parameter #{name.inspect} (called at #{sites.join(', ')})"
      end
      store_param(name, resolved, provided, values)
    end

    def store_param(name, value, provided, allowed)
      validate.enum(value, allowed, "parameter #{name.inspect}") unless allowed.equal?(UNSET)
      @provided_params[name] = provided
      params[name] = value
    end

    def snapshot_parameter(value, ancestors = [])
      case value
      when String then value.dup
      when Symbol, Numeric, NilClass, TrueClass, FalseClass then value
      when Array, Hash
        if ancestors.include?(value.__id__)
          raise EvaluationError, "module parameters cannot contain circular values"
        end

        nested = ancestors + [value.__id__]
        if Array === value
          value.map { |item| snapshot_parameter(item, nested) }
        else
          pairs = value.map { |key, item| [snapshot_parameter(key, nested), snapshot_parameter(item, nested)] }
          pairs.sort_by { |key, _| [key.class.name, key.inspect] }.to_h
        end
      else
        raise EvaluationError, "module parameters require ordinary Ruby values (strings, symbols, numbers, booleans, arrays, maps or nil)"
      end
    end

    def mount_unit_name(where, suffix)
      unless String === where && where.valid_encoding? && where.start_with?("/") &&
          !where.match?(/[\x00-\x1f\x7f]/) && !where.rstrip.end_with?("\\") && where == where.rstrip
        raise EvaluationError, "invalid mount path: expected an absolute path"
      end
      if where != "/"
        parts = where.split("/", -1)[1..]
        if where.end_with?("/") || where.include?("//") || parts.any? { |part| part == "." || part == ".." }
          raise EvaluationError, "invalid mount path: expected a canonical absolute path without '.', '..' or trailing '/'"
        end
      end

      escaped = if where == "/"
        "-"
      else
        stripped = where.delete_prefix("/")
        bytes = stripped.bytes
        bytes.each_with_index.map do |byte, index|
          if byte == 47 # '/'
            "-"
          elsif index == 0 && byte == 46 # leading '.'
            "\\x2e"
          elsif (48..57).cover?(byte) || (65..90).cover?(byte) || (97..122).cover?(byte) ||
              byte == 58 || byte == 95 || byte == 46 # 0-9 A-Z a-z : _ .
            byte.chr
          else
            format("\\x%02x", byte)
          end
        end.join
      end
      unit_name = "#{escaped}.#{suffix}"
      if unit_name.bytesize > 255
        raise EvaluationError, "escaped mount unit name exceeds 255 bytes"
      end
      unit_name
    end

    def systemd_unit_suffix(name, max_bytes: 255)
      return nil unless String === name && name.bytesize <= max_bytes &&
          SYSTEMD_UNIT_NAME.match?(name) &&
          !name.start_with?(".", "@") && name.count("@") <= 1

      name.rpartition(".").last
    end

    def resolve_systemd_scope(suffix, scope, label, unit: nil)
      if SYSTEM_ONLY_UNIT_TYPES.include?(suffix)
        if scope.nil?
          if @user_override
            target = unit ? " #{unit.inspect}" : ""
            STDERR.puts "warning: #{@evaluation.format_location(source_location)}: #{label}#{target} is system-only; ignoring for_user #{@user_override.inspect} and using scope :system"
          end
          return [:system, nil]
        end
        unless scope == :system
          raise EvaluationError, "#{label}: systemd .#{suffix} units require scope: :system"
        end
        return [:system, nil]
      end
      resolved = scope.nil? ? (target_user ? :user : :system) : scope
      unless resolved == :system || (resolved == :user && target_user)
        raise EvaluationError, "#{label} requires a target user for :user scope or :system scope"
      end
      [resolved, resolved == :user ? target_user : nil]
    end

    def wrap_priority(value, priority)
      priority == "normal" ? value : Modifier.new(priority, value)
    end

    def declare_unit_enablement(name, enabled_value, scope, refuse_if_active: nil)
      suffix = systemd_unit_suffix(name)
      unless suffix
        raise EvaluationError, "expected a valid systemd unit name"
      end
      boolean, = priority_value(enabled_value)
      unless boolean.equal?(true) || boolean.equal?(false)
        raise EvaluationError, "systemd enabled state must be true or false"
      end
      resolved_scope, target_account = resolve_systemd_scope(
        suffix, scope, boolean ? "systemd.enable" : "systemd.disable", unit: name
      )
      attributes = {scope: resolved_scope.to_s, enabled: enabled_value, running: enabled_value}
      if refuse_if_active
        unless resolved_scope == :system && suffix == "service" && !name.end_with?("@.service")
          raise EvaluationError, "refuse_if_active requires a concrete .service with scope: :system"
        end
        if refuse_if_active.include?(name)
          raise EvaluationError, "refuse_if_active cannot include the service being enabled (#{name})"
        end
        attributes[:refuse_if_active] = refuse_if_active
      end
      declare("systemd_unit", [name], attributes, nil, target_account)
    end

    def declare_unit_file(expected_suffix, name, fragment, scope, block)
      suffix = systemd_unit_suffix(name, max_bytes: fragment ? 253 : 255)
      unless suffix == expected_suffix
        raise EvaluationError, "invalid #{expected_suffix} name: expected a .#{expected_suffix} unit name"
      end
      label = fragment ? "systemd.dropin" : "systemd.#{expected_suffix}"
      resolved_scope, target_account = resolve_systemd_scope(suffix, scope, label, unit: name)
      raise EvaluationError, "#{label} definition requires a block" unless block

      definition = case suffix
      when "service" then ServiceDefinition.new(self, !fragment.nil?, scope: resolved_scope)
      when "timer" then TimerDefinition.new(self, !fragment.nil?)
      else GenericDropinDefinition.new(self, suffix)
      end
      definition.instance_eval(&block)
      body = file_content(definition.render, {kind: "literal"}, "normal")
      kind = suffix == "service" ? "systemd_service" : "systemd_unit_file"
      declare(kind, [name, fragment].compact, {scope: resolved_scope.to_s}, body, target_account)
      if suffix == "service" && !fragment && !definition.env_entries.empty?
        declare_systemd_env(name, definition.env_entries, scope: resolved_scope)
      end
    end

    def validate_authorization_context
      unless @feature_calls.empty? && !@module_origin
        raise EvaluationError, "secret authorizations belong to the host entry"
      end
    end

    def key_declaration(value, path, default_path)
      if !UNSET.equal?(value) && !UNSET.equal?(path)
        raise EvaluationError, "specify a public age key or its path"
      end
      source = source_location
      unless UNSET.equal?(value)
        raise EvaluationError, "age public key must be a string" unless String === value
        return {value: value.dup, source: source}
      end
      path = default_path if UNSET.equal?(path)
      unless String === path
        raise EvaluationError, "age public key path must be a workspace-relative string"
      end
      {path: path.dup, source: source}
    end

    def secret_component(value, label)
      validate.secret_name(value, label).dup.freeze
    end

    def secret_item(name, user)
      {name: secret_component(name, "name"), user: user.nil? ? nil : secret_component(user, "user")}
    end

    def evaluate_file(path)
      code = @evaluation.read(path, builtin_resources: (@entry.resources if @entry.builtin)).dup.force_encoding(Encoding::UTF_8)
      instance_eval(code, path, 1)
    end

    def validate_user(user)
      unless user.is_a?(String) && !user.empty? && !user.include?("\0")
        raise EvaluationError, "target user must be a nonempty string"
      end
      user.dup.freeze
    end

    def validate_target_path(path, user: target_user)
      value, = priority_value(path)
      unless String === value && !value.empty? && !value.include?("\0")
        raise EvaluationError, "target path must be a nonempty path string"
      end
      unless (value == "~" || value.start_with?("/", "~/")) && !value.split("/").include?("..")
        raise EvaluationError, "target path must be absolute or home-relative without '..'"
      end
      if value.start_with?("~") && user.nil?
        raise EvaluationError, "target path #{value.inspect} requires a target user"
      end
    end

    def valid_home_fragment?(value)
      String === value && value.start_with?("~/") && !value.match?(/[:\x00\r\n]/) &&
        value.split("/", -1).none? { |part| ["", ".", ".."].include?(part) }
    end

    def valid_environment_directory?(value)
      String === value && value.start_with?("/") && !value.match?(/[:\x00\r\n]/)
    end

    def priority_value(value)
      return [value, "normal"] unless Modifier === value

      unless ["default", "force"].include?(value.kind) && !(Modifier === value.value)
        raise EvaluationError, "expected one default or force priority"
      end
      [value.value, value.kind]
    end

    def file_content(bytes, origin, priority)
      {bytes: [bytes].pack("m0"), origin: origin, priority: priority}
    end

    def source_location
      @evaluation.source_location(builtin_resources: (@entry.resources if @entry.builtin))
    end

    def source_directory
      path = source_location[:path]
      return @entry.resources if path == @entry.path
      if @entry.builtin
        return @entry.resources unless path.end_with?(".rb")
        return File.dirname(path)
      end

      return @entry.resources unless path.end_with?(".rb") && !path.start_with?("/")
      return path.delete_suffix(".rb") if %r{\A(?:hosts|features|modules)/[^/]+\.rb\z}.match?(path)

      File.dirname(path)
    end

    def declare(kind, arguments, attributes = {}, content = nil, target_account = target_user)
      @evaluation.declare({
        kind: kind,
        arguments: encode(arguments),
        attributes: encode(attributes),
        target_user: target_account,
        source: source_location,
        feature_calls: @feature_calls,
        module_origin: @module_origin,
        content: content
      })
    end

    def encode(value)
      case value
      when OpaqueContent then raise EvaluationError, "opaque secret content belongs in ERB, content: or concat"
      when Modifier then {"$dotm" => value.kind, "value" => encode(value.value)}
      when Array then value.map { |item| encode(item) }
      when Hash then value.transform_values { |item| encode(item) }
      when String then value.dup
      else value
      end
    end
  end
end

begin
  require "digest/sha2"
  evaluation = Dotm::Evaluation.new(*ARGV)
  protocol.puts JSON.generate(status: "success", evaluation: evaluation.run)
rescue StandardError, ScriptError => error
  locations = error.backtrace_locations.to_a
    .reject { |frame| frame.path == __FILE__ || frame.path.start_with?("<internal:") }
    .map { |frame| "#{frame.path}:#{frame.lineno}" }
    .uniq
  diagnostic = ([error.message] + locations.map { |location| "  at #{location}" }).join("\n")
  protocol.puts JSON.generate(status: "error", diagnostic: evaluation ? evaluation.logical_message(diagnostic) : diagnostic)
  exit 2
end
