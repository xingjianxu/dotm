scope :system

param :package, default: "paru", values: ["paru", nil]
param :color, default: true
param :progress_bar, default: true
param :multilib, default: false
param :official_mirrors, default: "https://mirrors.tuna.tsinghua.edu.cn/archlinux/$repo/os/$arch"
param :pacman_repositories, merge: :by_key, default: {}
param :extra_config
param :pgp_fetch, default: true
param :devel, default: true
param :provides, default: true
param :devel_suffixes, default: %w[-git -cvs -svn -bzr -darcs -always -hg -fossil]
param :search_order, default: :bottom_up, values: [:bottom_up, :top_down]
param :paru_repositories, merge: :by_key, default: {}
param :paru_extra_config

packages params[:package] unless params[:package].nil?

boolean = ->(name) { validate.bool(params[name], name.to_s) }

# Accept literal HTTPS addresses. Only pacman expands variables in mirror paths.
https_url = lambda do |value, label, mirror: false|
  pattern = %r{\Ahttps://(\[[0-9A-Fa-f:.]+\]|[A-Za-z0-9.-]+)(?::([0-9]{1,5}))?(/[A-Za-z0-9._~/%$+,:=@-]*)?\z}
  match = pattern.match(value) if String === value
  unless match && (mirror || (match[3] && match[3] != "/"))
    raise "#{label} must be an HTTPS #{mirror ? 'mirror' : 'repository'} URL without credentials, query or fragment"
  end

  host, port, path = match.captures
  if host.start_with?("[")
    raise "#{label} bracketed host must be IPv6" unless host.include?(":")
    validate.ip(host[1...-1], "#{label} host")
  elsif host.split(".").last&.match?(/\A(?:[0-9]+|0[xX][0-9A-Fa-f]+)\z/)
    validate.ip(host, "#{label} IPv4 host")
  else
    validate.hostname(host, "#{label} host")
  end
  validate.port(port.to_i, "#{label} port") if port
  path ||= ""
  path = path.gsub(/\$(?:arch|repo)(?![A-Za-z0-9_])/, "") if mirror
  if path.include?("$") || path.match?(/%(?![0-9A-Fa-f]{2})/)
    raise "#{label} contains an unsupported variable or invalid URL escape"
  end

  value
end

mirror_servers = lambda do |value, label|
  validate.list(value, label, allow_single: true) do |address, address_label|
    https_url.call(address, address_label, mirror: true)
  end.map { |address| "Server = #{address}" }
end

repositories = lambda do |parameter, defaults, reserved, allow_dots: true, &render|
  label = parameter.to_s
  overrides = validate.keyed_entries(params[parameter], label, case_insensitive: false)
  overrides.each_key do |name|
    if !name.match?(/\A[A-Za-z0-9][A-Za-z0-9._-]*\z/) ||
        (!allow_dots && name.include?(".")) || reserved.include?(name.downcase)
      raise "#{label} has invalid or reserved repository name #{name.inspect}"
    end
  end

  entries = defaults.merge(overrides)
  validate.keyed_entries(entries, label)
  entries.sort_by { |name, _| name.downcase }.filter_map do |name, value|
    [name, render.call(name, value, "#{label} #{name.inspect}")] unless value.nil?
  end.to_h
end

append_options = lambda do |sections, parameter, allowed|
  label = parameter.to_s
  seen = []
  lines = validate.extra_lines(params[parameter], label).map do |line|
    directive = line.strip
    next line if directive.empty? || directive.start_with?("#")

    unless allowed.include?(directive)
      raise "#{label} permits only #{allowed.join(', ')} flags or comments"
    end
    raise "#{label} repeats #{directive}" if seen.include?(directive)

    seen << directive
    directive
  end
  sections << ["[options]", *lines] unless lines.empty?
end

official_repos = %w[core extra]
official_repos << "multilib" if boolean.call(:multilib)
pacman_options = [
  "[options]",
  "HoldPkg = pacman glibc",
  "Architecture = auto",
  "CheckSpace",
  "ParallelDownloads = 5",
  "DownloadUser = alpm",
  "SigLevel = Required DatabaseOptional",
  "LocalFileSigLevel = Optional"
]
pacman_options << "Color" if boolean.call(:color)
pacman_options << "NoProgressBar" unless boolean.call(:progress_bar)

pacman_repos = repositories.call(
  :pacman_repositories,
  { "archlinuxcn" => "https://mirrors.tuna.tsinghua.edu.cn/archlinuxcn/$arch" },
  %w[options local core extra multilib core-testing extra-testing multilib-testing core-staging extra-staging multilib-staging]
) do |name, value, label|
  ["[#{name}]", *mirror_servers.call(value, label)]
end
official_mirrors = params[:official_mirrors]
official_sources = if official_mirrors.nil?
  ["Include = /etc/pacman.d/mirrorlist"]
else
  mirror_servers.call(official_mirrors, "official_mirrors")
end
pacman_sections = [pacman_options]
official_repos.each { |repo| pacman_sections << ["[#{repo}]", *official_sources] }
pacman_sections.concat(pacman_repos.values)
append_options.call(pacman_sections, :extra_config, ["VerbosePkgLists"])

suffixes = validate.list(params[:devel_suffixes], "devel_suffixes", allow_single: true) do |value, label|
  unless String === value && value.match?(/\A-[A-Za-z0-9][A-Za-z0-9_-]*\z/)
    raise "#{label} must be a development suffix beginning with '-'"
  end
  value
end
paru_options = ["[options]"]
paru_options << "PgpFetch" if boolean.call(:pgp_fetch)
paru_options << "Devel" if boolean.call(:devel)
paru_options << (boolean.call(:provides) ? "Provides" : "Provides = no")
paru_options << "DevelSuffixes = #{suffixes.join(' ')}"
paru_options << (params[:search_order] == :bottom_up ? "BottomUp" : "TopDown")
paru_repos = repositories.call(
  :paru_repositories, { "evine" => "https://gitee.com/evine/wechat-bin" },
  %w[options bin env local aur pkg base], allow_dots: false
) do |name, value, label|
  ["[#{name}]", "Url = #{https_url.call(value, label)}"]
end
paru_sections = [paru_options, *paru_repos.values]
append_options.call(paru_sections, :paru_extra_config, %w[CleanAfter NewsOnUpgrade])

# Both parsers can report unrecognized directives on stderr and still exit zero.
strict_parser = <<~'SH'
  parse_config() {
    if diagnostic=$("$@" 2>&1 >/dev/null) && [ -z "$diagnostic" ]; then
      return 0
    fi
    printf '%s\n' "$diagnostic" >&2
    return 1
  }
SH
pacman_validate = strict_parser + <<~'SH'
  config=$1
  shift
  parse_config /usr/bin/pacman-conf --config "$config" || exit 1

  require_package_signatures() {
    if ! printf '%s\n' "$1" | /usr/bin/grep -Fxq 'SigLevel = PackageRequired' ||
       ! printf '%s\n' "$1" | /usr/bin/grep -Fxq 'SigLevel = PackageTrustedOnly'; then
      printf 'pacman configuration for %s must require trusted package signatures\n' "$2" >&2
      return 1
    fi
  }

  global_policy=$(/usr/bin/pacman-conf --config "$config" --verbose SigLevel) || exit 1
  require_package_signatures "$global_policy" '[options]' || exit 1
  repos=$(/usr/bin/pacman-conf --config "$config" --repo-list) || exit 1
  if [ "$repos" != "$(printf '%s\n' "$@")" ]; then
    printf 'Unexpected sections in the effective pacman repository list\n' >&2
    exit 1
  fi

  for repo do
    policy=$(/usr/bin/pacman-conf --config "$config" --repo "$repo" --verbose SigLevel) || exit 1
    # A repository with no explicit policy inherits the validated global policy.
    require_package_signatures "${policy:-$global_policy}" "[$repo]" || exit 1
    servers=$(/usr/bin/pacman-conf --config "$config" --repo "$repo" Server) || exit 1
    if [ -z "$servers" ]; then
      printf 'No mirror configured for [%s]\n' "$repo" >&2
      exit 1
    fi
  done
SH
paru_validate = strict_parser + <<~'SH'
  # Isolate startup from the user's actual paru state and cache.
  parse_config /usr/bin/env HOME=/dev/null XDG_CONFIG_HOME=/dev/null \
    XDG_CACHE_HOME=/dev/null XDG_STATE_HOME=/dev/null "PARU_CONF=$1" /usr/bin/paru --version
SH

header = "# Managed by dotm (builtin/package-manager/arch)"
[
  ["/etc/pacman.conf", "pacman", pacman_sections, ["/usr/bin/sh", "-c", pacman_validate, "dotm-pacman", "%s", *official_repos, *pacman_repos.keys]],
  ["/etc/paru.conf", params[:package], paru_sections, ["/usr/bin/sh", "-c", paru_validate, "dotm-paru", "%s"]]
].each do |path, package, sections, command|
  content = ([header] + sections.map { |section| section.join("\n") }).join("\n\n") + "\n"
  package_config path, package: package, content: content, validate: command
end
