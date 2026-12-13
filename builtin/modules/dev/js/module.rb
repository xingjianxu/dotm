scope :user

param :package, default: "nodejs", values: ["nodejs", "nodejs-lts-jod", "nodejs-lts-krypton", nil]
param :language_server, default: true, values: [true, false]
param :native_build, default: true, values: [true, false]
param :biome, default: true, values: [true, false]
param :pnpm, default: true, values: [true, false]
param :bun, default: false, values: [true, false]
param :extra_config, merge: :by_key, default: {}

raise "dev/js requires a non-root user" if target_user == "root"

limits = {"fetch-retries" => 0..10, "fetch-timeout" => 1..600_000}
validate.keyed_entries(params[:extra_config], "extra_config")
params[:extra_config].each_key do |key|
  raise "unsupported extra_config key #{key}" unless limits.key?(key.to_s)
end
extra = validate.extra_json(params[:extra_config])
extra.each do |key, value|
  unless Integer === value && limits[key].cover?(value)
    raise "invalid extra_config #{key}, expected an integer in #{limits[key]}"
  end
end

if params[:package]
  packages params[:package], "npm"
  packages "gcc", "make", "python" if params[:native_build]
end

# typescript-language-server uses the tsserver shipped with TypeScript 6.
tools = {"typescript" => "6.0.3"}
tools["typescript-language-server"] = "6.1.0" if params[:language_server]
tools["@biomejs/biome"] = "2.6.11" if params[:biome]
tools["node-gyp"] = "13.2.0" if params[:native_build]
tools["pnpm"] = "12.29.0" if params[:pnpm]
tools["bun"] = "1.4.5" if params[:bun]

manifest = "~/.config/dotm/js-toolchains.json"
# Changing the location policy must also trigger installs for existing manifests.
content = json_content({location: "global", tools: tools, npm: {}}, merge: {npm: extra})
# Both stages compare the file with the exact, validated request before using it.
helper = ["/usr/bin/node", "-e", resource_text("install.cjs"), content]
directory "~/.config/dotm", mode: 0o700
file manifest, mode: 0o600, content: content, validate: [*helper, "check", "%s"]
action "install-js-toolchains", watch: manifest, command: [*helper, "install"], timeout: 1800
