def pppoe_mss(ifname, enabled)
  name = "dotm-pppoe-mss.service"
  config = "/etc/ppp/dotm-mss.nft"
  watched = [config, "/etc/systemd/system/#{name}"]
  table_name = %w[ip dotm_pppoe_mss]
  table = table_name.join(" ")
  unless enabled
    systemd.disable name
    # Confirmed withdrawals can remove the unit before systemd stops it.
    action "clear-dotm-pppoe-mss", watch: watched, on_install: :skip,
           command: ["/usr/bin/sh", "-ec", resource_text("clear-mss.sh"), "sh", name, *table_name]
    return
  end

  file config, owner: "root", group: "root", mode: 0o644,
       validate: ["/usr/bin/nft", "-c", "-f", "%s"], content: <<~NFT
    # Managed by dotm (builtin/network/pppoe)
    destroy table #{table}
    table #{table} {
      chain forward {
        type filter hook forward priority mangle; policy accept;
        oifname "#{ifname}" tcp flags & (syn | ack) == syn tcp option maxseg size set rt mtu
      }
    }
  NFT

  systemd.service name, enabled: true do
    description "Clamp forwarded IPv4 TCP MSS on the PPPoE link"
    wants "network-pre.target"
    unit "Before" => "network-pre.target"
    type "oneshot"
    exec_start ["/usr/bin/nft", "-f", config]
    service "RemainAfterExit" => true,
            "ExecReload" => "/usr/bin/nft -f #{config}",
            "ExecStop" => "/usr/bin/nft destroy table #{table}"
    wanted_by "multi-user.target"
  end

  action "reload-dotm-pppoe-mss", watch: watched,
         command: ["/usr/bin/systemctl", "reload", name], on_install: :skip
end
