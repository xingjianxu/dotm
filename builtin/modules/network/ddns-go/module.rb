scope :system

param :updates, merge: :by_key, default: {}
param :interval_seconds, default: 300
param :extra_config, merge: :by_key, default: {}
param :package, default: "ddns-go", values: ["ddns-go", nil]

interval = params[:interval_seconds]
unless Integer === interval && (1..86400).cover?(interval)
  raise "interval_seconds must be an integer in 1..86400"
end

extra = validate.extra_json(params[:extra_config])
raise "extra_config accepts only lang" unless (extra.keys - ["lang"]).empty?
if extra.key?("lang") && !(String === extra["lang"] && extra["lang"].match?(/\A[a-zA-Z]{2,8}(?:-[a-zA-Z0-9]{1,8})*\z/))
  raise "extra_config lang must be a language tag string"
end

https_url = lambda do |url, label|
  match = %r{\Ahttps://(?:\[([0-9A-Fa-f:.]+)\]|([A-Za-z0-9.-]+))(?::([0-9]{1,5}))?(?:[/?][A-Za-z0-9._~:/?@!$&'()*+;=%\[\]-]*)?\z}.match(url) if String === url && url.ascii_only?
  unless match && !url.match?(/%(?![0-9A-Fa-f]{2})/)
    raise "#{label} must be an HTTPS URL without credentials, fragments or commas"
  end

  ipv6, host, port = match.captures
  if ipv6
    raise "#{label} bracketed host must be IPv6" unless ipv6.include?(":")

    validate.ip(ipv6, "#{label} host")
  elsif host.match?(/\A[0-9.]+\z/)
    validate.ip(host, "#{label} host")
  else
    validate.domain(host, "#{label} host")
  end
  validate.port(port.to_i, "#{label} port") if port
  url
end

default_urls = {
  ipv4: ["https://ip.3322.net/", "https://myip.ipip.net/"],
  ipv6: ["https://api6.ipify.org"]
}
managed = { ipv4: {}, ipv6: {} }
updates = validate.keyed_entries(params[:updates], "updates").reject { |_name, value| value.nil? }
raise "updates must contain at least one active update" if updates.empty?

dns_config = updates.sort.map do |name, update|
  unless name.match?(/\A[a-zA-Z0-9][a-zA-Z0-9_.-]{0,63}\z/)
    raise "updates keys must be 1 to 64 letters, digits, underscores, dots or hyphens, starting with a letter or digit"
  end
  label = "updates #{name}"
  options = validate.mapping(update, [:token_secret, :ipv4, :ipv6, :ttl], label, required: [:token_secret])
  token = secret(validate.secret_name(options[:token_secret], "#{label} token_secret"), format: :json_string)
  ttl = options.fetch(:ttl, :auto)
  unless ttl == :auto || (Integer === ttl && (60..86400).cover?(ttl))
    raise "#{label} ttl must be :auto or an integer in 60..86400"
  end

  entry = { "name" => name, "dns" => { "name" => "cloudflare", "secret" => token }, "ttl" => ttl == :auto ? "1" : ttl.to_s }
  default_urls.each do |family, defaults|
    next if options[family].nil?

    family_label = "#{label} #{family}"
    source = validate.mapping(options[family], [:domains, :interface, :urls], family_label, required: [:domains])
    domains = validate.list(source[:domains], "#{family_label} domains", allow_single: true) do |domain, domain_label|
      canonical = validate.domain(domain, domain_label).downcase
      if !canonical.include?(".") || canonical.bytesize > 253 || canonical.split(".").any? { |part| part.bytesize > 63 } ||
          canonical.match?(/\A[0-9.]+\z/)
        raise "#{domain_label} must be a fully qualified DNS name"
      end
      canonical
    end
    domains.each do |domain|
      other = managed.fetch(family)[domain]
      raise "#{family_label} domain #{domain} is already managed by #{other}" if other

      managed.fetch(family)[domain] = name
    end

    config = { "enable" => true, "domains" => domains }
    interface = source[:interface]
    urls = source[:urls]
    raise "#{family_label} interface and urls are mutually exclusive" if interface && urls

    if !interface.nil?
      unless String === interface && interface.ascii_only? && interface.match?(/\A[A-Za-z0-9_][A-Za-z0-9_.-]{0,14}\z/)
        raise "#{family_label} interface must be a Linux network interface name"
      end
      config.merge!("gettype" => "netInterface", "netinterface" => interface)
    else
      endpoints = if urls.nil?
        defaults
      else
        validate.list(urls, "#{family_label} urls", allow_single: true, &https_url)
      end
      config.merge!("gettype" => "url", "url" => endpoints.join(","))
    end
    entry[family.to_s] = config
  end
  unless entry.key?("ipv4") || entry.key?("ipv6")
    raise "#{label} requires ipv4 or ipv6"
  end

  entry
end

config_path = "/etc/dotm/ddns-go.json"
dropin_path = "/etc/systemd/system/ddns-go.service.d/50-dotm-config.conf"
config = json_content({ "dnsconf" => dns_config, "notallowwanaccess" => true }, merge: extra)
# ddns-go has no offline validator, and its YAML parser otherwise accepts unknown keys.
filter = resource_text("validate.jq").lines.map(&:strip).join(" ")
filter_arg = filter.gsub(/[\\"]/) { |character| "\\#{character}" }
check = ["/usr/bin/jq", "--exit-status", "--raw-input", "--slurp", filter, "%s"]

unless params[:package].nil?
  aur_packages params[:package]
  packages "jq"
end
file config_path, content: config, owner: "root", group: "root", mode: 0o600, validate: check

systemd.dropin "ddns-go.service", "50-dotm-config.conf" do
  service "User" => "ddns-go", "Group" => "ddns-go" unless params[:package].nil?
  service "EnvironmentFile" => "",
          "LoadCredential" => "ddns-go.json:#{config_path}",
          "LimitCORE" => "0",
          "StandardOutput" => "null",
          "StandardError" => "null",
          "ExecStartPre" => [
            %q(:/bin/sh -ec 'test "$(/usr/bin/id -u)" -ne 0'),
            %Q(:/usr/bin/jq --exit-status --raw-input --slurp "#{filter_arg}" %d/ddns-go.json)
          ],
          "ExecStart" => ["", "/usr/bin/ddns-go -noweb -f #{interval} -c %d/ddns-go.json"]
end
systemd.enable "ddns-go.service"
action "restart-ddns-go", watch: [config_path, dropin_path],
       on_install: :skip, command: ["/usr/bin/systemctl", "try-restart", "ddns-go.service"]
