# encoding: UTF-8

module DotmDisk
  class Invalid < StandardError; end

  UNSET = Object.new.freeze
  Row = Struct.new(:name, :path, :snapper, :site, keyword_init: true)
  Content = Struct.new(:kind, :label, :mountpoint, :options, :snapper, :subvolumes, :site, keyword_init: true)
  Partition = Struct.new(:name, :size, :type, :label, :content, :site, keyword_init: true)
  Disk = Struct.new(:name, :device, :table, :partitions, :site, keyword_init: true)

  class Scope
    def initialize(files, host)
      @files = files
      @host = host
    end

    def host_id
      @host
    end

    def include_file(path)
      @files.evaluate(self, path)
      nil
    end

    private

    def site
      location = caller_locations(2, 1).first
      "#{location.path}:#{location.lineno}"
    end

    def required_block(location, kind, block)
      raise Invalid, "#{location}: #{kind} requires a block" unless block
    end
  end

  class Declarations < Scope
    attr_reader :entries

    def initialize(files, host)
      super
      @entries = []
    end

    def disks(&block)
      raise Invalid, "#{site}: disks requires a block" unless block

      instance_exec(&block)
    end

    def disk(name, device:, preset: UNSET, esp: UNSET, snapper: UNSET,
      label: UNSET, mountpoint: UNSET, mount_options: UNSET, &block)
      location = site
      if preset.equal?(UNSET)
        unless [esp, snapper, label, mountpoint, mount_options].all? { |value| value.equal?(UNSET) }
          raise Invalid, "#{location}: set ESP, labels, mounts and Snapper inside a custom disk's partitions"
        end
        required_block(location, "a custom disk", block)
        scope = DiskScope.new(@files, @host)
        scope.instance_exec(&block)
        unless scope.scheme
          raise Invalid, "#{location}: disk #{name.inspect} requires a gpt or mbr block"
        end

        @entries << Disk.new(name: name, device: device, table: scope.scheme,
          partitions: scope.partitions, site: location)
        return nil
      end

      raise Invalid, "#{location}: a disk preset cannot also specify a layout block" if block

      if @preset_site
        raise Invalid, "#{location}: only one installation disk preset is allowed (first declared at #{@preset_site})"
      end
      @preset_site = location
      @entries << Presets.build(name, device, preset, esp, snapper, label, mountpoint, mount_options, location)
      nil
    end
  end

  class DiskScope < Scope
    attr_reader :scheme, :partitions

    def gpt(&block)
      set_table(:gpt, site, block)
    end

    def mbr(&block)
      set_table(:mbr, site, block)
    end

    private

    def set_table(scheme, location, block)
      required_block(location, scheme, block)
      raise Invalid, "#{location}: disk already has a partition table from #{@table_site}" if @scheme

      @scheme = scheme
      @table_site = location
      scope = TableScope.new(@files, @host)
      scope.instance_exec(&block)
      @partitions = scope.partitions
      nil
    end
  end

  class TableScope < Scope
    attr_reader :partitions

    def initialize(files, host)
      super
      @partitions = []
    end

    def partition(name, size:, type: UNSET, label: UNSET, &block)
      location = site
      required_block(location, "partition #{name.inspect}", block)
      scope = PartitionScope.new(@files, @host)
      scope.instance_exec(&block)
      unless scope.content
        raise Invalid, "#{location}: partition #{name.inspect} requires a filesystem or swap declaration"
      end

      @partitions << Partition.new(name: name, size: size, type: type, label: label,
        content: scope.content, site: location)
      nil
    end
  end

  class PartitionScope < Scope
    attr_reader :content

    def filesystem(kind, label: UNSET, mountpoint: UNSET, mount_options: UNSET, fat_bits: UNSET, snapper: UNSET, &block)
      location = site
      if kind == :swap
        raise Invalid, "#{location}: use the swap declaration for swap partitions"
      end
      if !fat_bits.equal?(UNSET) && (kind != :vfat || !fat_bits.equal?(32))
        raise Invalid, "#{location}: fat_bits: 32 is only valid on vfat (FAT32)"
      end

      subvolumes = []
      if block
        raise Invalid, "#{location}: only Btrfs supports a subvolume block" unless kind == :btrfs

        scope = FilesystemScope.new(@files, @host)
        scope.instance_exec(&block)
        subvolumes = scope.subvolumes
        raise Invalid, "#{location}: empty Btrfs subvolume block" if subvolumes.empty?
      end
      set_content(Content.new(kind: kind, label: label, mountpoint: mountpoint,
        options: mount_options, snapper: snapper, subvolumes: subvolumes, site: location))
    end

    def swap(label: UNSET, &block)
      location = site
      raise Invalid, "#{location}: swap does not accept a block" if block

      set_content(Content.new(kind: :swap, label: label, mountpoint: UNSET, options: UNSET,
        snapper: UNSET, subvolumes: [], site: location))
    end

    private

    def set_content(content)
      if @content
        raise Invalid, "#{content.site}: partition already has a filesystem from #{@content.site}"
      end

      @content = content
      nil
    end
  end

  class FilesystemScope < Scope
    attr_reader :subvolumes

    def initialize(files, host)
      super
      @subvolumes = []
    end

    def subvolume(name, mountpoint:, snapper: UNSET, &block)
      location = site
      raise Invalid, "#{location}: subvolume does not accept a block" if block

      @subvolumes << Row.new(name: name, path: mountpoint, snapper: snapper, site: location)
      nil
    end
  end

  module Presets
    def self.build(name, device, preset, esp, snapper, label, mountpoint, options, site)
      unless %i[gpt_xfs gpt_btrfs mbr_xfs].include?(preset)
        raise Invalid, "#{site}: unknown disk preset #{preset.inspect}"
      end
      unless (label.equal?(UNSET) || label == "ROOT") && (mountpoint.equal?(UNSET) || mountpoint == "/")
        raise Invalid, "#{site}: preset root label and mountpoint must be \"ROOT\" and \"/\""
      end

      table = preset == :mbr_xfs ? :mbr : :gpt
      partitions = []
      if table == :gpt
        partitions << esp_partition(esp, preset == :gpt_btrfs ? "/efi" : "/boot", site)
      elsif !esp.equal?(UNSET) && esp != false
        raise Invalid, "#{site}: an MBR disk cannot have an ESP"
      end

      root = if preset == :gpt_btrfs
        btrfs_root(snapper, options, site)
      else
        raise Invalid, "#{site}: snapper: requires the gpt_btrfs preset" unless snapper.equal?(UNSET)

        Content.new(kind: :xfs, label: "ROOT", mountpoint: "/", options: options,
          snapper: UNSET, subvolumes: [], site: site)
      end
      partitions << Partition.new(name: :root, size: :remaining, type: :linux,
        label: "ROOT", content: root, site: site)
      Disk.new(name: name, device: device, table: table, partitions: partitions, site: site)
    end

    def self.esp_partition(esp, path, site)
      parameters = if esp.equal?(UNSET) || esp == true
        {}
      else
        DotmDisk.option_hash(esp, %i[size mountpoint label], "GPT presets require esp: true or an ESP options hash", site)
      end
      label = parameters.fetch(:label, "ESP")
      content = Content.new(kind: :vfat, label: label, mountpoint: parameters.fetch(:mountpoint, path),
        options: ["umask=0077"], snapper: UNSET, subvolumes: [], site: site)
      Partition.new(name: :esp, size: parameters.fetch(:size, "1GiB"), type: :esp,
        label: label, content: content, site: site)
    end

    def self.btrfs_root(snapper, options, site)
      profiles = case snapper
      when UNSET, false then {}
      when true then {root: true}
      else DotmDisk.option_hash(snapper, %i[root home], "snapper: must be a boolean or a root/home options hash", site)
      end

      sources = [["@root", "/", :root], ["@home", "/home", :home],
        ["@log", "/var/log", nil], ["@cache", "/var/cache", nil]]
      subvolumes = sources.map do |name, path, key|
        policy = profiles.fetch(key, false)
        if policy != false
          policy = policy == true ? {} :
            DotmDisk.option_hash(policy, %i[timeline keep min_age], "snapper #{key}: expects true, false or a policy hash", site)
          policy = policy.merge(name: key)
        end
        Row.new(name: name, path: path, snapper: policy, site: site)
      end
      options = ["compress=zstd:3"] if options.equal?(UNSET)
      Content.new(kind: :btrfs, label: "ROOT", mountpoint: UNSET, options: options,
        snapper: UNSET, subvolumes: subvolumes, site: site)
    end
  end

  def self.option_hash(value, keys, diagnostic, site)
    raise Invalid, "#{site}: #{diagnostic}" unless value.is_a?(Hash)

    unknown = value.keys - keys
    unless unknown.empty?
      raise Invalid, "#{site}: unknown option(s) #{unknown.map(&:inspect).join(', ')}"
    end

    value
  end
end
