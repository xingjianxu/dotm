require "erb"
require_relative "../../src/build/content"
require_relative "../../src/build/modules"
require_relative "../../src/build/arch"
require_relative "../../src/build/resolution"

class RegistryFixture
  attr_reader :calls

  def initialize(explicit)
    @explicit = explicit
    @calls = []
  end

  def direct?(id, user) = !user && @explicit.include?(id)
  def add(id, user, call) = @calls << [id, user, call]
end

Provider = Dotm::Arch::Provider
def resolve(providers, explicit: [], options: {}, require_both: false)
  modules = RegistryFixture.new(explicit)
  plan = Dotm::Resolution.new(modules, providers: providers)
  keys = require_both ? [:dns, :dhcp] : [:dns]
  keys.each_with_index do |key, index|
    plan.generate(key, name: :home, arguments: options, sites: [{path: "hosts/lab.rb", line: index + 2}])
  end
  plan.compile!
  raise "invalid generated call" unless modules.calls.all? { |_, _, call| call.generated && !call.host? }
  plan.report
end

def refuses(expected, &block)
  block.call
  raise "unexpectedly accepted #{expected}"
rescue Dotm::EvaluationError => error
  raise unless error.message.include?(expected) && error.message.include?("hosts/lab.rb:")
end

one = Provider.new("one", [:key])
two = Provider.new("two", [])
refuses("ambiguous") { resolve({dns: [one, two]}) }
refuses("no compatible") { resolve({}) }
refuses("no compatible") { resolve({dns: [one, two]}, explicit: ["two"], options: {key: true}) }
refuses("dependency cycle") do
  resolve({dns: [Provider.new("one", [], dependencies: [:dhcp])],
    dhcp: [Provider.new("two", [], dependencies: [:dns])]})
end
refuses("exclusive") do
  resolve({dns: [Provider.new("one", [], exclusive: :port)],
    dhcp: [Provider.new("two", [], exclusive: :port)]}, require_both: true)
end

chosen = resolve({dns: [one, two]}, explicit: ["two"])[:selections].first
raise "explicit choice ignored" unless chosen.values_at(:implementation, :reason) == ["two", "explicit"]
report = resolve({dns: [Provider.new("one", [], dependencies: [:dhcp])], dhcp: [two]})
raise "dependency not recorded" unless report[:selections].map { |item| item[:reason] } == %w[dependency default]
