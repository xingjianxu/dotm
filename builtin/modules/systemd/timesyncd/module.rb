scope :system

param :ntp_servers
param :fallback_ntp_servers
param :enabled, values: [true, false, nil]
param :extra_config

settings = {ntp_servers: "NTP", fallback_ntp_servers: "FallbackNTP"}
lines = []
settings.each do |param_name, key|
  value = params[param_name]
  next if value.nil?

  servers = validate.list(value, param_name.to_s, allow_single: true) do |server, label|
    if String === server && server.ascii_only? && server.match?(/\A[0-9.]*\.[0-9.]*\z/)
      validate.ip(server, label)
    else
      host = validate.hostname(server, label)
      if !host.include?(":") && (host.bytesize > 253 || host.split(".").any? { |part| part.bytesize > 63 })
        raise "#{label} DNS name must be at most 253 bytes with labels up to 63 bytes"
      end
      host
    end
  end
  lines.concat ["#{key}=", "#{key}=#{servers.join(' ')}"]
end

extra_lines = validate.extra_lines(params[:extra_config])
extra_lines.each do |line|
  text = line.strip
  next if text.empty? || text.start_with?("#", ";")

  assignment = /\A([A-Za-z][A-Za-z0-9]*)[ \t]*=/.match(text)
  unless assignment && !text.end_with?("\\")
    raise "extra_config must contain [Time] assignments, comments, or blank lines without continuations"
  end
  if settings.values.any? { |key| key.casecmp?(assignment[1]) }
    raise "extra_config may not set #{assignment[1]}; use the server list parameters"
  end
end
lines.concat(extra_lines)

service = "systemd-timesyncd.service"
conflicts = %w[chronyd.service ntpd.service openntpd.service]
case params[:enabled]
when true then systemd.enable service, refuse_if_active: conflicts
when false then systemd.disable service
end

unless lines.empty?
  path = "/etc/systemd/timesyncd.conf.d/60-dotm-timesyncd.conf"
  content = (["# Managed by dotm (builtin/systemd/timesyncd)", "[Time]"] + lines).join("\n") + "\n"
  file path, content: content, owner: "root", group: "root", mode: 0o644

  unless params[:enabled] == false
    restart = <<~'SH'
      service=$1
      shift
      state=$(/usr/bin/systemctl show --property=ActiveState --value -- "$service")
      case "$state" in
        active|activating|reloading|refreshing) ;;
        inactive|failed|deactivating|maintenance) exit 0 ;;
        *) printf 'Cannot determine whether %s is running: %s\n' "$service" "$state" >&2; exit 1 ;;
      esac
      for other do
        state=$(/usr/bin/systemctl show --property=ActiveState --value -- "$other")
        case "$state" in
          active|activating|reloading|refreshing)
            printf 'Refusing to restart %s while %s is %s\n' "$service" "$other" "$state" >&2
            exit 1 ;;
          inactive|failed|deactivating|maintenance) ;;
          *) printf 'Cannot determine whether %s is active: %s\n' "$other" "$state" >&2; exit 1 ;;
        esac
      done
      exec /usr/bin/systemctl --job-mode=lenient try-restart -- "$service"
    SH
    action "restart-timesyncd", watch: path, on_install: :skip, command: ["/bin/sh", "-ec", restart, "sh", service, *conflicts]
  end
end
