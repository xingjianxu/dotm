module Dotm
  module SecretPath
    module_function

    def valid_reference?(value)
      return false unless String === value && value.valid_encoding? &&
        (value.ascii_only? || value.encoding == Encoding::UTF_8)

      path = value.delete_prefix("@/")
      !path.start_with?("/") && path.end_with?(".age") && !path.match?(/[\0\r\n]/)
    end

    def resolve(reference, source: nil)
      return unless valid_reference?(reference)

      if reference.start_with?("@/")
        parts = []
        path = reference.delete_prefix("@/")
      else
        return if source.nil? || source.start_with?("/")

        parts = source.split("/")[0...-1]
        path = reference
      end

      path.split("/").each do |part|
        case part
        when "", "."
          next
        when ".."
          return if parts.empty?

          parts.pop
        else
          parts << part
        end
      end
      return if parts.first == ".current" ||
        parts.any? { |part| [".git", ".dotm-secrets-transaction"].include?(part) ||
        part.start_with?(".dotm-secrets-stage-", ".dotm-pull-") }

      parts.join("/")
    end

    def sources(value)
      return [] unless String === value

      original, locations = value.instance_variable_get(:@dotm_secret_sources)
      original && original.eql?(value) && original.encoding == value.encoding ? locations : []
    end

    def path_string?(value)
      String === value && value.encoding.ascii_compatible? && value.end_with?(".age")
    end

    def needs_source?(value)
      path_string?(value) && sources(value).empty?
    end

    def copy(value, site)
      needs_source?(value) ? with_sources(value, [site]) : value.dup
    end

    def with_sources(value, locations)
      copy = value.dup
      copy.instance_variable_set(:@dotm_secret_sources, [String.new(value).freeze, locations.freeze].freeze)
      copy
    end

    def unique(values)
      values.group_by(&:itself).values.map do |equal|
        equal.reduce { |combined, value| combine_sources(combined, value) }
      end
    end

    # Keep provenance when ordinary parameter equality coalesces identical values.
    def combine_sources(value, other)
      case value
      when String
        existing = sources(value)
        combined = existing | sources(other)
        return value if combined == existing

        copy = with_sources(value, combined)
        value.frozen? ? copy.freeze : copy
      when Array
        return value if value.equal?(other) || !(Array === other)

        copy = value.each_with_index.map { |item, index| combine_sources(item, other[index]) }
        return value if copy.each_with_index.all? { |item, index| item.equal?(value[index]) }

        value.frozen? ? copy.freeze : copy
      when Hash
        return value if value.equal?(other) || !(Hash === other)

        other_keys = other.keys.to_h { |key| [key, key] }
        changed = false
        pairs = value.map do |key, item|
          new_key = combine_sources(key, other_keys.fetch(key))
          new_item = combine_sources(item, other.fetch(key))
          changed ||= !new_key.equal?(key) || !new_item.equal?(item)
          [new_key, new_item]
        end
        return value unless changed

        copy = pairs.to_h
        value.frozen? ? copy.freeze : copy
      else
        value
      end
    end

    def resolve_at(reference, site)
      locations = sources(reference)
      locations = [site] if locations.empty?
      locations = locations.sort_by { |location| [location[:path], location[:line]] }
      unless valid_reference?(reference)
        path = path_string?(reference) ? " #{reference.inspect}" : ""
        raise EvaluationError, "#{describe(locations.first)}: invalid secret path#{path}; expected a relative .age path"
      end

      resolved = locations.map do |location|
        origin = reference.start_with?("@/") ? location : workspace_origin(reference, location)
        relative = resolve(reference, source: origin&.fetch(:path))
        unless relative
          raise EvaluationError, "#{describe(origin || location)}: secret #{reference.inspect} must resolve to a usable path inside the workspace"
        end
        [relative, origin]
      end
      if resolved.map(&:first).uniq.size > 1
        details = resolved.map { |relative, origin| "#{describe(origin)} (#{relative.inspect})" }.uniq
        raise EvaluationError, "ambiguous secret #{reference.inspect}: #{details.join(', ')}"
      end
      resolved.first
    end

    def workspace_origin(reference, site)
      return site unless site[:builtin]

      callers = site.fetch(:workspace_callers, [])
      if callers.empty?
        raise EvaluationError, "#{describe(site)}: secret #{reference.inspect} has no workspace caller to resolve its relative path"
      end

      directories = callers.map { |caller| caller[:path].split("/")[0...-1] }.uniq
      if directories.size > 1
        raise EvaluationError, "#{describe(site)}: ambiguous secret #{reference.inspect}: workspace callers at #{callers.map { |caller| describe(caller) }.uniq.sort.join(', ')}"
      end
      callers.min_by { |caller| [caller[:path], caller[:line]] }
    end

    def describe(site)
      "#{site[:path]}:#{site[:line]}"
    end
  end
end
