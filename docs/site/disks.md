# 磁盘布局、挂载与 Snapper

先在有 dotm 和 Ruby 的管理机生成脚本，再用 U 盘等介质带到离线安装环境。现场可盘点硬盘、重建布局、挂载及导出 fstab。启用 Snapper 时，同一脚本能在新系统落盘后离线安装它。日常 `dotm plan` 和 `dotm apply` 使用同一份声明管理已存在的文件系统挂载。

> [!DANGER]
> `provision` 会重新分区并格式化指定整盘，旧文件与快照会丢失。先把需要保留的数据备份到其他盘。每次对照现场型号、容量和盘符核实选盘。

## 声明主机的布局

用 `hosts/lab/disks.rb` 保存 `lab` 的磁盘布局。下面的快照示例使用新版 DSL。在 `hosts/lab.rb` 或 `hosts/lab/host.rb` 的首条有效语句写 `dsl 2`。独立布局继承主机版本。

```ruby
# hosts/lab/disks.rb
disk :system, device: :runtime, preset: :gpt_btrfs,
  snapshots: { root: true, home: true }
```

也可以把磁盘语句写在主机配置的顶层 `disks` 块中。内联和独立文件二选一。

```ruby
# hosts/lab.rb
dsl 2
default_user "alice"

disks do
  disk :system, device: "/dev/vda", preset: :gpt_xfs
end
```

`device: :runtime` 要求在现场显式绑盘。硬件固定时，直接写整盘绝对路径，例如 `/dev/vda` 或 `/dev/disk/by-id/…`。非稳定盘符在不同机器或重启后可能变化，请每次检查解析结果。文件系统或分区的别名可能在重建时消失，建议选用指向整块盘且重建后仍有效的别名。

### 安装盘预设

<!--@include: ../spec/disks.md#disk-presets-->

安装盘的 Btrfs 预设默认有四个同级子卷。

| 子卷 | 挂载点 |
| --- | --- |
| `@root` | `/` |
| `@home` | `/home` |
| `@log` | `/var/log` |
| `@cache` | `/var/cache` |

要让 `/home` 成为 `@root` 内的普通目录，可用 `preset: :gpt_btrfs, home: false`。

要为 XFS 的 `/home` 分配独立容量，在预设中指定大小。

```ruby
disk :system, device: :runtime, preset: :gpt_xfs,
  home: true, home_size: "200GiB"
```

GPT 系统盘预设默认把 ESP 挂载到 `/boot`，供 Arch 原生内核和 initramfs 使用。给已有的 `/efi` 布局重新生成脚本时，显式设置 `esp: { mountpoint: "/efi" }`。从 `fstab` 取得真实 UUID，引导配置需要指定 Btrfs 根时用 `root=UUID=<ROOT 的 UUID> rootflags=subvol=@root`。使用独立磁盘脚本时，由你的装机流程安装和更新引导器。[完整 LiveCD 安装器](./install.md)要求 ESP 挂载到 `/boot`，并安装及验证原生 systemd-boot。

### 独立配置根和家目录快照

<!--@include: ../spec/disks.md#disk-snapper-presets-->

例如，根目录按时间线自动创建快照，家目录只启用手动快照。

```ruby
disk :system, device: :runtime, preset: :gpt_btrfs,
  snapshots: {
    root: { timeline: true, keep: { hourly: 6, daily: 7, weekly: 4 } },
    home: { timeline: false }
  }
```

Snapper 能查看、比较快照和恢复文件。根和家目录使用各自的快照历史。保留数不保证快照总大小，重要数据仍需另行备份。Btrfs 的显式根子卷路径会影响启动时的选择，`snapper rollback` 无法替代引导和子卷恢复流程。

### 手写分区与自定义快照存储

下例是一块独立数据盘，可以与上述任一安装盘布局一起用。XFS 系统盘也可以搭配启用 Snapper 的 Btrfs 数据盘。

```ruby
# 添加到 hosts/lab/disks.rb
disk :data, device: :runtime do
  gpt do
    partition :projects, size: :remaining, label: "PROJECTS" do
      filesystem :btrfs, label: "DATA", mount_options: ["compress=zstd:3"] do
        subvolume "@projects", mountpoint: "/srv/projects",
          snapshots: {
            name: :projects,
            snapshots_subvolume: "@project_history",
            also_mount_at: "/history/projects",
            keep: { daily: 14 }
          }
      end
    end
  end
end
```

分区表中看到的是 `PARTLABEL=PROJECTS`，文件系统卷标为 `LABEL=DATA`。`@project_history` 挂在 `/srv/projects/.snapshots`，也可从 `/history/projects` 访问同一组快照。标准的 `.snapshots` 路径由源的挂载点推得，Snapper 从该路径读写，不能替换为其他位置。手写布局同样可用全套设置和离线安装。其他分区类型和语法见[磁盘声明规范](https://github.com/xingjianxu/dotm/blob/master/docs/spec/disks.md#disk-dsl)。

<!--@include: ../spec/disks.md#disk-snapper-options-->

## 日常管理已格式化的数据盘

从 dotm 安装器装机的主机可沿用原来的 `disks`。已有 Arch 主机可只声明需要管理的数据盘，并为每个分区指定实际且唯一的文件系统卷标或 GPT 分区标签。下例按文件系统卷标 `ARCHIVE` 选择一个 ext4 分区。

```ruby
# hosts/lab/disks.rb
disk :archive, device: :runtime do
  gpt do
    partition :data, size: :remaining do
      filesystem :ext4, label: "ARCHIVE", mountpoint: "/srv/archive",
        mount_options: ["noatime"]
    end
  end
end
```

在配置工作区运行 `dotm plan --host lab` 查看 fstab 变化和待启动的挂载，确认后运行 `dotm apply --host lab`。目标端通过 `dotm.socket` 读取需要特权的实盘信息。挂载点首次自动挂载时须为空目录或尚未创建。嵌套挂载先应用父盘，再在已挂载的父文件系统中检查和应用子挂载。配置里为同一路径另写 mount/automount 或同时管理整个 `/etc/fstab` 会报错。

修改已挂载受管文件系统的挂载选项时，交互终端会列出受影响挂载点与选项差异并询问是否重新挂载。确认后在新配置写入并重载完成后执行 remount 并核对实际挂载状态；选择跳过、无交互终端未传开关，或传入 `--remount=never` 时保留持久配置并提示待重新挂载的挂载点。自动化场景可用 `--remount=always` 或 `--remount=never` 跳过询问。设备来源、文件系统类型或 Btrfs 子卷变更时需要单独处理。移除数据盘声明会清除受管条目，当前挂载可由操作员手动卸载。撤回整个磁盘声明时，系统盘行和手工行会保留。详细规则见[磁盘规范](https://github.com/xingjianxu/dotm/blob/master/docs/spec/disks.md#daily-fstab)。

## 在挂载后创建目录 {#disk-directories}

在手写 ext4、XFS 或 Btrfs 挂载块内使用 `directory`。路径 `"."` 表示挂载后可见的文件系统根目录，其他相对路径表示挂载点下的目录。Btrfs 多子卷布局把 `directory` 写在对应的 `subvolume` 块内。

<!--@include: ../spec/disks.md#disk-directories-example-->

一次 `dotm apply` 便可挂载已格式化的盘、设置根目录属性并创建子目录。未挂载时，`plan` 会列出挂载后待检查的目录。挂载成功后，每次应用会修正显式声明的权限和归属。已有数据以及撤回声明后的目录都会保留。需要分区和格式化时，先单独执行整盘初始化。目录声明也适用于完整安装和裸盘镜像的延迟分区首启。详见[挂载后的目录规则](https://github.com/xingjianxu/dotm/blob/master/docs/spec/disks.md#disk-directories)。

## 在本机分区和格式化 {#local-provision}

在待操作的 Arch 主机上进入配置工作区。`--host lab` 选择该工作区的逻辑主机。下例假设 `archive` 声明了 `device: :runtime`。请用核对后的整盘设备路径替换示例中的 `/dev/vdb`。固定设备路径盘省略 `--device`。

```bash
dotm disk provision archive -H lab --device archive=/dev/vdb --dry-run
```

本机启用了 `dotm.socket` 且当前账号属于 `dotm` 组时，可以直接运行。预览会显示实际设备、已有签名、拟写入的分区及缺少的文件系统工具。确认盘上原数据和快照可以清除，再在控制终端执行并输入 `y`。

```bash
dotm disk provision archive -H lab --device archive=/dev/vdb
```

命令直接创建分区、文件系统和声明中的 Btrfs 子卷。若本机已有安装器绑定，成功后会更新该逻辑盘的分区标识。接着可以用日常 `dotm plan`、`dotm apply` 预览和管理新文件系统的挂载。[本机整盘初始化规范](https://github.com/xingjianxu/dotm/blob/master/docs/spec/disks.md#local-provision)

## 准备脚本

### 准备离线包

为一批采用相同 Arch x86_64 基线的机器准备一份包集。选用该批机器实际使用的基础系统和同一日期的签名仓库快照。`/srv/arch/base` 是基线目录，包含已安装包数据库、Pacman 仓库配置及受信任的包签名密钥环。在可信 Arch 打包环境中以 root 运行。打包工具核验签名，并用隔离的网络命名空间检查本地安装事务。基线应有已初始化的 Pacman 密钥环。

```bash
dotm disk prepare-packages --arch-root /srv/arch/base --output ./arch-packages
```

包集包含 Snapper、Btrfs 工具及需要补装的依赖、软件包签名和版本清单。基础软件应与装机时使用的版本匹配。离线目标机最终用新系统里的 pacman 和密钥环验证这些包。期望版本或密钥环不一致时，先检查所选基线与装机介质。未启用 Snapper 可跳过备包。

### 从工作区生成

把包目录放到运行 dotm 的管理机上，在配置工作区中为 `lab` 生成脚本。

```bash
dotm disk script -H lab --arch-packages ./arch-packages
```

未启用 Snapper 时省略 `--arch-packages`。脚本默认写入当前目录的 `disk-lab.sh`。需要另选路径时用 `--output` 指定新文件。生成器不会查询目标设备，管理机上无需存在所声明的设备路径。已有脚本不会被覆写。检查新文件和生成时报告的 SHA-256，通过可信渠道传给目标机。

## 在离线安装环境重建硬盘

安装环境需要 Bash、磁盘工具及相应的文件系统工具。先核对脚本列出的需求。下例假设 `list` 的实际输出确认 `/dev/vdb` 是要清空的系统盘。需要保留现有分区、HOME 或快照时，使用下文的 `reinstall`。单独对数据盘执行 `provision` 会清除该盘的全部分区和内容。

```bash
bash ./disk-lab.sh requirements
bash ./disk-lab.sh list
bash ./disk-lab.sh plan system --device system=/dev/vdb
```

在 root 控制终端，根据核对后的设备路径操作。只有确定放弃原数据时才运行下列命令，并按提示输入 `y` 确认。

```bash
bash ./disk-lab.sh provision system --device system=/dev/vdb
```

再把该主机的全部声明挂载到安装根。主机级命令在有多个现场选盘时需要给出所有映射。固定路径盘不用提供 `--device`。

```bash
bash ./disk-lab.sh mount --root /mnt --device system=/dev/vdb
bash ./disk-lab.sh fstab --root /mnt --device system=/dev/vdb
```

`fstab` 输出的路径属于新系统，例如 `/home/.snapshots`，不会含 `/mnt` 前缀。可独立导出并合并到 `/mnt/etc/fstab`。确认导出成功后再写入配置，避免直接重定向覆盖已有文件。

## 重装并保留现有数据

布局匹配时，`reinstall` 默认只重建根。独立的 `/home`、ESP 和通过身份校验的快照存储可以保留。若 `/home` 位于根文件系统内，重建根会清除它。先预览，并比对实际路径、容量、序列号、卷 UUID 和选择范围。

```bash
bash ./disk-lab.sh reinstall --plan --preserve-data \
  --device system=/dev/vdb --device data=/dev/vdc
```

确认后使用 LiveCD 上的新状态目录执行，并按提示为每块将发生擦除的盘输入 `y` 确认。需要核对已知的目标账号时，可附加例如 `--home-owner alice=1000:1000`。

```bash
bash ./disk-lab.sh reinstall --state /run/dotm-lab-reinstall --preserve-data \
  --device system=/dev/vdb --device data=/dev/vdc
```

此例假设声明了名为 `data` 的动态设备。没有声明该盘时，省略对应的 `--device`。如需清除 `data` 整盘，使用 `--format-data data`。若只想格式化其 `projects` 分区，同时加上 `--rebuild data/projects`。分区或子卷重建仍须经过对应盘的最终确认。

完成磁盘阶段后，使用前文的 `mount` 和 `fstab`，再安装新基础系统。若保留了 Snapper 历史，向下面的 `setup` 传入 `--reinstall-state /run/dotm-lab-reinstall` 重新登记经本轮验证的身份。

中断后卸载安装目标，用原绑定、原保护路径、原状态目录和 `--resume` 继续。脚本重新核对原确认、保留 HOME 的属主、旧包库和可能遮蔽内容的挂载点，并跳过已完成回读的操作。某项写入如果在回读确认前中断，脚本会在开始新写入前报告该项。

<!--@include: ../spec/disks.md#disk-reinstall-options-->

## 安装基础系统并配置 Snapper

按已有的离线安装流程将基础 Arch、持久化的 pacman 数据库与密钥环装入 `/mnt`。当启用 Snapper 时，预览并执行安装设置。

```bash
bash ./disk-lab.sh setup --root /mnt --device system=/dev/vdb --write-fstab --plan
bash ./disk-lab.sh setup --root /mnt --device system=/dev/vdb --write-fstab
```

`--plan` 预览设置，有冲突时可在写入前停下。`--write-fstab` 明确允许把挂载条目合并到新系统的 fstab，保留无关条目。已手工安装 fstab 时可省略这个选项，让脚本验证现有内容。

`setup` 在安装根内使用 pacman 校验并安装随附的签名包，注册每个 Snapper 源，按策略启用定时器。开启的定时器在新系统启动后运行。已有非空快照仓库无法确认归属时，脚本停止，避免新策略清理未知历史。如果包安装后配置失败，修复报告的冲突后单独重跑 `setup`。

完成所需引导配置后卸载安装根。

```bash
bash ./disk-lab.sh unmount --root /mnt --device system=/dev/vdb
```

装好启动后，用 `sudo snapper list-configs` 查看启用的配置，用 `sudo snapper -c root list` 或 `sudo snapper -c home list` 查看相应历史。

### 离线启动后检查定时快照

如果启动镜像启用了 `systemd-time-wait-sync.service`，完全断网时它可能继续等待同步，使每小时运行的 `snapper-timeline.timer` 延后激活。清理定时器使用相对计时。`setup` 沿用 Arch 软件包的定时器和主机现有的校时策略。[systemd 定时器依赖](https://www.freedesktop.org/software/systemd/man/latest/systemd.timer.html#Default%20Dependencies)

核对系统时间和硬件时钟（RTC），再检查等待同步的服务与时间线定时器状态。

```bash
timedatectl
systemctl status systemd-time-wait-sync.service snapper-timeline.timer
```

按主机的校时策略处理。等待期间如需立即留下一个根快照，可以运行 `sudo snapper -c root create --description "offline checkpoint"`。将 `root` 换成已启用的其他配置名即可。

<!--@include: ../spec/disks.md#disk-target-cli-->
