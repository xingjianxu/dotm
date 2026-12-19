# Arch LiveCD 安装引导

本模块在已绑定的系统盘上规划、安装和复核引导。安装器用挂载到 `/` 的声明定位系统盘，完成盘和分区的授权与锁定，随后以相同的设备身份调用引导模块。系统盘上的 ESP 使用 GPT EFI System Partition 类型与 FAT32，并挂载到 `/efi` 或 `/boot`。

<a id="native-systemd-boot"></a>

## 原生 systemd-boot

普通声明 `boot bootloader: :systemd_boot` 选择 `systemd-boot-native`。安装器要求关闭 Secure Boot 的 x86-64 UEFI、GPT 和挂载在 `/boot` 的 FAT32 ESP。此方案使用本轮获准新建或重建的 ESP，保留 ESP 的方案在擦除前报错。Arch 的 pacman 和 mkinitcpio 原生钩子生成内核与 initramfs，`bootctl install` 写入标准引导器、回退文件及固件启动项。目标系统启用 `systemd-boot-update.service`。

安装器核对实测设备后写入 `/etc/dotm-install/boot-binding.json`，用于识别根文件系统、Btrfs 根子卷和 `/boot` 的 ESP。安装配置应用和普通 `apply` 使用同一菜单配置。`linux` 的菜单项为 `/boot/loader/entries/arch.conf`，其他内核使用 `arch-<软件包>.conf`。菜单引用发行版的软件包产物，并添加实测的根文件系统 UUID、适用的 Btrfs 根子卷和声明的内核参数。首个内核写入 loader 的默认设置。

普通 `plan` 比较启动项、默认项及内核软件包。`apply` 在补装内核前核对 ESP，核对待写菜单所引用的内核与 initramfs 后再发布，最后设置默认项。配置撤回保留既有菜单项与软件包，管理员可另行决定何时清理。安装脚本在完成前回读启动项、映像与标准固件路径。

## 安装块内的引导选项

| 实测固件和声明 | `auto` | 显式 `systemd_boot` | 显式 `grub` |
| --- | --- | --- | --- |
| x86-64 UEFI，GPT，ESP 在 `/efi` | systemd-boot，UKI | systemd-boot，UKI | UEFI GRUB，普通内核和 initramfs 在根文件系统的 `/boot` |
| x86-64 UEFI，GPT，ESP 在 `/boot` | systemd-boot，普通内核和 initramfs | systemd-boot，普通内核和 initramfs | UEFI GRUB，普通内核和 initramfs 在 ESP |
| x86-64 BIOS，MBR | BIOS GRUB | 拒绝 | BIOS GRUB |

其他组合、32 位 UEFI、可读固件变量表明启用了 Secure Boot、非 512 字节逻辑扇区的 BIOS 磁盘均在擦除前拒绝。根使用 Btrfs、XFS 或 ext4。ESP 的声明必须允许读写。单独挂载 `/boot` 或其子目录的其他分区不支持。内核包支持 `linux`、`linux-lts`、`linux-zen` 和 `linux-hardened`。声明顺序决定本机菜单项的顺序，安装器新建菜单配置时将第一项设为默认。保留 ESP 上已有的其他系统菜单设置时，固件和共享菜单已有的默认选择继续生效。

## 生成和安装器接口

用绝对路径加载 `boot.sh`，同目录携带 `boot.py`。函数的成功结果为一行 UTF-8 JSON，失败返回非零并把诊断写到标准错误。模块不修改调用方的 Bash 选项和 trap。生成端和 LiveCD 端均需 Python 3。目标包列表也包含 Python，供更新后重建引导产物。

`LAYOUT/layout.json` 采用磁盘求值器的 `devices`、`partitions`、`mounts` 数组，增加 `schema: 1`。磁盘和挂载记录按已有数组下标引用，分区 `num` 是从 1 开始的分区编号，`size` 为 MiB 十进制字符串或 `remaining`。`INSTALL/install.json` 至少提供 `schema: 1`、`host`、`bootloader` 和有序 `kernels` 数组。

1. `boot_packages LAYOUT INSTALL` 给出与布局匹配的可安装包集合，包含两种 CPU 微码候选。`boot_paths LAYOUT INSTALL` 给出安装器处理的目标端路径。结尾为 `/` 的路径包含目录下的文件。生成器用路径清单检查其他配置声明。两条入口均不检查本机固件、CPU 和设备。
2. `boot_plan LAYOUT INSTALL` 检测当前安装机固件和 CPU，生成 `PLAN/boot.json`。`strategy` 为 `systemd-boot-uki`、`systemd-boot-bls`、`grub-uefi` 或 `grub-bios`。`packages` 包含本机微码和引导方案所需包。`boot_plan_with_hardware LAYOUT INSTALL FIRMWARE CPU` 供固定夹具得到同格式计划，CPU 取 `GenuineIntel`、`AuthenticAMD` 或 `none`。
3. `boot_preflight PLAN DISK format --esp-bytes BYTES` 在擦除前检查布局规划的 ESP 容量。`remaining` 必须提供布局阶段算出的实际字节数。`boot_preflight PLAN DISK preserve READ_ONLY_ESP` 验证指定只读挂载的分区属于同一系统盘，核对 ESP 容量、现有文件和可用的固件启动路径。BIOS 使用 `boot_preflight PLAN DISK none`，按擦除决策可加 `--rebuild` 明确允许替换整盘的引导代码，或用 `--preserved-bios-root READ_ONLY_ROOT` 核对保留布局现有的引导归属。成功时写 `PLAN/preflight.json`，目标设备维持原状。
4. 分区和挂载完成后，`boot_bind ROOT PLAN DISK` 回读分区号、表类型、文件系统、UUID 和 Btrfs 根子卷，生成 `PLAN/bound.json`。它核对预检所见的系统盘以及保留 ESP 的身份。`ROOT` 是规范化的绝对挂载路径。调用 `boot_prepare ROOT PLAN` 写入 pacman 的 mkinitcpio hook 覆盖，之后才安装和部署软件包。用 `pacman --root` 安装时，将函数返回的 `hook_dir` 传给 `--hookdir`。经 `pacstrap` 安装时，通过 `-C` 提供将 `HookDir` 设为该路径的配置。
5. 在基础包和配置应用完成后执行 `boot_install ROOT PLAN`。它构建引导产物、安装引导器、记录固件路径并调用 `boot_verify ROOT PLAN` 完成首次回读。`boot_verify` 也可以独立复核已挂载的安装根。

ESP 放置内核产物时，需要 `64 MiB + 256 MiB × 内核数` 可用空间。显式 UEFI GRUB 且 ESP 在 `/efi` 时需要 `64 MiB`。格式化计划还为 FAT32 预留原始容量的 `1/64` 和 `1 MiB` 固定开销，再向上取整到 MiB，双内核需要至少 `587 MiB` 的原始 ESP。预设 1 GiB ESP 按此标准容纳至多三个内核。保留 ESP 时直接检查实测剩余空间，磁盘绑定时回读挂载后的可用容量。每次构建在目标根的临时目录完成，并在发布前按实际产物大小检查目标文件系统的剩余容量。[mkfs.fat 手册](https://man.archlinux.org/man/mkfs.fat.8)

## 启动产物与更新

UEFI 使用 `EFI/dotm-<host>/` 保存本机引导器和所有 UKI。systemd-boot 通过本机的 `loader/entries/dotm-<host>-*.conf` 加载 UKI 或普通内核。普通内核和 initramfs 位于 `/boot/dotm-<host>/images/`，按内容摘要区分版本。GRUB 使用 `/boot/dotm-<host>/grub/grub.cfg`，按安装时声明的内核次序生成菜单。ESP 在 `/boot` 时，GRUB 模块嵌在独立 EFI 文件中，按 ESP 的文件系统 UUID 加载外部菜单。每项用实测的 `root=UUID=…`，Btrfs 还包含核验过的 `rootflags=subvol=…`。Intel 或 AMD 微码由实际 CPU 决定。弹性离线资源可同时含两种微码包，配置只引用匹配的一种。普通启动项先加载微码再加载 initramfs，UKI 使用内嵌的微码段。[mkinitcpio 手册](https://man.archlinux.org/man/mkinitcpio.8) · [ukify 手册](https://man.archlinux.org/man/ukify.1) · [grub-mkstandalone 手册](https://man.archlinux.org/man/grub-mkstandalone.1)

ESP 的本机路径与所有共享路径采用所有权记录。预检列出所有权冲突，包括本机 UKI、启动项、微码文件及共用 `/boot` 的本机 GRUB 目录内未知或摘要变化的文件。已有的其他系统启动文件和菜单项继续保留。允许写入的回退文件路径为 `EFI/BOOT/BOOTX64.EFI`，该位置已有其他系统的文件时依赖 NVRAM。预检在无可用回退路径时要求可访问的可写 `efivarfs`。安装后至少确认匹配本机 ESP 分区 UUID 和路径的活动 NVRAM 项，或回退文件与本机引导器一致。BIOS 保留分区表时记录获准保留的 MBR 启动代码摘要，在磁盘绑定时和写入 GRUB 前核对。写入后回读 MBR 签名、代码摘要和分区数据，并记录同一绑定内可重试的代码摘要。[efibootmgr 手册](https://man.archlinux.org/man/efibootmgr.8) · [GRUB 安装手册](https://man.archlinux.org/man/grub-install.8)

保留挂载在 `/boot` 的 ESP 时，预检要求已存在的 `/boot/dotm-<host>` 和 `/boot/dotm-<host>/images` 都是目录。

保留 `/boot` ESP 并重建根时，`boot_prepare` 先将匹配旧所有权记录的微码移入同一 ESP 的 `EFI/dotm-<host>/.previous-<新根 UUID>-<文件名>`，再由新根的 pacman 安装软件包。安装器核对目标包数据库记录的微码摘要后才生成引导，完整回读后清理暂存文件。发生中断时，备份和摘要记录随 ESP 保留，可按原绑定及预检记录重试。[mtree 格式](https://man.archlinux.org/man/mtree.5)

Arch 的原生 mkinitcpio ALPM hooks 使用共用的 `/boot` 文件名。安装器预先遮蔽这两个 hook，并配置自己的 ALPM hooks。后续安装或升级已声明内核、mkinitcpio、微码或 `linux-firmware` 时，前置 hook 核对已挂载的根和 ESP 身份，后置 hook 用各已声明内核的当前版本重建映像。普通内核的新版文件就绪后才替换引用它的菜单，并回收此前记录的旧版本。UKI 单文件就绪后原子替换。两种微码包自身仍管理 `/boot/{intel,amd}-ucode.img`，共用 ESP 上这些文件会进入预检和更新所有权检查。可在已启动的目标系统执行 `sudo python3 -I /usr/lib/dotm-install/boot.py refresh`，根据当前 mkinitcpio 配置手动刷新。更新失败时旧启动项仍可用于诊断，软件包事务的结果由 pacman 报告。[ALPM hooks 手册](https://man.archlinux.org/man/alpm-hooks.5)
