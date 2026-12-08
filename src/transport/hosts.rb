protocol = STDOUT.dup
STDOUT.reopen(STDERR)
require "json"

class HostAddresses
  attr_reader :addresses

  def initialize
    @addresses = {}
  end

  def host(name, ip: nil)
    raise ArgumentError, "expected a non-empty host name" unless name.is_a?(String) && !name.empty?
    raise ArgumentError, "expected an IP address for #{name.inspect}" unless ip.nil? || ip.is_a?(String)
    raise ArgumentError, "duplicate SSH address entry for #{name.inspect}" if @addresses.key?(name)

    @addresses[name] = ip
  end
end

begin
  table = HostAddresses.new
  path = "hosts.rb"
  table.instance_eval(File.read(path), path, 1)
  protocol.puts JSON.generate(table.addresses)
rescue StandardError, ScriptError => error
  location = error.backtrace_locations.find { |frame| frame.path == "hosts.rb" }
  warn "#{location || 'hosts.rb'}: #{error.message}"
  exit 2
end
