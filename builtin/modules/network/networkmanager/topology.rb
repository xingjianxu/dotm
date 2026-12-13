def nm_validate_devices(profiles)
  profiles.group_by { |_name, profile| profile[:interface] }.each do |interface, entries|
    if entries.size > 1 && entries.any? { |_name, profile| profile[:type] != :wifi }
      raise "connections share interface #{interface.inspect}: #{entries.map(&:first).join(', ')}"
    end
  end

  wifi = profiles.select { |_name, profile| profile[:type] == :wifi && profile[:activate] }
  interfaces = wifi.values.map { |profile| profile[:interface] }
  if interfaces.uniq.size < interfaces.size || (interfaces.include?(nil) && wifi.size > 1)
    raise "activate: true can only select one Wi-Fi connection per interface"
  end
end

def nm_dependencies(profiles)
  controllers = {}
  vlan_tags = {}
  dependencies = profiles.to_h do |name, profile|
    ports = profile.fetch(:ports, [])
    ports.each do |port|
      case profile[:type]
      when :bond then allowed = [:ethernet]
      when :bridge then allowed = [:ethernet, :bond, :vlan]
      end
      unless allowed.include?(profiles[port]&.fetch(:type))
        raise "connections #{name.inspect} ports: #{port.inspect} must name a declared #{allowed.join('/')} connection"
      end
      if controllers.key?(port)
        raise "connections #{port.inspect} belongs to both #{controllers[port].inspect} and #{name.inspect}"
      end
      controllers[port] = name
    end

    parent = profile[:parent]
    if parent
      unless [:ethernet, :bond, :bridge].include?(profiles[parent]&.fetch(:type))
        raise "connections #{name.inspect} parent: #{parent.inspect} must name a declared ethernet, bond or bridge connection"
      end
      tags = (vlan_tags[parent] ||= {})
      tag = profile[:vlan_id]
      if tags.key?(tag)
        raise "connections #{name.inspect} and #{tags[tag].inspect} repeat VLAN ID #{tag} on #{parent.inspect}"
      end
      tags[tag] = name
    end
    [name, parent ? [parent] : ports]
  end
  vlan_tags.each_key do |parent|
    if controllers.key?(parent)
      raise "connections #{parent.inspect} cannot be both a controller port and a VLAN parent"
    end
  end
  [dependencies, controllers, vlan_tags]
end

def nm_depths(dependencies)
  users = dependencies.transform_values { [] }
  remaining = dependencies.transform_values(&:length)
  dependencies.each do |name, required|
    required.each { |dependency| users.fetch(dependency) << name }
  end
  queue = remaining.filter_map { |name, size| name if size.zero? }
  depth = {}
  queue.each do |name|
    depth[name] = dependencies.fetch(name).map { |dependency| depth.fetch(dependency) + 1 }.max || 0
    users.fetch(name).each do |user|
      remaining[user] -= 1
      queue << user if remaining[user].zero?
    end
  end
  if depth.size != dependencies.size
    raise "connection dependency cycle involving #{(dependencies.keys - depth.keys).join(', ')}"
  end
  depth
end

def nm_transitive_dependencies(name, dependencies)
  visited = {}
  queue = [name]
  queue.each do |dependent|
    next if visited.key?(dependent)

    visited[dependent] = true
    queue.concat(dependencies.fetch(dependent))
  end
  visited.keys
end
