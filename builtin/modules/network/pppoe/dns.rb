def pppoe_dns_mode(value)
  return :none if value == :none || value == false
  return :system if value == :system || value == true

  # pppd's 1023-byte option word also contains "DOTM_PPPOE_DNS_PATH=".
  if String === value && value.ascii_only? && value.bytesize <= 1003 && value.start_with?("/")
    parts = value.delete_prefix("/").split("/", -1)
    reserved = %w[/dev /proc /sys /etc/resolv.conf /etc/ppp
                  /run/dotm-pppoe-dns-private /var/lib/dotm-pppoe-dns]
    return value if !parts.empty? && parts.all? { |part| part.match?(/\A[A-Za-z0-9_.-]{1,255}\z/) && !%w[. ..].include?(part) } &&
      reserved.none? { |path| value == path || value.start_with?("#{path}/") }
  end
  raise "use_peer_dns must be :system, :none, true, false, or a dedicated absolute file path"
end

def pppoe_dns_options(mode)
  return ["noresolvconf"] if mode == :none

  script = "/etc/ppp/dotm-dns.sh"
  options = ["usepeerdns", "net-pre-up-script #{script}", "ip-up-script #{script}"]
  return options if mode == :system

  options + ["set DOTM_PPPOE_DNS_PATH=#{mode}", "ip-pre-up-script #{script}", "ip-down-script #{script}"]
end

def pppoe_dns_service(mode)
  return {} if mode == :none

  script = "/etc/ppp/dotm-dns.sh"
  settings = {"BindPaths" => "/run/dotm-pppoe-dns-private/input:/etc/ppp/resolv.conf"}
  if String === mode
    settings.merge!("StateDirectory" => "dotm-pppoe-dns", "StateDirectoryMode" => "0700")
    settings["ExecStopPost"] = "/usr/bin/sh #{script} clear"
  end
  settings
end

def pppoe_dns_resources(mode, peer, input_unit)
  script = "/etc/ppp/dotm-dns.sh"
  unless mode == :none
    file script, owner: "root", group: "root", mode: 0o755, source: "dns.sh",
         validate: ["/usr/bin/sh", "-n", "%s"]
    systemd.service input_unit do
      description "Prepare the private DNS input for PPPoE"
      unit "StopWhenUnneeded" => true
      type "oneshot"
      exec_start ["/usr/bin/sh", script, "prepare"]
      service "RemainAfterExit" => true, "RuntimeDirectory" => "dotm-pppoe-dns-private",
              "RuntimeDirectoryMode" => "0700"
    end
  end
  # Reconcile even if the running daemon will keep its previous peer options.
  action "pppoe-dns-reconcile", watch: [peer], on_install: :skip,
         command: ["/usr/bin/sh", "-ec", resource_text("dns.sh"), "sh", "reconcile"]
  mode == :none ? [] : [script, "/etc/systemd/system/#{input_unit}"]
end
