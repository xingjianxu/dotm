def local_redirect_chains(redirects, prefix: "")
  lines = []
  output_rules = redirects.select { |rule| rule[:local_output] }
  {"prerouting" => redirects, "output" => output_rules}.each do |hook, rules|
    next if rules.empty?

    lines << "  chain #{prefix}#{hook} {"
    lines << "    type nat hook #{hook} priority dstnat - 1; policy accept;"
    rules.each do |rule|
      ingress = "iifname \"#{rule[:ingress]}\" " if hook == "prerouting"
      gate = " ip daddr @#{rule[:gate]}" if rule[:gate]
      destination, protocol, port, target_port = rule.values_at(:destination, :protocol, :port, :target_port)
      lines << "    #{ingress}ip daddr #{destination} fib daddr type local#{gate} " \
               "#{protocol} dport #{port} counter dnat to #{destination}:#{target_port}"
    end
    lines << "  }"
  end
  lines
end

def declare_local_redirects(redirects)
  unit_name = "dotm-nftables-local-redirect.service"
  if redirects.empty?
    systemd.disable unit_name
    return
  end

  directory_path = "/etc/dotm-nftables"
  config = "#{directory_path}/local-redirect.nft"
  helper = "#{directory_path}/local-redirect-health"
  gates = redirects.uniq { |rule| rule[:gate] }
  lines = ["# Managed by dotm (builtin/network/nftables)",
           "destroy table ip dotm_local_redirect", "table ip dotm_local_redirect {"]
  gates.each do |rule|
    lines << "  set #{rule[:gate]} { type ipv4_addr; flags timeout; }"
  end
  lines.concat(local_redirect_chains(redirects))
  lines << "}"

  directory directory_path, owner: "root", group: "root", mode: 0o755
  file config, content: lines.join("\n") + "\n", owner: "root", group: "root", mode: 0o644,
    validate: ["/usr/bin/nft", "-c", "-f", "%s"]
  file helper, content: template("local-redirect-health.sh.erb", gates: gates),
    owner: "root", group: "root", mode: 0o700, validate: ["/usr/bin/sh", "-n", "%s"]

  systemd.service unit_name, enabled: true do
    description "dotm nftables local port redirects"
    wants "network-pre.target"
    unit "Before" => "network-pre.target"
    type "oneshot"
    exec_start ["/usr/bin/nft", "-f", config]
    service "RemainAfterExit" => true,
      "ExecReload" => "/usr/bin/nft -f #{config}",
      "ExecStop" => "/usr/bin/nft destroy table ip dotm_local_redirect"
    wanted_by "multi-user.target"
  end

  action "reload-dotm-nftables-local-redirect", watch: [config, "/etc/systemd/system/#{unit_name}"],
    on_install: :skip, command: ["/usr/bin/systemctl", "reload", unit_name]
end
