module Dotm
  module SecretPath
    # Borrowed parameters keep ordinary Ruby identity and mutability.
    class References
      Observation = Struct.new(:original, :locations)

      def initialize(observations = {}.compare_by_identity)
        @observations = observations
      end

      def fork(value, site, inherit: false)
        child = References.new(inherit ? @observations.dup : {}.compare_by_identity)
        [child, child.capture(value, site, from: self)]
      end

      def capture(value, site, from: self)
        parents = {}.compare_by_identity
        parents[value] = []
        copies = {}.compare_by_identity
        pending = [value]
        pending.each do |item|
          case item
          when String
            observed = from.observation(item)
            if observed
              @observations[item] = observed
            else
              locations = SecretPath.sources(item)
              if locations.empty? && SecretPath.path_string?(item) && item.frozen?
                # Frozen literals and Ruby Hash keys can be interned across files.
                # A private copy keeps a caller's path distinct from a local literal.
                copies[item] = SecretPath.with_sources(item, [site]).freeze
              elsif locations.include?(nil) || (locations.empty? && SecretPath.path_string?(item))
                bound = SecretPath.bind(locations, site).freeze
                @observations[item] = Observation.new(String.new(item).freeze, bound)
              end
            end
          when Array, Hash
            children = Array === item ? item : item.keys + item.values
            children.each do |child|
              next unless String === child || Array === child || Hash === child

              unless parents.key?(child)
                pending << child
                parents[child] = []
              end
              parents[child] << item
            end
          end
        end
        return value if copies.empty?

        # Copy only containers that reach isolated strings, including through
        # cycles. Every occurrence of a key and a separate argument shares a copy.
        affected = copies.keys
        affected.each do |item|
          parents.fetch(item).each do |parent|
            next if copies.key?(parent)

            copies[parent] = nil
            affected << parent
          end
        end
        replace_isolated(value, copies)
      end

      def observation(value)
        record = @observations[value]
        return unless record&.locations

        # Share the invalidation across all scopes that forwarded this object.
        unless SecretPath.same_text?(record.original, value)
          record.locations = nil
          SecretPath.sources(value)
        end
        record if record.locations
      end

      private

      def replace_isolated(value, copies)
        return value unless copies.key?(value)
        return copies[value] if copies[value]

        copy = copies[value] = value.dup
        if Array === value
          copy.map! { |item| replace_isolated(item, copies) }
        else
          copy.clear
          value.each_pair do |key, entry|
            copy[replace_isolated(key, copies)] = replace_isolated(entry, copies)
          end
        end
        value.frozen? ? copy.freeze : copy
      end
    end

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

    def same_text?(original, value)
      original.eql?(value) && original.encoding == value.encoding
    end

    def sources(value, references: nil)
      return [] unless String === value

      borrowed = references&.observation(value)
      return borrowed.locations if borrowed

      owner, original, locations = value.instance_variable_get(:@dotm_secret_sources)
      return [] unless original
      # Ruby may copy instance variables with String#dup. Only an explicit
      # DSL transfer may associate that newly created string with these sites.
      return locations if owner.equal?(value) && same_text?(original, value)

      value.remove_instance_variable(:@dotm_secret_sources) unless value.frozen?
      []
    end

    def path_string?(value)
      String === value && value.encoding.ascii_compatible? && value.end_with?(".age")
    end

    def copy(value, site, references: nil)
      locations = sources(value, references: references)
      return value.dup if locations.empty? && !path_string?(value)

      with_sources(value, bind(locations, site))
    end

    def bind(locations, site)
      locations.empty? ? [site] : locations.map { |location| location || site }.uniq
    end

    def with_sources(value, locations)
      copy = value.dup
      copy.instance_variable_set(:@dotm_secret_sources, [copy, String.new(value).freeze, locations.freeze].freeze)
      copy
    end

    def unique(values, references: nil)
      unique = values.uniq
      # validate.list accepts arbitrary Ruby values. Keep Array#uniq's first
      # element and only merge the sources of coalesced path strings.
      paths = {}
      values.each do |value|
        locations = sources(value, references: references)
        next if unique.size == values.size || (locations.empty? && !path_string?(value))

        # Keep an unsourced occurrence for resolution at its next DSL boundary.
        paths[value] = (paths[value] || []) | (locations.empty? ? [nil] : locations)
      end
      unique.map! do |value|
        next value unless String === value && paths.key?(value)

        locations = paths.fetch(value)
        next value if locations == [nil] || locations == sources(value, references: references)

        copy = with_sources(value, locations)
        value.frozen? ? copy.freeze : copy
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

    def resolve_at(reference, site, references: nil)
      locations = bind(sources(reference, references: references), site)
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
