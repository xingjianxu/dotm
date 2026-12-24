# Run from the repository root with the dotm executable as the only argument.
require "json"
require "open3"
require "tmpdir"

def check(condition, message)
  abort(message) unless condition
end

def snippet(text, lang, label)
  text[/^```#{lang}[^\n]*\n(.*?)^```/m, 1] or abort "Missing #{lang} example in #{label}"
end

def check_catalog
  pages = %w[README.md design.md docs/spec/declarations.md docs/site/index.md
    docs/site/builtin/index.md docs/site/ruby-api.md docs/site/.vitepress/config.mts]
  entries = Dir["builtin/modules/**/module.rb", "builtin/features/*/feature.rb"]
  entries.each do |path|
    kind, name = File.dirname(path).delete_prefix("builtin/").split("/", 2)
    spec = File.read("docs/spec/#{name}.md")
    page = File.read("docs/site/builtin/#{kind}/#{name}.md")
    prefix = "../" * (2 + name.split("/").size)
    %w[params resources validation withdrawal].each do |region|
      fragment = spec[/<!-- #region #{region} -->(.*?)<!-- #endregion #{region} -->/m, 1]
      check(fragment && !fragment.strip.empty?, "#{name} missing region #{region}")
      check(page.include?("<!--@include: #{prefix}spec/#{name}.md##{region}-->"),
        "#{name} missing include #{region}")
    end
    pages.each do |index|
      reference = case index
      when "docs/site/builtin/index.md" then "/builtin/#{kind}/#{name}.html"
      when "docs/site/.vitepress/config.mts" then "/builtin/#{kind}/#{name}'"
      when "README.md", "design.md" then "](docs/spec/#{name}.md)"
      when "docs/spec/declarations.md" then "](#{name}.md)"
      else "](./builtin/#{kind}/#{name}.md)"
      end
      check(File.read(index).include?(reference), "#{index} missing #{kind}/#{name}")
    end
  end
  puts "Checked #{entries.size} built-in units"
end

def check_ruby
  count = 0
  IO.popen(%w[git ls-files -z README.md docs], "r") do |git|
    git.read.split("\0").grep(/\.md\z/).each do |path|
      text = File.read(path)
      text.scan(/^(```|~~~)ruby[^\n]*\n(.*?)^\1/m) do |_, body|
        line = text[0...Regexp.last_match.begin(0)].count("\n") + 2
        RubyVM::InstructionSequence.compile(body, path, path, line)
        count += 1
      end
    end
  end
  check($?.success? && count.positive?, "No tracked Ruby documentation examples")
  puts "Compiled #{count} Ruby snippets"
end

def check_build(binary)
  index = File.read("docs/site/builtin/index.md").split("## 调用方式与查找优先级").fetch(1)
  fields = File.read("docs/spec/environment.md").split("## 配置包与 Rust 数据结构").fetch(1)
  Dir.mktmpdir do |dir|
    env = {
      "HOME" => dir, "DOTM_WORKSPACE" => nil,
      "XDG_CACHE_HOME" => "#{dir}/cache", "XDG_CONFIG_HOME" => "#{dir}/config",
      "XDG_DATA_HOME" => "#{dir}/data", "XDG_STATE_HOME" => "#{dir}/state",
    }
    Dir.mkdir("#{dir}/hosts")
    {"index" => index, "fields" => fields}.each do |host, text|
      File.write("#{dir}/hosts/#{host}.rb", snippet(text, "ruby", host))
      result, status = Open3.capture2(env, binary, "build", "--host", host, "--json", chdir: dir)
      check(status.success?, "Failed to build #{host} example")
      next unless host == "fields"

      path = JSON.parse(result).fetch("hosts").fetch(0).fetch("path")
      manifest, status = Open3.capture2("tar", "--zstd", "-xOf", path, "manifest.json")
      check(status.success?, "Failed to read manifest")
      expected = JSON.parse(snippet(fields, "json", host))
      check(JSON.parse(manifest).fetch("declarations") == [expected],
        "docs/spec/environment.md disagrees with manifest.json")
    end
  end
  puts "Built both examples and verified manifest.json"
end

check_catalog
check_ruby
check_build(File.expand_path(ARGV.fetch(0)))
