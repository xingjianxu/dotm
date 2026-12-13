# 主机磁盘布局与离线安装

磁盘 DSL 描述整盘重建时的分区、文件系统、挂载点和 Snapper 策略。执行顺序由用户决定。`dotm disk generate` 在发起端求值并输出独立的 Bash 文件。普通构建、部署预览和应用跳过磁盘块，也不从固定路径加载独立磁盘文件。配置包和普通应用的资源清单不包含这些声明。目标机可断网运行生成脚本，无需 dotm、Ruby 或原工作区。

<a id="disk-entry"></a>

## 主机入口

| 入口 | 写法 |
| --- | --- |
| `hosts/<host>/disks.rb` | 直接写 `disk` 声明。单文件与目录式主机都使用这个配套文件路径。 |
| `hosts/<host>.rb` 或 `hosts/<host>/host.rb` | 在已有主机入口的顶层放一个字面 `disks do … end` 块。 |

独立文件与内联块互斥。多个内联块或同名的两种主机入口构成冲突。磁盘生成只求值所选入口的磁盘声明。块内能用 `host_id` 和 Ruby 局部变量。磁盘上下文的 `include_file` 按工作区根目录解释相对路径。内联块不继承块外变量，且普通构建仍要求整份主机文件能通过 Ruby 语法解析。

## 发起端命令

<!-- #region disk-author-cli -->

| 命令 | 行为 |
| --- | --- |
| `dotm disk generate --host <名称> [--output <脚本>] [--arch-packages <目录>]` | 读取指定主机的布局，默认在当前目录生成 `disk-<名称>.sh`。启用 Snapper 时必须传入离线包目录。 |
| `dotm disk prepare-packages --arch-root <目录> --output <目录>` | 为匹配的 Arch Linux x86_64 基础系统准备带签名的 Snapper 软件包集。 |

<!-- #endregion disk-author-cli -->

生成命令沿用当前目录向上查找工作区和 `repo` 回退规则。`--host` 必须显式指定，生成端不探测所声明的设备。默认路径和 `--output` 指定的路径都必须是新文件。发起端从受信任的 Ruby 配置生成脚本，在可信通道另行核对输出 SHA-256 后再传入安装环境。脚本内的包摘要可发现损坏。

<a id="disk-dsl"></a>

## 磁盘与分区 DSL

`disk :system, device: :runtime, preset: :gpt_btrfs` 声明一块逻辑盘。盘名在主机内唯一，匹配 `[a-z][a-z0-9_-]*`。在 `device:` 中指定绝对路径，例如 `/dev/vda`、`/dev/nvme0n1` 或 `/dev/disk/by-id/…`。脚本在目标端解析路径及符号链接，要求指向整盘块设备。固定路径不得被运行参数覆盖。选用 `:runtime` 时，由用户运行脚本时用 `--device system=/dev/vda` 绑定。禁止两个逻辑盘绑定同一个实际设备。

### 安装盘预设

<!-- #region disk-presets -->

| 预设 | ESP | 根分区 | `/home` |
| --- | --- | --- | --- |
| `:gpt_xfs` | 1 GiB FAT32，默认挂载 `/boot` | XFS，挂载 `/` | 默认位于 ROOT 内，`home: true` 时使用独立 XFS 分区 |
| `:gpt_btrfs` | 1 GiB FAT32，默认挂载 `/efi` | Btrfs，子卷 `@root` 挂载 `/` | 默认挂载 `@home`，`home: false` 时位于 `@root` 内 |
| `:mbr_xfs` | 无 | 一个 XFS 主分区，挂载 `/` | 位于 ROOT 内 |

每台主机至多用一个安装盘预设，其余盘可手写。根分区占剩余空间，文件系统卷标固定为 `ROOT`。GPT 根分区的 `PARTLABEL` 也为 `ROOT`。GPT 的 ESP 固定在第一分区，默认 FAT 卷标及 `PARTLABEL` 都为 `ESP`，使用 `umask=0077`。可用 `esp: { size: "2GiB", mountpoint: "/boot", label: "BOOT" }` 改变大小、挂载点和两个标签。GPT 预设不接受 `esp: false`。MBR 预设省略 `esp:` 或设为 `false`。

`home:` 仅两个 GPT 预设支持，取值为 `true` 或 `false`。`:gpt_xfs` 的 `home: true` 必须用 `home_size:` 给出固定大小，支持正整数 MiB 和带 `MiB` 或 `GiB` 后缀的字符串。HOME 位于 ROOT 之后，分区和文件系统的标签均为 `HOME`。脚本先从 GPT 可用空间中扣除 ESP 和 HOME，按 1 MiB 对齐 HOME 起点，余下空间分给 ROOT。`plan` 和 `provision` 在写盘前检查所有分区是否足以容纳所选文件系统，两个 XFS 分区各至少需要 300 MiB。`home_size:` 仅用于启用独立 HOME 的 XFS 预设。

<!-- #endregion disk-presets -->

`:gpt_btrfs` 默认创建同级的 `@root`、`@home`、`@log` 和 `@cache`，分别挂载在 `/`、`/home`、`/var/log` 和 `/var/cache`。这些子卷共享 ROOT 分区的空间，默认统一用 `compress=zstd:3`。显式根子卷选项为 `subvol=@root`。引导器如需内核启动参数，使用导出时取得的实际根 UUID 组成 `root=UUID=<UUID> rootflags=subvol=@root`。将普通内核与 initramfs 放在 ESP 时，将预设 ESP 挂到 `/boot`。仅把 UKI 放在 ESP 时可保留 `/efi`。根快照不包含 ESP。显式 `subvol=` 在启动时继续选中固定子卷名，单独调用 `snapper rollback` 无法使系统自动选中新子卷启动。

### 手写布局

```ruby
# hosts/storage/disks.rb
disk :storage, device: :runtime do
  gpt do
    partition :swap, size: "4GiB", type: :swap, label: "SWAP" do
      swap
    end

    partition :data, size: :remaining, label: "LINUX-DATA" do
      filesystem :xfs, label: "DATA", mountpoint: "/data"
    end
  end
end
```

- `disk` 选 `preset:` 或显式块。显式块选一个 `gpt` 或 `mbr`，按 `partition` 顺序编号。`size:` 接受以 MiB 计的正整数、带 `MiB` 或 `GiB` 后缀的字符串，或仅末尾分区可用的 `:remaining`。GPT 最多 128 个分区，MBR 最多四个主分区，超出介质可寻址范围时停止。
- `type:` 按 Linux 数据、交换区或 ESP 描述用途。缺省为 `:linux`，声明 `swap` 时推导为 `:swap`。ESP 用 `type: :esp` 和 `filesystem :vfat`，仅可在 GPT 声明。FAT 固定使用 FAT32，手写 GPT 可省略 ESP。
- 支持 `filesystem :xfs`、`:btrfs`、`:ext4`、`:vfat` 和独立的 `swap`。分区块中只能指定一种。`mountpoint:` 为系统内的绝对路径。`mount_options:` 为该文件系统支持的挂载选项数组。路径重叠检查以明确的父子挂载及唯一目标为准，禁止路径穿越以及在快照存储路径下配置其他用途。
- GPT 的 `partition label:` 设置 `PARTLABEL` 并默认传给文件系统或交换区卷标。`filesystem label:` 或 `swap label:` 可以只覆盖内容卷标。上例的 `PARTLABEL=LINUX-DATA`，`LABEL=DATA`。MBR 无 `PARTLABEL`，两个声明同时传标签时须相同。省略后不自动为手写布局命名。
- 按最终用途校验标签的编码、字符与长度，无损保留输入。文件系统卷标和 GPT 分区名分别检查主机内唯一性。长度上限依格式工具而定。XFS 为 12 字节，FAT 为 11 字节且仅接受大写 ASCII 字母、数字、空格、下划线和短横线，ext4 为 16 字节，Btrfs 为 255 字节，swap 为 15 字节。GPT 分区名最多 36 个 Unicode 基本平面字符。运行脚本用设备和分区关系定位，导出挂载表用文件系统 UUID。
- 多个 Btrfs 子卷可在同一 `filesystem :btrfs do … end` 内用 `subvolume "@名称", mountpoint: "/绝对路径"` 声明。单挂载简写 `filesystem :btrfs, mountpoint: …` 始终使用 `@<分区逻辑名>`。两种写法互斥。挂载选项在文件系统内统一传递，子卷路径由脚本附加。用户不传 `subvol=` 或 `subvolid=`。

常用挂载选项有 `ro`、`rw`、`noatime`、`relatime`、`strictatime`、`nodev`、`nosuid`、`noexec`。Btrfs 支持 `compress=` 或 `compress-force=`（zstd、zlib 或 lzo）、`discard`、`discard=async`、`discard=sync`、`space_cache=v2`、`ssd`、`nossd`。XFS、ext4 支持 `discard`。FAT 支持八进制 `umask=`、`fmask=`、`dmask=`。同类选项只选一个，例如 `ro` 和 `rw`。启用 Snapper 的源必须可写。

<a id="disk-snapper"></a>

## Snapper 源与策略

<!-- #region disk-snapper-presets -->

`:gpt_btrfs` 可对 `@root`、`@home` 分别启用 Snapper。省略或 `snapper: false` 时都关闭，`snapper: true` 仅开启根快照。

| 配置名 | 启用选项 | 源子卷 | 存储子卷 | 快照挂载点 |
| --- | --- | --- | --- | --- |
| `root` | `snapper: { root: true }` | `@root` | `@root_snapshots` | `/.snapshots` |
| `home` | `snapper: { home: true }` | `@home` | `@home_snapshots` | `/home/.snapshots` |

双开用 `snapper: { root: true, home: true }`。两份存储与各自的源同在 ROOT 文件系统，按需创建并共享容量。启用 Snapper 不增加物理分区。Btrfs 根快照包含 `@root` 中的系统文件和默认 pacman 数据库，`home: false` 时也包含其中普通 `/home` 目录的数据。独立的 `@home`、`@log`、`@cache` 子卷不在根快照中。设置 `home: false` 时，`snapper` 中的 `home` 只能省略或设为 `false`。

<!-- #endregion disk-snapper-presets -->

手写 Btrfs 源在 `subvolume` 或单挂载的 `filesystem :btrfs` 上声明 `snapper:`。其他文件系统不能作为该功能的快照源。选项也可用于独立 Btrfs 数据盘，无需使用安装盘预设。

<!-- #region disk-snapper-options -->

| 选项 | 规则 |
| --- | --- |
| `name:` | 手写配置在主机内唯一，匹配 `[a-z][a-z0-9_-]*`。挂载到 `/` 或 `/home` 时默认 `root` 或 `home`，其他位置需显式指定。预设固定配置名。 |
| `snapshots_subvolume:` | 手写布局默认 `@<配置名>_snapshots`，可改为同一 Btrfs 文件系统顶层的其他单级名称。不能复用源、其他子卷或另一磁盘。 |
| `snapshots_mountpoint:` | 默认为源挂载点之下的 `.snapshots`。显式指定时必须与默认路径一致，这是 Snapper 查找快照的位置。 |
| `also_mount_at:` | 手写布局的可选额外访问路径。同一个 UUID 和子卷多挂载一次，只有一份快照数据。 |
| `timeline:` | 默认 `true`，开启自动创建和清理时间线快照。设为 `false` 时仍可手动创建快照。 |
| `keep:` | 字段为 `hourly`、`daily`、`weekly`、`monthly`、`quarterly`、`yearly`，默认依次为 `6`、`7`、`4`、`0`、`0`、`0`。逐项覆盖，值为非负整数，至少一项非零。 |
| `min_age:` | 时间线快照清理最小年龄，默认 `3600` 秒，非负整数。 |

预设的 `root:` 和 `home:` 分别支持布尔值或含 `timeline:`、`keep:`、`min_age:` 的策略对象。`timeline: false` 时不能设置 `keep:`、`min_age:`。快照存储根目录权限为 `root:root` 和 `0700`。快照数量策略不保证磁盘用量。

<!-- #endregion disk-snapper-options -->

两个源有独立快照历史，既不是同一时点的备份，也不能代替异盘备份。格式化根分区会删除两个快照子卷及历史。需要在已装系统中暂停自动快照时，保留声明、改为 `timeline: false` 并重跑 `setup`。从新脚本中移除声明不会撤回既有 Snapper 配置和软件。

<a id="disk-script"></a>

## 安装环境的 Bash 命令

<!-- #region disk-target-cli -->

| 子命令 | 行为 |
| --- | --- |
| `requirements` | 列出本脚本各阶段所需工具。 |
| `list` | 列出设备和占用等现场信息。 |
| `plan [<逻辑盘名>]` | 预览设备、分区、格式、子卷、挂载及缺失依赖，不写盘。 |
| `provision <逻辑盘名>` | 交互确认后清除原布局，重建且仅重建指定整盘。 |
| `mount --root <目录>` | 核对布局，按父子顺序把已创建的文件系统和子卷挂载到安装根。 |
| `fstab [--root <目录>]` | 将 UUID 挂载与 swap 条目写到标准输出。使用 `--root` 时校验实际挂载，导出路径仍是系统内路径。 |
| `setup --root <目录> [--plan] [--write-fstab]` | 在已安装基础 Arch 的挂载根内预览或执行 Snapper 安装与配置。仅显式传入 `--write-fstab` 时合并 `/etc/fstab`。 |
| `unmount --root <目录>` | 核对来源，逆序卸载匹配的挂载。 |

现场选盘用 `--device 名称=/dev/路径`。主机级命令要求绑定每块现场选盘，可重复使用该选项。点名预览或重建只需绑定相关盘。固定路径设备不传该选项。

<!-- #endregion disk-target-cli -->

挂载、导出、预览、清盘和设置操作需要 root。`requirements` 无此要求。`list` 以当前权限读取可见字段。安装环境按布局和操作分别依赖 Bash、coreutils、util-linux 的块设备及挂载工具、对应的 `mkfs.*` 或 `mkswap`。Btrfs 子卷另需 `btrfs`。从 `requirements` 检查安装介质中的命令。含 Snapper 时从工具清单核对 `base64`、`sha256sum`、`arch-chroot`、支持挂载与网络隔离的 `unshare` 以及 `systemctl` 等命令。安装根内还需能运行 `pacman`、`gpg` 与 `bsdtar`。

`provision` 必须重做只读预检并在控制终端确认。输入提示显示的 `ERASE <主机>/<逻辑盘名> <解析后的设备路径>`。无法确认身份或占用时停止。目标保护包括只读、系统和安装介质、脚本所在盘、挂载、活动交换区和相关块设备映射。分区边界通过实际容量和逻辑扇区计算，开始写入前检查工具及输入。脚本取得互斥锁并复核设备别名、设备号和内核磁盘序号，写入后通过内核报告的分区关系和实盘回读核对结果。

清除签名与格式化会丢失原数据，不能替代安全擦除。写入中断后停止并报告，重新运行 `provision` 会再次重建整盘。普通挂载命令不补建缺失子卷或退回顶层。失败时只清理该次新增的挂载。卸载前检查来源及未声明的子挂载。挂载与设置拒绝用正在运行的系统 `/` 作为安装根。

`fstab` 单独导出时不写配置文件。未挂载时可读取实盘分区和卷 UUID，子卷路径取自声明。需要确认子卷时在挂载后用 `fstab --root /mnt`。重定向保存时先写入新临时文件，成功再合并进原配置。

<a id="disk-offline-setup"></a>

## 离线包与安装后的配置

`prepare-packages` 在 Arch x86_64 打包环境中运行，读取同一批装机所用基础系统的本地 pacman 包数据库、配置和受信任的密钥环。将基线的仓库设成同日期的锁定仓库快照或本地镜像。系统已装版本以 `--arch-root` 为准。包集包括 `manifest.json`、`.pkg.tar.zst` 和对应 `.sig`，并记录基础系统需要满足的版本。打包阶段以 root 运行，使用 `pacman`、`pacman-conf`、`vercmp`、`curl`、`gpg` 和支持网络隔离的 `unshare`。使用隔离的工作数据库和密钥环副本，避免修改基础系统。基线已有相同版本的 Snapper 和 Btrfs 工具时，包集可只含清单。生成器嵌入包集。未启用 Snapper 的脚本没有包载荷。

在安装根落盘并挂载基础 Arch、pacman 和可信密钥环后才运行 `setup`。`--plan` 校验挂载、软件包与目标版本和拟写入的配置。实际安装使用新系统的 pacman、本地包文件和目标信任链，强制验证包签名。软件包事务在隔离的网络和挂载命名空间内运行。缺包、版本或签名不符时停止。已经安装正确版本可跳过安装。

每个源生成 `/etc/snapper/configs/<名称>`，其中 `SUBVOLUME` 为目标系统内源路径，`FSTYPE="btrfs"`。Snapper 在源目录下的 `.snapshots` 找到预建的快照子卷。脚本合并 `/etc/conf.d/snapper` 的 `SNAPPER_CONFIGS`，并验证 Snapper 能读取新配置。至少一个时间线源开启时，在新系统启用 `snapper-timeline.timer` 和 `snapper-cleanup.timer`。定时器共享，各源的策略仍然独立。安装阶段不启动它们。

离线启动时，已启用的 `systemd-time-wait-sync.service` 若仍在等待同步，可能延迟使用 `OnCalendar=hourly` 的 `snapper-timeline.timer` 激活。`snapper-cleanup.timer` 使用相对计时。`setup` 保留系统校时策略，沿用软件包的定时器定义。[systemd 定时器依赖](https://www.freedesktop.org/software/systemd/man/latest/systemd.timer.html#Default%20Dependencies) · [Snapper 时间线定时器](https://github.com/openSUSE/snapper/blob/master/data/timeline.timer) · [Snapper 清理定时器](https://github.com/openSUSE/snapper/blob/master/data/cleanup.timer)

`setup` 校验源和存储的设备、子卷、路径和权限。首次接管要求快照仓库为空。非空仓库须与安装根的既有受管记录匹配。拒绝外部配置冲突、未知快照历史及加入定时器后会改变其他配置处理结果的情况。`--write-fstab` 合并已核对的挂载条目，保留无关条目。未指定该选项时，仅验证已有 `/etc/fstab`。安装、配置及启用分阶段执行，可独立重试。重试使用 `setup`，保留分区与已有快照。

整盘重建之外的无损重分区、完整操作系统安装、引导器、自动启动回滚、LUKS、LVM、RAID 与跨盘存储池由其他工具或流程完成。
