def pppoe_dns_mode(value)
  return :none if value == :none || value == false
  return :system if value == :system || value == true

  # pppd's 1023-byte option word also contains "DOTM_PPPOE_DNS_PATH=".
  if String === value && value.ascii_only? && value.bytesize <= 1003 && value.start_with?("/")
    parts = value.delete_prefix("/").split("/", -1)
    reserved = %w[/dev /proc /sys /etc/resolv.conf /etc/ppp /etc/dotm-pppoe-dns.conf
                  /run/dotm-pppoe-dns-private /var/lib/dotm-pppoe-dns]
    return value if !parts.empty? && parts.all? { |part| part.match?(/\A[A-Za-z0-9_.-]{1,255}\z/) && !%w[. ..].include?(part) } &&
      reserved.none? { |path| value == path || value.start_with?("#{path}/") }
  end
  raise "use_peer_dns must be :system, :none, true, false, or a dedicated absolute file path"
end

def pppoe_dns_options(mode)
  return ["noresolvconf"] if mode == :none

  script = "/etc/ppp/dotm-dns.sh"
  options = ["usepeerdns", "net-pre-up-script #{script}"]
  return options if mode == :system

  options + ["set DOTM_PPPOE_DNS_PATH=#{mode}", "ip-pre-up-script #{script}",
             "ip-up-script #{script}", "ip-down-script #{script}"]
end

def pppoe_dns_service(mode)
  script = "/etc/ppp/dotm-dns.sh"
  settings = {"ExecStopPost" => "/usr/bin/sh #{script} clear"}
  if mode != :none
    # Isolate and reset pppd's input for the hooks on each dial. The
    # system mode still runs the package DNS hooks directly.
    settings.merge!("PrivateMounts" => true,
                    "RuntimeDirectory" => "dotm-pppoe-dns-private", "RuntimeDirectoryMode" => "0700")
  end
  if String === mode
    settings.merge!("StateDirectory" => "dotm-pppoe-dns", "StateDirectoryMode" => "0700")
  end
  settings
end

def pppoe_dns_resources(mode)
  script = "/etc/ppp/dotm-dns.sh"
  config = "/etc/dotm-pppoe-dns.conf"
  file script, owner: "root", group: "root", mode: 0o755, source: "dns.sh",
       validate: ["/usr/bin/sh", "-n", "%s"]
  file config, owner: "root", group: "root", mode: 0o644,
       content: "# Managed by dotm (builtin/network/pppoe)\n#{mode}\n"
  action "pppoe-dns-reconcile", watch: [config], on_install: :skip,
         command: ["/usr/bin/sh", script, "reconcile"]
  [config, script]
end
