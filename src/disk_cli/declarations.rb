# encoding: UTF-8

module DotmDisk
  class Invalid < StandardError; end

  UNSET = Object.new.freeze
  MAX_MIB = 999_999_999_999
  Directory = Struct.new(:path, :mode, :owner, :group, :site, keyword_init: true)
  Row = Struct.new(:name, :path, :snapshots, :directories, :site, keyword_init: true)
  Content = Struct.new(:kind, :label, :mountpoint, :options, :snapshots, :subvolumes, :directories, :site, keyword_init: true)
  Partition = Struct.new(:name, :size, :type, :label, :content, :site, :explicit_preset_label, keyword_init: true)
  Disk = Struct.new(:name, :device, :table, :partitions, :site, :preset, keyword_init: true)

  class Scope
    def initialize(files, host, dsl_version: 1)
      @files = files
      @host = host
      @dsl_version = dsl_version
    end

    def host_id
      @host
    end

    def include_file(path)
      @files.evaluate(self, path)
      nil
    end

    def dsl(*)
      raise Invalid, "#{site}: declare dsl 2 once as the first statement of the host entry"
    end

    private

    def snapshot_policy(snapper, snapshots, location)
      if @dsl_version == 2
        unless snapper.equal?(UNSET)
          raise Invalid, "#{location}: DSL 2 uses snapshots: for the snapshot policy"
        end

        snapshots
      else
        unless snapshots.equal?(UNSET)
          raise Invalid, "#{location}: snapshots: requires dsl 2 in the host entry"
        end

        snapper
      end
    end

    def snapshot_option
      @dsl_version == 2 ? "snapshots:" : "snapper:"
    end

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

    def initialize(files, host, dsl_version: 1)
      super
      @entries = []
    end

    def disks(&block)
      raise Invalid, "#{site}: disks requires a block" unless block

      instance_exec(&block)
    end

    def disk(name, device:, preset: UNSET, esp: UNSET, snapper: UNSET, snapshots: UNSET,
      label: UNSET, mountpoint: UNSET, mount_options: UNSET, home: UNSET, home_size: UNSET, &block)
      location = site
      snapshots = snapshot_policy(snapper, snapshots, location)
      if preset.equal?(UNSET)
        unless home.equal?(UNSET) && home_size.equal?(UNSET)
          raise Invalid, "#{location}: home: and home_size: require a GPT preset; declare HOME in a custom disk's partitions"
        end
        unless [esp, snapshots, label, mountpoint, mount_options].all? { |value| value.equal?(UNSET) }
          raise Invalid, "#{location}: set ESP, labels, mounts and snapshot policies inside a custom disk's partitions"
        end
        required_block(location, "a custom disk", block)
        scope = DiskScope.new(@files, @host, dsl_version: @dsl_version)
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
      @entries << Presets.build(name, device, preset, location, esp: esp, snapshots: snapshots, snapshot_option: snapshot_option,
        label: label, mountpoint: mountpoint, options: mount_options, home: home, home_size: home_size)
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
      scope = TableScope.new(@files, @host, dsl_version: @dsl_version)
      scope.instance_exec(&block)
      @partitions = scope.partitions
      nil
    end
  end

  class TableScope < Scope
    attr_reader :partitions

    def initialize(files, host, dsl_version: 1)
      super
      @partitions = []
    end

    def partition(name, size:, type: UNSET, label: UNSET, &block)
      location = site
      required_block(location, "partition #{name.inspect}", block)
      scope = PartitionScope.new(@files, @host, dsl_version: @dsl_version)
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

    def filesystem(kind, label: UNSET, mountpoint: UNSET, mount_options: UNSET, fat_bits: UNSET, snapper: UNSET, snapshots: UNSET, &block)
      location = site
      snapshots = snapshot_policy(snapper, snapshots, location)
      if kind == :swap
        raise Invalid, "#{location}: use the swap declaration for swap partitions"
      end
      if !fat_bits.equal?(UNSET) && (kind != :vfat || !fat_bits.equal?(32))
        raise Invalid, "#{location}: fat_bits: 32 is only valid on vfat (FAT32)"
      end

      subvolumes = []
      directories = []
      if block
        if kind == :btrfs && mountpoint.equal?(UNSET)
          scope = FilesystemScope.new(@files, @host, dsl_version: @dsl_version)
          scope.instance_exec(&block)
          subvolumes = scope.subvolumes
          raise Invalid, "#{location}: empty Btrfs subvolume block" if subvolumes.empty?
        else
          unless %i[ext4 xfs btrfs].include?(kind) && !mountpoint.equal?(UNSET)
            raise Invalid, "#{location}: a directory block requires a mounted ext4, XFS or Btrfs filesystem"
          end

          scope = DirectoryScope.new(@files, @host, dsl_version: @dsl_version)
          scope.instance_exec(&block)
          directories = scope.directories
        end
      end
      set_content(Content.new(kind: kind, label: label, mountpoint: mountpoint,
        options: mount_options, snapshots: snapshots, subvolumes: subvolumes, directories: directories, site: location))
    end

    def swap(label: UNSET, &block)
      location = site
      raise Invalid, "#{location}: swap does not accept a block" if block

      set_content(Content.new(kind: :swap, label: label, mountpoint: UNSET, options: UNSET,
        snapshots: UNSET, subvolumes: [], site: location))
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

    def initialize(files, host, dsl_version: 1)
      super
      @subvolumes = []
    end

    def subvolume(name, mountpoint:, snapper: UNSET, snapshots: UNSET, &block)
      location = site
      snapshots = snapshot_policy(snapper, snapshots, location)
      scope = DirectoryScope.new(@files, @host, dsl_version: @dsl_version)
      scope.instance_exec(&block) if block
      @subvolumes << Row.new(name: name, path: mountpoint, snapshots: snapshots,
        directories: scope.directories, site: location)
      nil
    end
  end

  class DirectoryScope < Scope
    attr_reader :directories

    def initialize(files, host, dsl_version: 1)
      super
      @directories = []
    end

    def directory(path, mode: UNSET, owner: UNSET, group: UNSET, &block)
      location = site
      raise Invalid, "#{location}: directory does not accept a block" if block

      unless mode.equal?(UNSET) || (Integer === mode && (0..0o7777).cover?(mode))
        raise Invalid, "#{location}: directory mode must be an integer between 0 and 0o7777"
      end
      {owner: owner, group: group}.each do |name, value|
        next if value.equal?(UNSET) ||
          (String === value && !value.empty? && !value.include?("\0")) ||
          (Integer === value && value.between?(0, 0xffff_fffe))

        raise Invalid, "#{location}: directory #{name} must be a nonempty string or nonnegative integer below 4294967295"
      end

      @directories << Directory.new(path: path, mode: plain(mode), owner: plain(owner), group: plain(group),
        site: location)
      nil
    end

    private

    def plain(value)
      value unless value.equal?(UNSET)
    end
  end

  module Presets
    def self.build(name, device, preset, site, esp:, snapshots:, snapshot_option:, label:, mountpoint:, options:, home:, home_size:)
      unless %i[gpt_xfs gpt_btrfs mbr_xfs].include?(preset)
        raise Invalid, "#{site}: unknown disk preset #{preset.inspect}"
      end
      unless (label.equal?(UNSET) || label == "ROOT") && (mountpoint.equal?(UNSET) || mountpoint == "/")
        raise Invalid, "#{site}: preset root label and mountpoint must be \"ROOT\" and \"/\""
      end

      table = preset == :mbr_xfs ? :mbr : :gpt
      unless home.equal?(UNSET)
        raise Invalid, "#{site}: home: requires a GPT preset" if table == :mbr
        raise Invalid, "#{site}: home: must be true or false" unless home.equal?(true) || home.equal?(false)
      end
      home = preset == :gpt_btrfs if home.equal?(UNSET)
      if preset == :gpt_xfs && home
        raise Invalid, "#{site}: home: true on gpt_xfs requires home_size:" if home_size.equal?(UNSET)

        home_size = DotmDisk.size_in_mib(home_size, site, field: "home_size", allow_remaining: false)
      elsif !home_size.equal?(UNSET)
        raise Invalid, "#{site}: home_size: requires the gpt_xfs preset with home: true"
      end

      partitions = []
      if table == :gpt
        partitions << esp_partition(esp, site)
      elsif !esp.equal?(UNSET) && esp != false
        raise Invalid, "#{site}: an MBR disk cannot have an ESP"
      end

      root = if preset == :gpt_btrfs
        btrfs_root(snapshots, options, home, site, snapshot_option)
      else
        raise Invalid, "#{site}: #{snapshot_option} requires the gpt_btrfs preset" unless snapshots.equal?(UNSET)

        Content.new(kind: :xfs, label: "ROOT", mountpoint: "/", options: options,
          snapshots: UNSET, subvolumes: [], site: site)
      end
      partitions << Partition.new(name: :root, size: :remaining, type: :linux,
        label: "ROOT", content: root, site: site, explicit_preset_label: !label.equal?(UNSET))
      unless home_size.equal?(UNSET)
        content = Content.new(kind: :xfs, label: "HOME", mountpoint: "/home", options: UNSET,
          snapshots: UNSET, subvolumes: [], site: site)
        partitions << Partition.new(name: :home, size: home_size, type: :linux,
          label: "HOME", content: content, site: site)
      end
      Disk.new(name: name, device: device, table: table, partitions: partitions, site: site, preset: preset)
    end

    def self.esp_partition(esp, site)
      parameters = if esp.equal?(UNSET) || esp == true
        {}
      else
        DotmDisk.option_hash(esp, %i[size mountpoint label], "GPT presets require esp: true or an ESP options hash", site)
      end
      label = parameters.fetch(:label, "ESP")
      content = Content.new(kind: :vfat, label: label, mountpoint: parameters.fetch(:mountpoint, "/boot"),
        options: ["umask=0077"], snapshots: UNSET, subvolumes: [], site: site)
      Partition.new(name: :esp, size: parameters.fetch(:size, "1GiB"), type: :esp,
        label: label, content: content, site: site, explicit_preset_label: parameters.key?(:label))
    end

    def self.btrfs_root(snapshots, options, home, site, snapshot_option)
      profiles = case snapshots
      when UNSET, false then {}
      when true then {root: true}
      else DotmDisk.option_hash(snapshots, %i[root home], "#{snapshot_option} must be a boolean or a root/home options hash", site)
      end
      if !home && profiles.fetch(:home, false) != false
        raise Invalid, "#{site}: #{snapshot_option.delete_suffix(":")} home: requires home: true and the @home subvolume"
      end

      sources = [["@root", "/", :root]]
      sources << ["@home", "/home", :home] if home
      sources.concat([["@log", "/var/log", nil], ["@cache", "/var/cache", nil]])
      subvolumes = sources.map do |name, path, key|
        policy = profiles.fetch(key, false)
        if policy != false
          policy = policy == true ? {} :
            DotmDisk.option_hash(policy, %i[timeline keep min_age], "#{snapshot_option.delete_suffix(":")} #{key}: expects true, false or a policy hash", site)
          policy = policy.merge(name: key)
        end
        Row.new(name: name, path: path, snapshots: policy, site: site)
      end
      options = ["compress=zstd:3"] if options.equal?(UNSET)
      Content.new(kind: :btrfs, label: "ROOT", mountpoint: UNSET, options: options,
        snapshots: UNSET, subvolumes: subvolumes, site: site)
    end
  end

  def self.size_in_mib(size, site, field: "size", allow_remaining: true)
    return :remaining if allow_remaining && size == :remaining

    if size.is_a?(String)
      match = /\A([1-9][0-9]*)(MiB|GiB)\z/.match(size)
      if match
        amount = Integer(match[1], 10)
        size = match[2] == "GiB" ? amount * 1024 : amount
      end
    end
    unless size.is_a?(Integer) && size.between?(1, MAX_MIB)
      sizes = allow_remaining ? "a positive MiB integer, a MiB/GiB string, or :remaining" :
        "a positive MiB integer or a MiB/GiB string"
      raise Invalid, "#{site}: #{field}: expects #{sizes}"
    end
    size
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
