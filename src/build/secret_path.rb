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
  end
end
