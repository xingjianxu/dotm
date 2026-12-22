# encoding: UTF-8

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
