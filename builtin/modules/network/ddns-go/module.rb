scope :system

param :updates, merge: :by_key, default: {}
param :credentials, merge: :by_key, default: {}
param :extra_config, merge: :by_key, default: {}
param :package, default: "ddns-go", values: ["ddns-go", nil]

extra = validate.extra_json(params[:extra_config])
raise "extra_config accepts only lang" unless (extra.keys - ["lang"]).empty?
if extra.key?("lang") && !(String === extra["lang"] && extra["lang"].match?(/\A[a-zA-Z]{2,8}(?:-[a-zA-Z0-9]{1,8})*\z/))
  raise "extra_config lang must be a language tag string"
end

default_urls = {
  ipv4: ["https://ip.3322.net/", "https://myip.ipip.net/"],
  ipv6: ["https://api6.ipify.org"]
}
managed = { ipv4: {}, ipv6: {} }
validate.keyed_entries(params[:updates], "updates")
validate.keyed_entries(params[:credentials], "credentials")
updates = params[:updates].reject { |_key, value| value.nil? }
credentials = params[:credentials].reject { |_key, value| value.nil? }
(credentials.keys - updates.keys).each do |key|
  raise "credentials #{key.inspect} has no active update with the same key spelling and type"
end

if updates.empty?
  unless dsl_v2? && !params[:updates].empty?
    raise "updates must contain at least one active update"
  end
  systemd.disable "ddns-go.service"
else
  dns_config = updates.sort_by { |key, _value| key.to_s.downcase }.map do |key, update|
    name = key.to_s.downcase
    unless name.match?(/\A[a-zA-Z0-9][a-zA-Z0-9_.-]{0,63}\z/)
      raise "updates keys must be 1 to 64 letters, digits, underscores, dots or hyphens, starting with a letter or digit"
    end
    label = "updates #{name}"
    options = validate.mapping(update, [:token_secret, :ipv4, :ipv6, :ttl], label)
    embedded = options.key?(:token_secret)
    from_map = credentials.key?(key)
    if embedded == from_map
      source = embedded ? "has duplicate credentials" : "requires a credential"
      raise "#{label} #{source}. Provide exactly one token_secret or credentials: entry"
    end
    token_path = embedded ? options[:token_secret] : credentials.fetch(key)
    token = begin
      secret(validate.secret_name(token_path, "#{label} token_secret"), format: :json_string)
    rescue Dotm::EvaluationError
      raise "#{label} token_secret must resolve unambiguously inside the workspace to a relative .age path"
    end
    ttl = options.fetch(:ttl, :auto)
    unless ttl == :auto || (Integer === ttl && (60..86400).cover?(ttl))
      raise "#{label} ttl must be :auto or an integer in 60..86400"
    end

    entry = { "name" => name, "dns" => { "name" => "cloudflare", "secret" => token }, "ttl" => ttl == :auto ? "1" : ttl.to_s }
    default_urls.each do |family, defaults|
      next if options[family].nil?

      family_label = "#{label} #{family}"
      source = Dotm::Networks::DdnsRecords.address_source(validate, options.fetch(family), family_label)
      domains = source.fetch(:domains)
      domains.each do |domain|
        other = managed.fetch(family)[domain]
        raise "#{family_label} domain #{domain} is already managed by #{other}" if other

        managed.fetch(family)[domain] = name
      end

      config = { "enable" => true, "domains" => domains }
      if source[:interface]
        config.merge!("gettype" => "netInterface", "netinterface" => source.fetch(:interface))
      else
        config.merge!("gettype" => "url", "url" => (source[:urls] || defaults).join(","))
      end
      entry[family.to_s] = config
    end
    unless entry.key?("ipv4") || entry.key?("ipv6")
      raise "#{label} requires ipv4 or ipv6"
    end

    entry
  end

  config_path = "/etc/ddns-go/config.yml"
  config = json_content({ "dnsconf" => dns_config, "notallowwanaccess" => true }, merge: extra)
  # ddns-go has no offline validator, and its YAML parser otherwise accepts unknown keys.
  filter = resource_text("validate.jq").lines.map(&:strip).join(" ")
  check = ["/usr/bin/jq", "--exit-status", "--raw-input", "--slurp", filter, "%s"]

  unless params[:package].nil?
    aur_packages params[:package]
    packages "jq"
  end
  package_config config_path, package: params[:package], service: "ddns-go.service", content: config, validate: check
  systemd.enable "ddns-go.service", try_restart_on: [config_path]
end
