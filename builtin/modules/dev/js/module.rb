scope :system

param :package, default: "nodejs", values: ["nodejs", "nodejs-lts-jod", "nodejs-lts-krypton", nil]
param :language_server, default: true, values: [true, false]
param :native_build, default: true, values: [true, false]
param :biome, default: true, values: [true, false]
param :pnpm, default: true, values: [true, false]
param :bun, default: false, values: [true, false]
param :extra_config, merge: :by_key, default: {}

validate.keyed_entries(params[:extra_config], "extra_config")
unless params[:extra_config].empty?
  raise "dev/js now uses pacman for all tools; remove extra_config npm options"
end

if params[:package]
  packages params[:package], "npm", "typescript"
  packages "typescript-language-server" if params[:language_server]
  packages "node-gyp", "gcc", "make", "python" if params[:native_build]
  packages "biome" if params[:biome]
  packages "pnpm" if params[:pnpm]
  packages "bun" if params[:bun]
end
