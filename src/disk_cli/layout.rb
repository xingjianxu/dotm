module DotmDisk
  class Layout
    FS_LABEL_BYTES = {xfs: 12, ext4: 16, btrfs: 255, vfat: 11, swap: 15}.freeze
    KEEP = {hourly: 6, daily: 7, weekly: 4, monthly: 0, quarterly: 0, yearly: 0}.freeze
    COMMON_OPTIONS = %w[defaults ro rw noatime relatime strictatime nodev nosuid noexec].freeze
    FS_OPTIONS = {
      btrfs: /\A(?:compress(?:-force)?=(?:zstd(?::(?:[1-9]|1[0-5]))?|lzo|zlib(?::[1-9])?)|discard(?:=async|=sync)?|space_cache=v2|ssd|nossd)\z/,
      xfs: /\Adiscard\z/,
      ext4: /\Adiscard\z/,
      vfat: /\A(?:umask|fmask|dmask)=[0-7]{3,4}\z/
    }.freeze

    def initialize(dsl_version: 1)
      @snapshot_option = dsl_version == 2 ? "snapshots:" : "snapper:"
      @devices = []
      @partitions = []
      @mounts = []
      @snapshots = []
      @disk_names = {}
      @fixed_paths = {}
      @partition_labels = {}
      @filesystem_labels = {}
      @mount_paths = {}
      @mount_directories = {}
      @config_names = {}
    end

    def compile(disks)
      raise Invalid, "no disk declarations" if disks.empty?

      disks.each { |disk| add_disk(disk) }
      check_snapshot_paths
      check_directory_mounts
      @mounts.sort_by! { |mount| [mount[:path] == "none" ? 1 : 0, mount[:path].count("/"), mount[:path]] }
      indices = @mounts.each_with_index.to_h { |mount, index| [mount[:path], index] }
      @snapshots.each do |snapshot|
        snapshot[:source] = indices.fetch(snapshot[:source])
        snapshot[:store] = indices.fetch(snapshot[:store])
      end
      {devices: @devices, partitions: @partitions, mounts: @mounts, snapshots: @snapshots}
    end

    def fstab_config(disks)
      mounts_by_partition = @mounts.group_by { |mount| mount[:part] }
      partitions_by_disk = @partitions.each_with_index.group_by { |partition, _| partition[:disk] }
      disks.each_with_index.map do |disk, disk_index|
        partitions = partitions_by_disk.fetch(disk_index).map do |partition, part_index|
          mounts = mounts_by_partition.fetch(part_index, []).map do |mount|
            entry = {path: mount[:path] == "none" ? nil : mount[:path],
              subvol: mount[:subvol].empty? ? nil : mount[:subvol], options: mount[:options].split(",")}
            if (directories = @mount_directories[mount[:path]])
              entry[:directories] = directories.map { |directory| directory.to_h.except(:site).compact }
            end
            entry
          end
          original = disk.partitions.fetch(partition[:num] - 1)
          explicit = !disk.preset || original.explicit_preset_label
          label = partition[:label] if explicit && !partition[:label].empty?
          if explicit && !partition[:fslabel].empty? && (disk.table == :mbr || !original.content.label.equal?(UNSET))
            fslabel = partition[:fslabel]
          end
          {name: partition[:name], fs: partition[:fs], label: label, fslabel: fslabel, mounts: mounts}
        end
        system_disk = partitions.any? { |partition| partition[:mounts].any? { |mount| mount[:path] == "/" } }
        {name: @devices.fetch(disk_index)[:name], is_system_disk: system_disk, partitions: partitions}
      end
    end

    private

    def add_disk(disk)
      name = identifier(disk.name, "disk name", disk.site)
      unique(@disk_names, name, "disk name", disk.site)
      device = if disk.device == :runtime
        "runtime"
      else
        path = absolute_path(disk.device, "device", disk.site)
        raise Invalid, "#{disk.site}: device must name an absolute whole-disk path" if path == "/"

        unique(@fixed_paths, path, "fixed device path", disk.site)
        path
      end
      max_partitions = disk.table == :gpt ? 128 : 4
      unless disk.partitions.length.between?(1, max_partitions)
        raise Invalid, "#{disk.site}: #{disk.table} disk #{name.inspect} requires 1 to #{max_partitions} partitions"
      end

      index = @devices.length
      @devices << {name: name, device: device, table: disk.table}
      names = {}
      total = 0
      disk.partitions.each_with_index do |partition, offset|
        number = offset + 1
        size = DotmDisk.size_in_mib(partition.size, partition.site)
        if size == :remaining
          root_before_home = disk.preset == :gpt_xfs && partition.name == :root &&
            number == disk.partitions.length - 1
          unless number == disk.partitions.length || root_before_home
            raise Invalid, "#{partition.site}: a :remaining partition must be last on disk #{name.inspect}"
          end
        else
          total += size
          raise Invalid, "#{partition.site}: total partition size on disk #{name.inspect} is too large" if total > MAX_MIB
        end
        part_name = identifier(partition.name, "partition name", partition.site)
        unique(names, part_name, "partition name on disk #{name.inspect}", partition.site)
        begin
          add_partition(disk, index, partition, number, part_name, size.to_s)
        rescue Invalid => error
          raise Invalid, "#{error.message} (disk #{name.inspect}, partition #{part_name.inspect})"
        end
      end
    end

    def add_partition(disk, disk_index, partition, number, name, size)
      content = partition.content
      fs = content.kind
      raise Invalid, "#{content.site}: unsupported filesystem #{fs.inspect}" unless FS_LABEL_BYTES.key?(fs)

      type = optional(partition.type, fs == :swap ? :swap : :linux)
      unless %i[linux swap esp].include?(type)
        raise Invalid, "#{partition.site}: unsupported partition type #{type.inspect}"
      end
      if type == :esp && (disk.table != :gpt || fs != :vfat)
        raise Invalid, "#{partition.site}: an ESP requires GPT and a vfat (FAT32) filesystem"
      end
      if (type == :swap) != (fs == :swap)
        raise Invalid, "#{partition.site}: swap partition type and content must be used together"
      end

      label, fslabel = labels(disk.table, partition)
      index = @partitions.length
      @partitions << {disk: disk_index, num: number, name: name, size: size, type: type,
        label: label, fs: fs, fslabel: fslabel}
      options = mount_options(content.options, fs, content.site)
      if fs == :swap
        @mounts << {part: index, path: "none", subvol: "", options: options, store: 0}
      elsif fs == :btrfs
        add_btrfs(content, index, name, options)
      else
        unless content.snapshots.equal?(UNSET)
          raise Invalid, "#{content.site}: Snapper requires Btrfs"
        end
        unless content.mountpoint.equal?(UNSET)
          path = absolute_path(content.mountpoint, "mountpoint", content.site)
          if type == :esp && path == "/"
            raise Invalid, "#{content.site}: ESP cannot be mounted at /"
          end
          add_mount(index, path, "", options, 0, content.site)
          add_directories(path, options, content.directories)
        end
      end
    end

    def labels(table, partition)
      content = partition.content
      label = optional(partition.label, "")
      if !partition.label.equal?(UNSET)
        label = label_string(label, table == :gpt ? "GPT partition label" : "volume label", partition.site)
        if table == :gpt
          unless label.length <= 36 && label.each_codepoint.all? { |cp| cp <= 0xffff }
            raise Invalid, "#{partition.site}: GPT partition label must fit in 36 BMP characters"
          end
          if label.include?('"')
            raise Invalid, "#{partition.site}: GPT partition label cannot contain a double quote"
          end
          unique(@partition_labels, label, "GPT partition label", partition.site)
        end
      end

      volume = optional(content.label, label)
      if table == :mbr && !partition.label.equal?(UNSET) && volume != label
        raise Invalid, "#{content.site}: MBR partition and filesystem labels must agree"
      end
      unless partition.label.equal?(UNSET) && content.label.equal?(UNSET)
        volume = label_string(volume, "filesystem label", content.site)
        max = FS_LABEL_BYTES.fetch(content.kind)
        if volume.bytesize > max
          raise Invalid, "#{content.site}: #{content.kind} volume label exceeds #{max} bytes"
        end
        if content.kind == :vfat && (!/\A[A-Z0-9 _-]+\z/.match?(volume) || volume == "NO NAME")
          raise Invalid, "#{content.site}: FAT label requires uppercase ASCII letters, digits, spaces, _ or - and cannot be \"NO NAME\""
        end
        unique(@filesystem_labels, volume, "filesystem label", content.site)
      end
      [table == :gpt ? label : "", volume]
    end

    def add_btrfs(content, index, name, options)
      subvolumes = content.subvolumes
      if subvolumes.empty?
        if content.mountpoint.equal?(UNSET)
          if snapshot_enabled?(content.snapshots)
            raise Invalid, "#{content.site}: Snapper requires a mounted Btrfs subvolume"
          end
          return
        end
        subvolumes = [Row.new(name: "@#{name}", path: content.mountpoint,
          snapshots: content.snapshots, directories: content.directories, site: content.site)]
      elsif !content.mountpoint.equal?(UNSET) || !content.snapshots.equal?(UNSET)
        raise Invalid, "#{content.site}: set mountpoint: and #{@snapshot_option} on subvolume declarations when using a Btrfs block"
      end

      names = {}
      subvolumes.each do |row|
        source = subvolume_name(row.name, row.site)
        unique(names, source, "Btrfs subvolume name in this filesystem", row.site)
        path = absolute_path(row.path, "mountpoint", row.site)
        add_mount(index, path, source, options, 0, row.site)
        add_directories(path, options, row.directories)
        add_snapshot(row.snapshots, index, path, names, options, row.site) if snapshot_enabled?(row.snapshots)
      end
    end

    def snapshot_enabled?(value)
      !value.equal?(UNSET) && value != false
    end

    def add_snapshot(policy, index, path, subvolumes, options, site)
      if options.split(",").include?("ro")
        raise Invalid, "#{site}: Snapper requires a writable source mount"
      end
      if path.match?(/["\\\x60$]/)
        raise Invalid, "#{site}: Snapper source mountpoint cannot contain double quotes, backslashes, backticks or dollar signs"
      end
      keys = %i[name snapshots_subvolume snapshots_mountpoint also_mount_at timeline keep min_age]
      policy = policy == true ? {} : DotmDisk.option_hash(policy, keys, "#{@snapshot_option} must be a boolean or options hash", site)

      default_name = {"/" => :root, "/home" => :home}[path]
      name = identifier(policy.fetch(:name, default_name), "Snapper configuration name", site)
      unique(@config_names, name, "Snapper configuration name", site)

      canonical_path = "#{path.delete_suffix('/')}/.snapshots"
      store_path = absolute_path(policy.fetch(:snapshots_mountpoint, canonical_path), "Snapper mountpoint", site)
      if store_path != canonical_path
        raise Invalid, "#{site}: Snapper snapshots_mountpoint: must be #{canonical_path.inspect} (use also_mount_at: for another path)"
      end
      store_name = subvolume_name(policy.fetch(:snapshots_subvolume, "@#{name}_snapshots"), site)
      unique(subvolumes, store_name, "Btrfs subvolume name in this filesystem", site)
      add_mount(index, store_path, store_name, options, 1, site)

      if policy.key?(:also_mount_at)
        extra_path = absolute_path(policy[:also_mount_at], "additional Snapper mountpoint", site)
        add_mount(index, extra_path, store_name, options, 1, site)
      end

      timeline = policy.fetch(:timeline, true)
      unless timeline == true || timeline == false
        raise Invalid, "#{site}: Snapper timeline: must be true or false"
      end
      if timeline == false && (policy.key?(:keep) || policy.key?(:min_age))
        raise Invalid, "#{site}: Snapper keep: and min_age: require timeline: true"
      end
      keep = KEEP.merge(DotmDisk.option_hash(policy.fetch(:keep, {}), KEEP.keys, "Snapper keep: expects a hash", site))
      keep.each { |period, value| snapshot_integer(value, "keep #{period}", site) }
      if keep.values.all?(&:zero?)
        raise Invalid, "#{site}: Snapper keep: requires at least one positive retention count"
      end
      age = snapshot_integer(policy.fetch(:min_age, 3600), "min_age", site)
      @snapshots << {name: name, source: path, store: store_path, timeline: timeline ? "yes" : "no",
        age: age, **keep}
    end

    def add_mount(index, path, subvol, options, store, site)
      unique(@mount_paths, path, "mountpoint", site)
      @mounts << {part: index, path: path, subvol: subvol, options: options, store: store}
    end

    def add_directories(mountpoint, options, directories)
      return if directories.nil? || directories.empty?

      if options.split(",").include?("ro")
        raise Invalid, "#{directories.first.site}: directories at #{mountpoint.inspect} require a writable filesystem"
      end

      declared = {}
      @mount_directories[mountpoint] = directories.map do |directory|
        path = utf8_string(directory.path, "directory path", directory.site)
        unless path == "." || (!path.empty? && path.split("/", -1).none? { |part| ["", ".", ".."].include?(part) } &&
            !path.match?(/\p{Cc}/))
          raise Invalid, "#{directory.site}: directory path must be '.' or a normalized relative path, found #{path.inspect}"
        end
        unique(declared, path, "directory path", directory.site)
        Directory.new(path: path, mode: directory.mode, owner: directory.owner,
          group: directory.group, site: directory.site)
      end
    end

    def check_directory_mounts
      @mount_directories.each do |mountpoint, directories|
        directories.each do |directory|
          relative = directory.path
          next if relative == "."

          path = "#{mountpoint.delete_suffix('/')}/#{relative}"
          while path != mountpoint
            if @mount_paths.key?(path)
              raise Invalid, "#{directory.site}: directory #{relative.inspect} crosses mount #{path.inspect} at #{@mount_paths.fetch(path)}"
            end
            path = File.dirname(path)
          end
        end
      end
    end

    def check_snapshot_paths
      @mounts.each do |mount|
        next unless mount[:store] == 1

        path = mount[:path]
        prefix = path == "/" ? "/" : "#{path}/"
        if path == "/"
          raise Invalid, "#{@mount_paths.fetch(path)}: a snapshot subvolume cannot be mounted at /"
        end
        occupied = @mount_paths.keys.find { |other| other != path && other.start_with?(prefix) }
        if occupied
          raise Invalid, "#{@mount_paths.fetch(occupied)}: #{occupied.inspect} overlaps the snapshot mount #{path.inspect} at #{@mount_paths.fetch(path)}"
        end
      end
    end

    def mount_options(value, kind, site)
      return "defaults" if value.equal?(UNSET)

      unless value.is_a?(Array)
        raise Invalid, "#{site}: mount_options: must be an array of strings"
      end

      groups = {}
      value.each do |option|
        unless option.is_a?(String) && (COMMON_OPTIONS.include?(option) || FS_OPTIONS[kind]&.match?(option))
          raise Invalid, "#{site}: unsupported #{kind} mount option #{option.inspect}"
        end
        key = case option.split("=", 2).first
        when "ro", "rw" then "read/write"
        when "noatime", "relatime", "strictatime" then "access time"
        when "compress", "compress-force" then "compression"
        when "ssd", "nossd" then "SSD policy"
        else option.split("=", 2).first
        end
        unique(groups, key, "mount option group", site)
      end
      explicit = value - ["defaults"]
      explicit.empty? ? "defaults" : explicit.join(",")
    end

    def absolute_path(value, label, site)
      path = utf8_string(value, label, site)
      if path == "/"
        return path
      end
      unless path.start_with?("/") &&
          path.delete_prefix("/").split("/", -1).none? { |part| ["", ".", ".."].include?(part) } &&
          !path.match?(/\p{Cc}/)
        raise Invalid, "#{site}: #{label} must be a normalized absolute path, found #{path.inspect}"
      end
      path
    end

    def subvolume_name(value, site)
      name = utf8_string(value, "subvolume name", site)
      unless name.bytesize.between?(1, 255) && /\A[A-Za-z0-9_@][A-Za-z0-9_@.-]*\z/.match?(name)
        raise Invalid, "#{site}: expected a single Btrfs subvolume name, found #{name.inspect}"
      end
      name
    end

    def label_string(value, kind, site)
      label = utf8_string(value, kind, site)
      if label.empty? || label.match?(%r{[\\/\p{Cc}]|\A[[:space:]]|[[:space:]]\z})
        raise Invalid, "#{site}: invalid #{kind} #{label.inspect}"
      end
      label
    end

    def identifier(value, kind, site)
      name = value.is_a?(Symbol) ? value.to_s : value
      unless name.is_a?(String) && name.bytesize <= 255 && /\A[a-z][a-z0-9_-]*\z/.match?(name)
        raise Invalid, "#{site}: #{kind} must match [a-z][a-z0-9_-]*, found #{value.inspect}"
      end
      name
    end

    def utf8_string(value, kind, site)
      raise Invalid, "#{site}: #{kind} must be a string, found #{value.inspect}" unless value.is_a?(String)

      utf8 = value.encode(Encoding::UTF_8)
      raise Invalid, "#{site}: #{kind} must contain valid UTF-8" unless utf8.valid_encoding?

      utf8
    rescue EncodingError
      raise Invalid, "#{site}: #{kind} must contain valid UTF-8"
    end

    def unique(index, value, kind, site)
      previous = index[value]
      raise Invalid, "#{site}: duplicate #{kind} #{value.inspect} (first declared at #{previous})" if previous

      index[value] = site
    end

    def snapshot_integer(value, field, site)
      unless value.is_a?(Integer) && value.between?(0, 2**31 - 1)
        raise Invalid, "#{site}: Snapper #{field} expects a nonnegative integer up to #{2**31 - 1}"
      end
      value
    end

    def optional(value, fallback)
      value.equal?(UNSET) ? fallback : value
    end
  end
end
