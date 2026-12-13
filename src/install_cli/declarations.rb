module DotmInstall
  class Declarations < DotmDisk::Scope
    attr_reader :options

    def initialize(files, host)
      super
      @options = {bootloader: "auto", kernels: ["linux"], dotm_channel: "latest"}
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

    private

    def set(key, value, location)
      if @sites.key?(key)
        raise DotmDisk::Invalid, "#{location}: install #{key} already declared at #{@sites[key]}"
      end

      @sites[key] = location
      @options[key] = value
      nil
    end
  end
end
