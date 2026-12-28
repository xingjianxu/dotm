# Arch LiveCD 安装引导

安装器从根挂载 `/` 的声明定位系统盘。系统盘使用 GPT，FAT32 EFI 系统分区（ESP）以读写方式挂载到 `/boot`。LiveCD 以 x86-64 UEFI 模式启动，关闭 Secure Boot。生成器拒绝不符合要求的磁盘布局。只读 `plan` 可在管理机查看，当前固件不符合条件时会给出提示。实际安装在写盘前拒绝不支持的固件模式和保留 ESP 的方案。支持 Btrfs、XFS 和 ext4 根文件系统。

ESP 归 root 所有，文件和目录权限掩码都须至少屏蔽 `0022`。自定义布局可以用 `umask`，也可分别设置 `fmask` 和 `dmask`。生成器将省略的掩码设为 `0077`，拒绝混用及重复的掩码，安装器挂载后重新核对生效的掩码。安装引导绑定和系统更新服务启用目录须可写，绑定文件和服务启用链接的路径不得另作挂载点。

<a id="native-systemd-boot"></a>

## 原生 systemd-boot

主机入口启用 `dsl 2` 后，可以用一个 `boot` 块按顺序声明内核与启动参数。内核用途映射为 `:standard` 对应 `linux`、`:lts` 对应 `linux-lts`、`:desktop` 对应 `linux-zen`、`:hardened` 对应 `linux-hardened`。首项为默认启动内核，省略全部 `kernel` 时选用 `:standard`。重复或未知内核、重复引导块及旧参数语法均报错。未启用新版的主机继续使用 [`boot bootloader: :systemd_boot`](declarations.md)。

```ruby
dsl 2

boot do
  kernel :lts
  kernel :standard
  params "quiet", "loglevel=4"
end
```

每个 `params` 参数是一个不含空格的启动参数，可写多次并按声明顺序应用。参数与分隔空格合计至多 1536 字节。取件和根挂载参数 `root`、`rootflags`、`rootfstype`、`ro`、`rw`、`initrd` 由后端设置。Arch 后端选用 systemd-boot 与 mkinitcpio，安装和日常 `apply` 共用菜单生成逻辑。没有显式 `boot` 声明时，安装默认使用 `linux` 和空启动参数，日常构建省略引导事务。

1. 写盘前按安装布局、固件和授权选择检查 ESP。安装器要求本轮获准新建或重建 ESP。取得磁盘锁后，重新核对写盘前的引导预检。
2. 写盘和挂载后，核对同一系统盘上的根和 ESP 分区、文件系统 UUID、分区 UUID 和实际 Btrfs 根子卷。在目标根写入 `/var/lib/dotm/boot-binding.json`，属主为 `root:root`，权限为 `0600`。安装期间和日常应用都使用该绑定确认目标。
3. 安装资源准备 Intel 和 AMD 微码包候选，引导计划按实测 CPU 确认所需的微码包可用。Arch 的 pacman 和 mkinitcpio 钩子在 `/boot` 生成内核和 initramfs。安装应用根据已验证的根 UUID、适用的 Btrfs 根子卷和声明参数写入 `/boot/loader/entries/arch.conf` 或 `arch-<软件包>.conf`。各启动项引用软件包生成的映像。
4. `bootctl install` 安装标准引导器和回退文件。安装前核对这两处路径，已有不匹配的文件时停止。安装后核对内核和 initramfs、启动项、默认项，以及匹配 ESP 分区 UUID 的活动固件启动项或可用的 EFI 回退文件。安装器启用 `systemd-boot-update.service`。
5. 内核升级继续由 Arch 原生钩子维护映像。普通 `apply` 在补装内核前验证 ESP，核对新启动项引用的映像后发布，再设置默认项。撤回日常引导声明时保留已有启动项和软件包。

ESP 至少需要 `64 MiB + 256 MiB × 内核数` 可用空间。格式化计划为 FAT32 预留原始容量的 `1/64` 和 `1 MiB` 固定开销，再向上取整到 MiB。双内核至少需要 `587 MiB` 的原始 ESP，1 GiB 预设容纳至多三个内核。磁盘绑定时复核挂载后的可用容量。[mkfs.fat 手册](https://man.archlinux.org/man/mkfs.fat.8) · [mkinitcpio 手册](https://man.archlinux.org/man/mkinitcpio.8) · [bootctl 手册](https://man.archlinux.org/man/bootctl.1)

## 安装器接口

用绝对路径加载 `boot.sh`，同目录携带 `boot.py`。函数成功时输出一行 UTF-8 JSON，失败返回非零。生成端和 LiveCD 端需要 Python 3。

`LAYOUT/layout.json` 采用磁盘求值器的 `devices`、`partitions`、`mounts` 数组及 `schema: 1`。分区 `num` 从 1 开始，`size` 为 MiB 十进制字符串或 `remaining`。`INSTALL/install.json` 提供 `schema: 1`、`host`、有序的 `kernels` 和 `kernel_params` 数组。

1. `boot_packages LAYOUT INSTALL` 返回包括两种候选微码包的引导软件集合。`boot_paths LAYOUT INSTALL` 返回生成器检查配置冲突所用的引导路径。两者都验证布局。
2. `boot_plan LAYOUT INSTALL` 检测固件和 CPU，编排器将其结果写入 `PLAN/boot.json`。唯一策略为 `systemd-boot-native`。固定夹具可调用 `boot_plan_with_hardware LAYOUT INSTALL uefi CPU`，其中 CPU 取 `GenuineIntel`、`AuthenticAMD` 或 `none`。
3. `boot_preflight PLAN DISK format --esp-bytes BYTES` 校验整盘设备和计划容量，写入 `PLAN/preflight.json`。`preserve` 选择在此阶段被拒绝。
4. `boot_bind ROOT PLAN DISK` 验证预检后仍是同一整盘，读取实际根及 ESP，写入 `PLAN/bound.json`。`boot_prepare ROOT PLAN` 在安装软件包前验证该绑定并发布目标绑定文件。
5. 应用配置后调用 `boot_install ROOT PLAN` 安装并复核引导器。安装完成前调用 `boot_verify ROOT PLAN` 再次核对已挂载目标的绑定、固件路径、内核映像和启动项。
