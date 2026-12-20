def local_redirect_chains(redirects, prefix: "")
  lines = []
  output_rules = redirects.select { |rule| rule[:local_output] }
  {"prerouting" => redirects, "output" => output_rules}.each do |hook, rules|
    next if rules.empty?

    lines << "  chain #{prefix}#{hook} {"
    lines << "    type nat hook #{hook} priority dstnat - 1; policy accept;"
    rules.each do |rule|
      ingress = "iifname \"#{rule[:ingress]}\" " if hook == "prerouting"
      destination, protocol, port, target_port = rule.values_at(:destination, :protocol, :port, :target_port)
      lines << "    #{ingress}ip daddr #{destination} fib daddr type local " \
               "#{protocol} dport #{port} counter dnat to #{destination}:#{target_port}"
    end
    lines << "  }"
  end
  lines
end
