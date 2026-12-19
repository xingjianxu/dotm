require "ipaddr"

module DotmInstall
  class Declarations < DotmDisk::Scope
    attr_reader :options

    def initialize(files, host)
      super
      @options = {bootloader: "auto", kernels: ["linux"], dotm_channel: "latest", arch_mirror: nil}
      @sites = {}
    end

    def install(&block)
      required_block(site, "install", block)
      instance_exec(&block)
    end

    def bootloader(value)
      location = site
      unless %i[auto grub systemd_boot].include?(value)
        raise DotmDisk::Invalid, "#{location}: bootloader requires :auto, :grub or :systemd_boot"
      end

      set(:bootloader, value.to_s, location)
    end

    def kernel(*values)
      location = site
      unless !values.empty? && values.uniq == values && values.all? { |value| %i[linux linux_lts linux_zen linux_hardened].include?(value) }
        raise DotmDisk::Invalid, "#{location}: kernel requires distinct :linux, :linux_lts, :linux_zen or :linux_hardened"
      end

      set(:kernels, values.map { |value| value.to_s.tr("_", "-") }, location)
    end

    def dotm_channel(value)
      location = site
      unless %i[latest stable].include?(value) ||
          (value.is_a?(String) && /\Av(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\z/.match?(value))
        raise DotmDisk::Invalid, "#{location}: dotm_channel requires :latest, :stable or a formal version string such as \"v1.2.3\""
      end

      set(:dotm_channel, value.to_s, location)
    end

    def mirror(value)
      location = site
      normalized = normalize_mirror(value, location)
      set(:arch_mirror, normalized, location)
    end

    private

    def normalize_mirror(value, location)
      unless value.is_a?(String) && !value.empty? &&
          !value.match?(/[\s\x00-\x1f\x7f\\?#]/)
        raise DotmDisk::Invalid, "#{location}: mirror requires an HTTPS or local file:/// pacman mirror URL without credentials, query or fragment"
      end

      path =
        if value.start_with?("https://")
          match = %r{\Ahttps://(\[[0-9A-Fa-f:.]+\]|[A-Za-z0-9.-]+)(?::([1-9][0-9]{0,4}))?(/[A-Za-z0-9._~/%$+,:=@-]*)?\z}.match(value)
          unless match
            raise DotmDisk::Invalid, "#{location}: mirror requires an HTTPS or local file:/// pacman mirror URL without credentials, query or fragment"
          end
          host, port, raw_path = match.captures
          if host.start_with?("[")
            begin
              raise DotmDisk::Invalid, "#{location}: mirror has an invalid IPv6 host" unless IPAddr.new(host[1..-2]).ipv6?
            rescue IPAddr::InvalidAddressError
              raise DotmDisk::Invalid, "#{location}: mirror has an invalid IPv6 host"
            end
          elsif host.empty? || host.start_with?(".") || host.end_with?(".") || host.include?("..")
            raise DotmDisk::Invalid, "#{location}: mirror has an invalid host"
          end
          if port && (port.to_i < 1 || port.to_i > 65535)
            raise DotmDisk::Invalid, "#{location}: mirror has an invalid port"
          end
          raw_path || ""
        elsif value.start_with?("file:///")
          raw_path = value.delete_prefix("file://")
          if raw_path.sub(%r{/+\z}, "").empty? || raw_path.split("/").include?("..") || !raw_path.match?(%r{\A/[A-Za-z0-9._~/%$+,:=@-]+\z})
            raise DotmDisk::Invalid, "#{location}: mirror local file:/// path is invalid"
          end
          raw_path
        else
          raise DotmDisk::Invalid, "#{location}: mirror requires an HTTPS or local file:/// pacman mirror URL"
        end

      if path.match?(/%(?![0-9A-Fa-f]{2})/)
        raise DotmDisk::Invalid, "#{location}: mirror contains an invalid URL escape"
      end

      stripped = value.sub(%r{/+\z}, "")
      if stripped.include?("$")
        remaining = path.gsub(/\$(?:repo|arch)(?![A-Za-z0-9_])/, "")
        if remaining.include?("$") || !path.match?(/\$repo(?![A-Za-z0-9_])/)
          raise DotmDisk::Invalid, "#{location}: mirror template may use only $repo and $arch and must include $repo"
        end
        stripped
      else
        "#{stripped}/$repo/os/$arch"
      end
    end

    def set(key, value, location)
      if @sites.key?(key)
        raise DotmDisk::Invalid, "#{location}: install #{key} already declared at #{@sites[key]}"
      end

      @sites[key] = location
      @options[key] = value
      @options[:legacy_boot_site] ||= location if %i[bootloader kernels].include?(key)
      nil
    end
  end
end
