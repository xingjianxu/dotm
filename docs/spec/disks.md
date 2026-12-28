# 主机磁盘布局、挂载管理与离线安装

磁盘 DSL 描述分区、文件系统、挂载点和 Snapper 策略。`dotm disk provision` 从当前工作区的声明重建本机的一块整盘。`dotm disk script` 输出独立的 Bash 文件，可在目标机断网且没有 dotm、Ruby 或原工作区时运行分区、格式化和离线 Snapper 设置。日常部署从同一份声明管理已存在文件系统的 `/etc/fstab` 条目。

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
| `dotm disk provision <逻辑盘名> [-H <名称>] [--device <逻辑盘名>=<设备路径>] [--dry-run]` | 预览或重建本机的一块整盘。实装需在控制终端确认。 |
| `dotm disk script -H <名称> [-o <脚本>] [--arch-packages <目录>]` | 读取指定主机的布局，默认在当前目录生成 `disk-<名称>.sh`。启用 Snapper 时必须传入离线包目录。 |
| `dotm disk prepare-packages --arch-root <目录> -o <目录>` | 为匹配的 Arch Linux x86_64 基础系统准备带签名的 Snapper 软件包集。 |

<!-- #endregion disk-author-cli -->

生成命令沿用[工作区查找顺序](cli.md#全局选项与工作区选择)。`--host` 必须显式指定，生成端不探测所声明的设备。默认路径和 `--output` 指定的路径都必须是新文件。发起端从受信任的 Ruby 配置生成脚本，在可信通道另行核对输出 SHA-256 后再传入安装环境。脚本内的包摘要可发现损坏。

<a id="local-provision"></a>

## 本机整盘初始化

`dotm disk provision` 沿用工作区查找顺序。省略主机选项时，按本机预设、绑定或系统 hostname 选取主机声明。`-H` 或 `--host` 可选择其他声明。设备始终在运行命令的机器上解析。`device: :runtime` 要求用 `--device <逻辑盘名>=<绝对设备路径>` 绑定所选盘。固定设备路径从声明读取。

Ruby 以调用账号求值。`dotm` 组账号在本机启用 `dotm.socket` 时通过 root 服务运行磁盘阶段，root 账号直接执行。客户端向服务传递结构化布局及选盘参数，运行时保留在内存中。

`--dry-run` 只读检查设备身份、占用、原签名、拟写入的分区和文件系统，以及是否更新安装器绑定。实装使用同样的预检，呈现设备标识和整盘数据丢失提示，再从控制终端读取确认。确认前取消或断开时停止。服务端收到确认后完成已获授权的操作，并记录结果。安装软件与挂载使用各自的入口。

实装持有本机应用锁，并沿用[安装环境的设备保护与写后校验](#disk-script)。如果已有安装器绑定，预检要求绑定中的主机名匹配。旧分区标识仍在线时须能唯一核验到所选整盘。成功重建后回读分区的文件系统、UUID 和 PARTUUID，原子替换绑定内属于所选逻辑盘的条目，保留其他盘记录。日常 `dotm plan` 和 `dotm apply` 使用新标识，`apply` 负责更新和激活挂载。无安装器绑定时沿用[标签识别规则](#daily-fstab)。

<a id="disk-dsl"></a>

## 磁盘与分区 DSL

内联布局与独立的 `disks.rb` 跟随同一主机入口的 DSL 版本。独立磁盘入口从主机首条有效语句识别 `dsl 2`，只求值所选的磁盘布局及其引用文件。版本只在主机入口声明。

`disk :system, device: :runtime, preset: :gpt_btrfs` 声明一块逻辑盘。盘名在主机内唯一，匹配 `[a-z][a-z0-9_-]*`。在 `device:` 中指定绝对路径，例如 `/dev/vda`、`/dev/nvme0n1` 或 `/dev/disk/by-id/…`。脚本在目标端解析路径及符号链接，要求指向整盘块设备。固定路径不得被运行参数覆盖。选用 `:runtime` 时，由用户运行脚本时用 `--device system=/dev/vda` 绑定。禁止两个逻辑盘绑定同一个实际设备。

### 安装盘预设

<!-- #region disk-presets -->

| 预设 | ESP | 根分区 | `/home` |
| --- | --- | --- | --- |
| `:gpt_xfs` | 1 GiB FAT32，默认挂载 `/boot` | XFS，挂载 `/` | 默认位于 ROOT 内，`home: true` 时使用独立 XFS 分区 |
| `:gpt_btrfs` | 1 GiB FAT32，默认挂载 `/boot` | Btrfs，子卷 `@root` 挂载 `/` | 默认挂载 `@home`，`home: false` 时位于 `@root` 内 |
| `:mbr_xfs` | 无 | 一个 XFS 主分区，挂载 `/` | 位于 ROOT 内 |

每台主机至多用一个安装盘预设，其余盘可手写。根分区占剩余空间，文件系统卷标固定为 `ROOT`。GPT 根分区的 `PARTLABEL` 也为 `ROOT`。GPT 的 ESP 固定在第一分区，默认挂载到 `/boot`，默认 FAT 卷标及 `PARTLABEL` 都为 `ESP`，使用 `umask=0077`。可用 `esp: { size: "2GiB", mountpoint: "/efi", label: "BOOT" }` 改变大小、挂载点和两个标签。GPT 预设不接受 `esp: false`。MBR 预设省略 `esp:` 或设为 `false`。

`home:` 仅两个 GPT 预设支持，取值为 `true` 或 `false`。`:gpt_xfs` 的 `home: true` 必须用 `home_size:` 给出固定大小，支持正整数 MiB 和带 `MiB` 或 `GiB` 后缀的字符串。HOME 位于 ROOT 之后，分区和文件系统的标签均为 `HOME`。脚本先从 GPT 可用空间中扣除 ESP 和 HOME，按 1 MiB 对齐 HOME 起点，余下空间分给 ROOT。`plan` 和 `provision` 在写盘前检查所有分区是否足以容纳所选文件系统，两个 XFS 分区各至少需要 300 MiB。`home_size:` 仅用于启用独立 HOME 的 XFS 预设。

<!-- #endregion disk-presets -->

`:gpt_btrfs` 默认创建同级的 `@root`、`@home`、`@log` 和 `@cache`，分别挂载在 `/`、`/home`、`/var/log` 和 `/var/cache`。这些子卷共享 ROOT 分区的空间，默认统一用 `compress=zstd:3`。显式根子卷选项为 `subvol=@root`。引导器如需内核启动参数，使用导出时取得的实际根 UUID 组成 `root=UUID=<UUID> rootflags=subvol=@root`。默认 `/boot` 支持 Arch 普通内核和 initramfs。若已有安装或 UKI 布局使用 `/efi`，生成匹配的脚本时声明 `esp: { mountpoint: "/efi" }`。根快照不包含 ESP。显式 `subvol=` 在启动时继续选中固定子卷名，单独调用 `snapper rollback` 无法使系统自动选中新子卷启动。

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

<a id="disk-directories"></a>

### 挂载后的目录

手写布局可在带 `mountpoint:` 的 ext4、XFS 或 Btrfs `filesystem` 块内声明目录。使用多个 Btrfs 子卷时，将目录写在所属的 `subvolume` 块内。

<!-- #region disk-directories-example -->

```ruby
disk :archive, device: :runtime do
  gpt do
    partition :data, size: :remaining do
      filesystem :ext4, label: "ARCHIVE", mountpoint: "/srv/archive" do
        directory ".", owner: "root", group: "users", mode: 0o750
        directory "projects", owner: "alice", group: "users", mode: 0o750
        directory "backups/private", owner: "root", group: "root", mode: 0o700
      end
    end
  end
end
```

<!-- #endregion disk-directories-example -->

`directory "."` 管理挂载后可见的文件系统或子卷根目录。其他目录写成相对于该挂载点的规范路径，如 `backups/private`。目录声明沿用普通 `directory` 的 `mode:`、`owner:` 和 `group:`，允许使用账号及组名或数字 UID/GID。dotm 在目标端解析名称。缺失的目录及中间目录以 `root:root 0755` 为默认值。已有目录只更新显式声明的属性。撤回声明后保留现有目录、属性及内容。

每个目录只能声明一次，并须位于所属文件系统内。dotm 拒绝穿越其他挂载点或符号链接，以及和普通资源重复管理同一路径。各 Snapper 存储路径由 Snapper 管理。目录声明仅用于可写挂载，适用于手写分区和子卷。

<a id="daily-fstab"></a>

## 日常挂载管理

普通 `dotm plan` 和 `dotm apply` 读取工作区的磁盘声明。分区创建、格式化和 Btrfs 子卷可由[本机整盘初始化](#local-provision)或离线安装流程完成。Snapper 和引导器由相应的安装流程设置。网络共享、bind、overlay 和按需挂载使用独立的 `systemd.mount` / `systemd.automount`。声明 `disks` 的主机禁止同时声明 `file "/etc/fstab"` 或为同一挂载点声明 mount/automount。

### 设备身份

1. 优先使用安装器留下的 `/var/lib/dotm/disk-binding.json`。该根用户专用文件记录主机名、逻辑盘、分区、文件系统类型、文件系统 UUID 与分区 UUID。目标按逻辑名称取值，使用不读缓存的 `blkid` 复核唯一设备及类型。镜像中延迟分区的文件系统 UUID 可以为空，首启后通过绑定中的 PARTUUID 解析。
2. 未找到对应绑定时，要求在声明中填入明确且唯一的标签。GPT 的 `partition label:` 匹配 PARTLABEL，`filesystem label:`、`swap label:` 和 MBR 分区标签匹配 LABEL。同时明确声明内容和 GPT 标签时，两者都必须唯一且指向同一设备。
3. 标签缺失、重复、无结果、两类标签匹配不同设备、文件系统类型不符或 UUID 无效时，停止预览和应用。安装绑定已记录身份却验证失败时同样停止。安装用的 `device:` 只用于装机。

### 接管、更新和撤回

dotm 以 `# BEGIN dotm managed disks` 和 `# END dotm managed disks` 为边界，保留区块外手工条目、注释和空行。首次接管可吸收同一设备、目标、文件系统及等价选项的外部条目。同目标或同交换区设备已有冲突条目时拒绝写入。支持 UUID 与 PARTUUID 的语义比较、fstab 八进制路径转义和选项等价匹配。保留镜像根条目用于首启扩容的 `x-systemd.growfs`。`/boot` 的 VFAT 条目须保持可写，并通过掩码禁止组和其他用户写入。没有显式掩码时使用 `umask=0077`。写入前验证暂存 fstab，有 `findmnt` 时用它复核。首次覆盖备份沿用[目标端文件规则](target.md#backups)。

包含 `/` 的逻辑盘是系统盘，其所有分区和子卷归为系统盘条目。已管理系统盘时，保留 `disks` 却移除根挂载会被拒绝。非系统盘常规挂载未生效时，dotm 在系统级重载后按父路径优先激活，由配置表生成的 systemd 单元负责挂载。交换区以相同方式激活。自动挂载前复核路径无符号链接穿越、目录为空且没有其他设备挂载。路径必须由 root 控制。对于由 fstab 条目或系统 mount 单元定义的父挂载，先挂载父文件系统，再预览子挂载，保证检查所见目录就是将被覆盖的目录。缺失目录按 `root:root 0755` 建立。启动后复核设备、文件系统和 Btrfs 子卷。已挂载的受管文件系统仅挂载选项发生变化时，预览和 JSON 报告列出受影响挂载点与选项差异（`disks.remounts`）；`dotm apply` 省略 `--remount` 且处于交互终端时会询问确认，确认后在新配置写入并完成重载后执行 `mount --options-source=fstab -o remount --target <挂载点>`，再用 `findmnt` 核对实际挂载身份与选项（失败时在 `disks.remount_results` 与错误输出报告挂载点及原因并返回 `1`）。选择跳过、无交互终端未传开关，或指定 `--remount=never` 时，仍保存 `/etc/fstab` 并报告待重新挂载的挂载点。指定 `--remount=always` 时跳过询问直接执行重新挂载。设备来源、文件系统类型或 Btrfs 子卷发生变化时不进入自动 remount，仅提示单独处理。后续重试会重新检查尚未成功的挂载。

预览已经挂载的目录时，dotm 比较实际属性。目标尚未挂载时，预览列出挂载后待检查的目录和期望属性。应用沿用 fstab 和挂载检查，在设置目标账号及核验实际挂载后创建目录、修正属性，再启动受管服务。挂载中止时，缺失的底层挂载点可能已经按默认权限创建，磁盘目录配置留待下一次成功挂载。分区与格式化仍由 `dotm disk provision` 或安装流程执行。

移除数据盘或其中的挂载点时，撤去其受管行。撤回整个 `disks` 声明时，保留系统盘的行并解除 dotm 归属，移除非系统盘的受管行及围栏。`/etc/fstab` 始终保留。操作员可按运行状态决定何时手动卸载或关闭交换区。

<a id="disk-snapper"></a>

## Snapper 源与策略

<!-- #region disk-snapper-presets -->

新版以 `snapshots:` 声明快照策略，由 Arch 选用 Snapper。没有 `dsl 2` 标记的主机使用原有 `snapper:`，可传入同样的选项。两种写法各自只在对应版本可用。

`:gpt_btrfs` 可对 `@root`、`@home` 分别启用快照。省略或 `snapshots: false` 时都关闭，`snapshots: true` 仅开启根快照。

| 配置名 | 启用选项 | 源子卷 | 存储子卷 | 快照挂载点 |
| --- | --- | --- | --- | --- |
| `root` | `snapshots: { root: true }` | `@root` | `@root_snapshots` | `/.snapshots` |
| `home` | `snapshots: { home: true }` | `@home` | `@home_snapshots` | `/home/.snapshots` |

双开用 `snapshots: { root: true, home: true }`。两份存储与各自的源同在 ROOT 文件系统，按需创建并共享容量。启用 Snapper 不增加物理分区。Btrfs 根快照包含 `@root` 中的系统文件和默认 pacman 数据库，`home: false` 时也包含其中普通 `/home` 目录的数据。独立的 `@home`、`@log`、`@cache` 子卷不在根快照中。设置 `home: false` 时，`snapshots:` 中的 `home` 只能省略或设为 `false`。

<!-- #endregion disk-snapper-presets -->

手写 Btrfs 源在 `subvolume` 或单挂载的 `filesystem :btrfs` 上声明 `snapshots:`。其他文件系统不能作为该功能的快照源。选项也可用于独立 Btrfs 数据盘，无需使用安装盘预设。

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
| `reinstall [--plan \| --resume] [--state <目录>] [重装选项]` | 逐盘授权并预览或执行选择性重装，使用独立记录核对重试。 |
| `mount --root <目录>` | 核对布局，按父子顺序把已创建的文件系统和子卷挂载到安装根。 |
| `fstab [--root <目录>]` | 将 UUID 挂载与 swap 条目写到标准输出。使用 `--root` 时校验实际挂载，导出路径仍是系统内路径。 |
| `setup --root <目录> [--plan] [--write-fstab] [--reinstall-state <目录>]` | 在已安装基础 Arch 的挂载根内预览或执行 Snapper 安装与配置。仅显式传入 `--write-fstab` 时合并 `/etc/fstab`。 |
| `unmount --root <目录>` | 核对来源，逆序卸载匹配的挂载。 |

现场选盘用 `--device 名称=/dev/路径`。主机级命令要求绑定每块现场选盘，可重复使用该选项。点名预览或整盘 `provision` 只需绑定相关盘。`reinstall` 需要所有盘的绑定。固定路径设备不传该选项。

<!-- #endregion disk-target-cli -->

挂载、导出、预览、清盘和设置操作需要 root。`requirements` 无此要求。`list` 以当前权限读取可见字段。安装环境按布局和操作分别依赖 Bash、coreutils、util-linux 的块设备及挂载工具、对应的 `mkfs.*` 或 `mkswap`。Btrfs 子卷另需 `btrfs`。从 `requirements` 检查安装介质中的命令。含 Snapper 时从工具清单核对 `base64`、`sha256sum`、`arch-chroot`、支持挂载与网络隔离的 `unshare` 以及 `systemctl` 等命令。安装根内还需能运行 `pacman`、`gpg` 与 `bsdtar`。

`provision` 必须重做只读预检并在控制终端输入 `y` 确认。无法确认身份或占用时停止。目标保护包括只读、系统和安装介质、脚本所在盘、挂载、活动交换区和相关块设备映射。分区边界通过实际容量和逻辑扇区计算，开始写入前检查工具及输入。脚本取得互斥锁并复核设备别名、设备号和内核磁盘序号，写入后通过内核报告的分区关系和实盘回读核对结果。

清除签名与格式化会丢失原数据，不能替代安全擦除。写入中断后停止并报告，重新运行 `provision` 会再次重建整盘。普通挂载命令不补建缺失子卷或退回顶层。失败时只清理该次新增的挂载。卸载前检查来源及未声明的子挂载。挂载与设置拒绝用正在运行的系统 `/` 作为安装根。

`fstab` 单独导出时不写配置文件。未挂载时可读取实盘分区和卷 UUID，子卷路径取自声明。需要确认子卷时在挂载后用 `fstab --root /mnt`。重定向保存时先写入新临时文件，成功再合并进原配置。

<a id="disk-reinstall"></a>

## 选择性重装

`reinstall` 要求声明恰好一个挂载到 `/` 的根，并以其所在盘为系统盘。空白系统盘（无任何签名、仅含空分区表且无分区及其他文件系统/RAID/加密签名，或仅含孤立 `PMBR` 且无 GPT 头的盘）默认整盘建表和格式化；仅剩备份 GPT 而主表无法由 `sfdisk` 读取的盘不视为空白盘。符合声明的现有布局默认只重建根文件系统，Btrfs 只重建根子卷。其余分区、ESP、同级子卷和快照存储默认保留。普通 `/home` 随根一起清除，计划会明确列出。

<!-- #region disk-reinstall-options -->

| 选项 | 作用 |
| --- | --- |
| `--plan` | 只读检查设备、布局和保留对象并列出操作。预览需要先用 `--format-data` 指定计划擦除的数据盘。 |
| `--state <目录>` | 首次执行选择 LiveCD 上的新目录。父目录须已存在。计划获全部确认后创建，记录目录权限为 root 所有和 `0700`。 |
| `--resume` | 读取同一状态目录，使用原来的设备绑定、受保护路径和 HOME 账号信息。复核原授权和保留对象后继续执行余下步骤。 |
| `--format-data <逻辑盘名>` | 逐盘授权，可重复。指定的盘如果没有显式对象选择，计划重建整盘。 |
| `--preserve-data` | 保留全部数据盘，和 `--format-data` 互斥。 |
| `--rebuild <对象>`、`--keep <对象>` | 显式选择，可重复。对象分别写作 `盘名`、`盘名/分区名` 或 `盘名/分区名/子卷名`。同一个快照存储的多个挂载共用一次选择。 |
| `--home-owner <账号=UID:GID>` | 可重复。独立 HOME 被保留时检查安装目标账号与既有目录属主，发现冲突即停止。 |
| `--protect <绝对路径>` | 可重复。将私钥或软件资源等所在介质加入擦除保护。 |

<!-- #endregion disk-reinstall-options -->

执行时，其余数据盘逐盘询问是否授权擦除，缺省答案为否。确认包含数据盘在内的每项丢失范围后，在控制终端为每块将发生擦除的设备输入 `y` 确认。缺少任何确认都不会开始擦除。脚本同时锁定所有选中盘，复核设备号、磁盘序号、设备别名、占用、活动交换区、映射、介质、分区表、文件系统及保留子卷。未启用的 swap 按设备与 UUID 核对，并写入 fstab 的交换区条目。已挂载到其他位置的目标盘须先安全卸载。

保留分区时不改其分区边界。保留 Btrfs 子卷或快照存储时不能格式化其父分区。选择格式化保有子卷的分区须逐项选中所有已声明子卷，发现额外子卷或未经验证的历史时停止。保留对象和原布局不符时停止，操作员可以重新核对或明确选择整盘重建。

保留根时必须是空根。独立挂载中残留的 pacman 数据库、dotm 绑定，或者会被挂载遮蔽的非空目录，会阻止安装并报告路径。即使分别挂载 `/var/lib/pacman/local` 或 `/var/lib/pacman/sync`，也会检查其内容。继续磁盘阶段时，在恢复检查及开始写入前重新核对这些条件和保留 HOME 的 UID/GID。保留 HOME 时，完整安装流程传入目标账号的 UID/GID，脚本不会递归调整属主。成功后按原有阶段调用 `mount`、`fstab` 和 `setup`。根 UUID 和 Btrfs 子卷从实盘回读。

重装前通过旧系统的 Snapper 配置、所有者记录及 Btrfs 实际身份验证非空的历史存储。保留 Btrfs 文件系统时，发现旧配置将被移除而对应历史无法核对，或者发现未声明的 Snapper 历史时停止。独立脚本在确认擦除前还会校验 Snapper 的本地工具和内嵌载荷。已有快照存储与历史使用原身份，源 UUID 只在明确选择重建该源时更新。随后使用 `setup --reinstall-state <目录>` 校验本轮凭据并登记。未携带凭据的普通 `setup` 仍按原有严格规则校验。保留快照提供历史访问，由已有引导和恢复流程处理启动回滚。

重试时先卸载此前的安装挂载，保持脚本、设备绑定和保护介质不变。检查点绑定同一轮的授权、选择、账号、设备和历史凭据。如果在一个对象回读前中断，脚本会指出该操作，并在任何新写入前停止，等待核对该对象及选择新计划。已核验完成的安装允许沿用同一轮记录后续装机阶段。

### 安装脚本内的磁盘阶段

完整安装脚本在同一 Bash 进程内调用 `reinstall_plan "$@"`、`reinstall_confirm`、`reinstall_apply`。这些函数沿用只读的 `D_`、`P_`、`M_` 和 `S_` 布局数组，并使用 `REINSTALL_SYSTEM_DISK`、`REINSTALL_DISK_ACTION`、`REINSTALL_PART_ACTION`、`REINSTALL_MOUNT_ACTION`、`DEVICE_PATH` 和 `VERIFIED_*` 交接选择与实盘身份。引导预检可按 `REINSTALL_PART_ACTION` 查询 ESP 是否保留，再用 `reinstall_open_inspection <挂载序号>` 取得保留分区的只读挂载。检查路径位于 `CLEANUP_TEMP`，检查结束调用 `reinstall_close_inspection`。

独立脚本在 `disk_main` 中注册退出与信号处理。完整安装脚本使用自己的处理器，并调用 `cleanup_disk_mounts` 收回磁盘阶段仍在管理的临时挂载。该函数返回清理结果，外层保留原有退出状态并处理其他安装资源。磁盘准备完成后，外层按 `VERIFIED_*` 执行挂载和 fstab 导出，并用本轮状态目录调用 Snapper 设置。

<a id="disk-offline-setup"></a>

## 离线包与安装后的配置

`prepare-packages` 在 Arch x86_64 打包环境中运行，读取同一批装机所用基础系统的本地 pacman 包数据库、配置和受信任的密钥环。将基线的仓库设成同日期的锁定仓库快照或本地镜像。系统已装版本以 `--arch-root` 为准。包集包括 `manifest.json`、`.pkg.tar.zst` 和对应 `.sig`，并记录基础系统需要满足的版本。打包阶段以 root 运行，使用 `pacman`、`pacman-conf`、`vercmp`、`curl`、`gpg` 和支持网络隔离的 `unshare`。使用隔离的工作数据库和密钥环副本，避免修改基础系统。基线已有相同版本的 Snapper 和 Btrfs 工具时，包集可只含清单。生成器嵌入包集。未启用 Snapper 的脚本没有包载荷。

在安装根落盘并挂载基础 Arch、pacman 和可信密钥环后才运行 `setup`。`--plan` 校验挂载、软件包与目标版本和拟写入的配置。实际安装使用新系统的 pacman、本地包文件和目标信任链，强制验证包签名。软件包事务在隔离的网络和挂载命名空间内运行。缺包、版本或签名不符时停止。已经安装正确版本可跳过安装。

每个源生成 `/etc/snapper/configs/<名称>`，其中 `SUBVOLUME` 为目标系统内源路径，`FSTYPE="btrfs"`。Snapper 在源目录下的 `.snapshots` 找到预建的快照子卷。脚本合并 `/etc/conf.d/snapper` 的 `SNAPPER_CONFIGS`，并验证 Snapper 能读取新配置。至少一个时间线源开启时，在新系统启用 `snapper-timeline.timer` 和 `snapper-cleanup.timer`。定时器共享，各源的策略仍然独立。安装阶段不启动它们。

离线启动时，已启用的 `systemd-time-wait-sync.service` 若仍在等待同步，可能延迟使用 `OnCalendar=hourly` 的 `snapper-timeline.timer` 激活。`snapper-cleanup.timer` 使用相对计时。`setup` 保留系统校时策略，沿用软件包的定时器定义。[systemd 定时器依赖](https://www.freedesktop.org/software/systemd/man/latest/systemd.timer.html#Default%20Dependencies) · [Snapper 时间线定时器](https://github.com/openSUSE/snapper/blob/master/data/timeline.timer) · [Snapper 清理定时器](https://github.com/openSUSE/snapper/blob/master/data/cleanup.timer)

`setup` 校验源和存储的设备、子卷、路径和权限。首次接管要求快照仓库为空。非空仓库须与安装根的既有受管记录匹配。拒绝外部配置冲突、未知快照历史及加入定时器后会改变其他配置处理结果的情况。`--write-fstab` 合并已核对的挂载条目，保留无关条目。未指定该选项时，仅验证已有 `/etc/fstab`。安装、配置及启用分阶段执行，可独立重试。重试使用 `setup`，保留分区与已有快照。

选择性重装保留现有分区表并沿用声明中的分区边界。无损调整分区边界、完整操作系统安装、引导器、自动启动回滚、LUKS、LVM、RAID 与跨盘存储池由其他工具或流程完成。
