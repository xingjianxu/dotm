module Dotm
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

    def initialize(evaluation, &secret_references)
      @evaluation = evaluation
      @secret_references = secret_references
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
      SecretPath.sources(value, references: @secret_references&.call)
      unless SecretPath.valid_reference?(value)
        raise EvaluationError, "invalid secret #{label}; expected a relative .age path"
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
      uniq ? SecretPath.unique(items, references: @secret_references&.call) : items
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
      Dotm.string_keyed_entries(hash, label, case_insensitive: case_insensitive, references: @secret_references&.call)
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

      JsonContent.normalize(value, label, references: @secret_references&.call).reject { |_key, item| item.nil? }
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
end
