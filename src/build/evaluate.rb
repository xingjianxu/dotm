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
