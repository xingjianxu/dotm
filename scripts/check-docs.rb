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
  IO.popen(%w[git ls-files -z README.md docs .agents/skills/dotm-usage/SKILL.md], "r") do |git|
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
  examples = {"index" => index, "fields" => fields, "lab" => File.read("docs/site/secrets.md"),
    "agent" => File.read(".agents/skills/dotm-usage/SKILL.md")}
  Dir.mktmpdir do |dir|
    env = {
      "HOME" => dir, "DOTM_WORKSPACE" => nil,
      "XDG_CACHE_HOME" => "#{dir}/cache", "XDG_CONFIG_HOME" => "#{dir}/config",
      "XDG_DATA_HOME" => "#{dir}/data", "XDG_STATE_HOME" => "#{dir}/state",
    }
    root = "#{dir}/workspace"
    Dir.mkdir(root)
    Dir.mkdir("#{root}/hosts")
    examples.each do |host, text|
      File.write("#{root}/hosts/#{host}.rb", snippet(text, "ruby", host))
    end
    dotm = lambda do |*args, input: ""|
      output, status = Open3.capture2(env, binary, *args, stdin_data: input, chdir: root)
      check(status.success?, "Failed to run dotm #{args.join(' ')} for documentation examples")
      output
    end
    dotm.call("secret", "key", "init", "-i", "#{dir}/test.key")
    dotm.call("secret", "encrypt", "hosts/demo.token.age", input: "example token")
    result = JSON.parse(dotm.call("build", "--all", "--json"))
    manifests = result.fetch("hosts").to_h do |entry|
      body, status = Open3.capture2("tar", "--zstd", "-xOf", entry.fetch("path"), "manifest.json")
      check(status.success?, "Failed to read manifest for #{entry.fetch('host')}")
      [entry.fetch("host"), JSON.parse(body)]
    end
    expected = JSON.parse(snippet(fields, "json", "fields"))
    check(manifests.fetch("fields").fetch("declarations") == [expected],
      "docs/spec/environment.md disagrees with manifest.json")
    %w[agent lab].each do |host|
      manifest = manifests.fetch(host)
      declarations = manifest.fetch("declarations")
      check(manifest["target_platform"] == "arch" && declarations.none? { |d| d["kind"] == "account_sudoers" },
        "#{host} must use DSL 2 without granting passwordless sudo")
      file = declarations.find { |d| d["kind"] == "file" }
      check(file && file["target_user"] == "alice" && file.dig("attributes", "mode") == 0o600,
        "#{host} must manage a private file for alice")
      next unless host == "lab"

      check(file.dig("content", "secret_parts", 0, "item", "name") == "hosts/demo.token.age",
        "docs/site/secrets.md must use the encrypted example token")
    end
  end
  puts "Built #{examples.size} examples and verified manifests"
end

check_catalog
check_ruby
check_build(File.expand_path(ARGV.fetch(0)))
