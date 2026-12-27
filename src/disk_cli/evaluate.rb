require "json"
require "ripper"
require "digest/sha2"

# Configuration and its subprocesses can write to stdout without disturbing
# the layout protocol.
protocol = STDOUT.dup
STDOUT.reopen(STDERR)
begin
  if (RUBY_VERSION.split(".").first(2).map(&:to_i) <=> [3, 2]) < 0
    raise DotmDisk::Invalid, "requires system Ruby 3.2 or newer; found #{RUBY_VERSION}"
  end

  host, host_path, independent_path, mode = ARGV
  files = DotmDisk::Files.new
  logical, source = files.read(host_path)
  independent_path = nil if independent_path.empty?
  dsl_version = DotmDsl.version(source, logical)
  layout, disks = DotmDisk.declared_layout(host, files, logical, source, independent_path, dsl_version: dsl_version)
  unless layout
    raise DotmDisk::Invalid, "no disk declaration; use a top-level disks block in #{logical} or hosts/#{host}/disks.rb"
  end
  response = {status: "success", layout: layout, disks: disks}
  if mode == "install"
    install = DotmInstall::Declarations.new(files, host, dsl_version: dsl_version)
    if (block = DotmDisk::Inline.find(source, logical, "install"))
      files.evaluate(install, host_path, line: block[0], code: block[1])
    end
    response[:install] = install.options
    location = disks.fetch(:source)
    response[:layout_source] = independent_path || "#{location[:path]}:#{location[:line]}"
  end
  response[:read_files] = files.read_files
  protocol.puts JSON.generate(response)
rescue StandardError, ScriptError => error
  locations = error.backtrace_locations.to_a.filter_map do |frame|
    "#{frame.path}:#{frame.lineno}" if frame.path != __FILE__ && !frame.path.start_with?("<internal:")
  end.uniq
  diagnostic = ([error.message] + locations.map { |location| "  at #{location}" }).join("\n")
  protocol.puts JSON.generate(status: "error", diagnostic: diagnostic)
  exit 2
end
