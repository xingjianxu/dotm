def pppoe_ipv6(interface, ifname, enabled, prefix_delegation)
  service_name = "dotm-pppoe-ipv6.service"
  unless enabled
    raise "prefix_delegation requires ipv6: true" unless prefix_delegation.nil?

    # The process may still be active when apply removes the unit file.
    systemd.disable service_name
    return []
  end

  interfaces = [ifname]
  lines = [
    "# Managed by dotm (builtin/network/pppoe)",
    "noipv6rs", "script /usr/bin/true", "",
    "interface #{ifname}", "ipv6rs", "ia_na 1"
  ]
  unless prefix_delegation.nil?
    label = "prefix_delegation"
    pd = validate.mapping(prefix_delegation, [:interface, :prefix_length, :subnet_id], label,
                          required: [:interface])
    lan = pppoe_interface_name(pd.fetch(:interface), "#{label} interface")
    if lan == interface || lan == ifname
      raise "#{label} interface must differ from the uplink and PPP interfaces"
    end

    prefix_length = pd[:prefix_length]
    subnet_id = pppoe_integer(pd.fetch(:subnet_id, 0), "#{label} subnet_id", 0..4_294_967_295)
    request = "2"
    unless prefix_length.nil?
      pppoe_integer(prefix_length, "#{label} prefix_length", 8..64)
      if subnet_id >= (1 << (64 - prefix_length))
        raise "#{label} subnet_id does not fit in the requested prefix length"
      end
      request = "2/::/#{prefix_length}"
    end
    lines.concat(["ia_pd #{request} #{lan}/#{subnet_id}/64/1", "",
                  "interface #{lan}", "nodhcp6"])
    interfaces << lan
  end

  config = "/etc/ppp/dotm-ipv6.conf"
  check = "/etc/ppp/dotm-ipv6-check.sh"
  up_hook = "/etc/ppp/ipv6-up.d/50-dotm-pppoe.sh"
  down_hook = "/etc/ppp/ipv6-down.d/50-dotm-pppoe.sh"
  peer_unit = "ppp@dotm_pppoe.service"
  state_dir = "dotm-pppoe-ipv6"
  ownership = {owner: "root", group: "root"}

  file config, **ownership, mode: 0o644, content: "#{lines.join("\n")}\n",
       validate: ["/usr/bin/sh", "-ec", resource_text("ipv6-validate.sh"), "sh", "%s", *interfaces]
  file check, **ownership, mode: 0o644, source: "ipv6-check.sh"

  file up_hook, **ownership, mode: 0o755, content: <<~SH
    #!/usr/bin/sh
    # Managed by dotm (builtin/network/pppoe)
    # The old PPP process or hook can outlive a configuration change.
    if [ "${6:-}" = dotm_pppoe ] && [ "${1:-}" = '#{ifname}' ] &&
        /usr/bin/grep -Fqx -- '+ipv6' /etc/ppp/peers/dotm_pppoe 2>/dev/null; then
      exec /usr/bin/systemctl start --no-block --job-mode=fail #{service_name}
    fi
  SH
  file down_hook, **ownership, mode: 0o755, content: <<~SH
    #!/usr/bin/sh
    # Managed by dotm (builtin/network/pppoe)
    if [ "${6:-}" = dotm_pppoe ]; then
      exec /usr/bin/systemctl stop #{service_name}
    fi
  SH

  # The packaged dhcpcd services manage either a single interface or the
  # whole host. Prefix delegation needs one client for the PPP and LAN
  # interfaces, with its own control socket, DUID and lease state.
  systemd.service service_name do
    description "IPv6 addresses and delegated prefixes for dotm PPPoE"
    after peer_unit
    unit "BindsTo" => peer_unit
    type "exec"
    exec_start ["/usr/bin/dhcpcd", "-6", "-B", "-f", config, "--", *interfaces]
    service "ExecStartPre" => "/usr/bin/sh #{check} #{interfaces.join(" ")}",
            "RuntimeDirectory" => state_dir,
            "RuntimeDirectoryMode" => "0750",
            "StateDirectory" => state_dir,
            "StateDirectoryMode" => "0750",
            "BindPaths" => ["/run/#{state_dir}:/run/dhcpcd",
                            "/var/lib/#{state_dir}:/var/lib/dhcpcd"],
            "KillMode" => "mixed",
            "TimeoutStopSec" => "15s"
  end

  [config, check, up_hook, down_hook, "/etc/systemd/system/#{service_name}"]
end
