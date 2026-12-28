# 从 Arch LiveCD 安装

在工作区的主机入口声明磁盘。GPT 系统盘预设将 ESP 挂载到 `/boot`，安装器默认使用 systemd-boot 和 Arch 的 `linux` 内核。

```ruby
dsl 2

disks do
  disk :system, device: :runtime, preset: :gpt_btrfs, home: true
end
```

同时提供标准和 LTS 内核时，可以在主机入口写下面的 `boot` 块。首项用于默认启动。装好后可使用同一声明和 `dotm plan`、`dotm apply` 更新配置，参数在下次启动时生效。

```ruby
boot do
  kernel :standard
  kernel :lts
  params "quiet", "loglevel=4"
end
```

未启用 `dsl 2` 的主机使用 `boot bootloader: :systemd_boot, kernels: [:linux, :linux_lts], kernel_params: %w[quiet loglevel=4]`。分区、挂载和快照参见[磁盘布局、挂载与 Snapper](./disks.md)。

新装系统第一次应用改动后的配置包前，联网运行 `sudo pacman -Syu` 初始化软件包同步库。离线维护可提供对应 Arch 仓库快照的同步库。dotm 使用同步库检查软件包和组，再决定本轮需要补装的包。

可选的 `install do … end` 块设置 `dotm_channel` 和 `mirror`。pacman 默认使用清华 TUNA 镜像源。用 `mirror "https://mirrors.ustc.edu.cn/archlinux"` 指定镜像根地址，Arch 后端会补全 `/$repo/os/$arch`。如需完整 pacman 模板，用安装器的 `--mirror` 选项。无版本标记的主机也可在 `install` 块内沿用原有模板。

## 在管理机上生成

在管理机上生成，需准备 Ruby、Bash、Python 3.11+ 和 `zstd` 命令。工作区使用 Git 时还需在构建机安装 `git`。使用 Arch 包时，生成器从 `/usr/share/dotm/` 读取脚本素材，将其写入可在 LiveCD 上独立运行的安装脚本。下载 age 组件或安装资源时使用 curl。

```bash
dotm installer script --host lab
dotm installer script --host lab --mirror https://mirrors.ustc.edu.cn/archlinux
dotm installer script --host lab --identity /安全位置/lab-identity.age --output install-lab-embedded.sh
dotm installer script --host lab --output /media/usb/node.sh --no-identities
```

默认文件 `install-lab.sh` 输出到当前目录。新脚本验证通过后会直接覆盖同名文件。导出脚本默认直接使用最新的 TUNA pacman 镜像源（不使用 Arch 仓库快照），构建时可用 `--mirror <URL>` 覆盖默认镜像源（同时对 `--offline` 离线拉包生效）。工作区已初始化密钥时，生成器默认读取发起端的 `/etc/dotm/.current/age.txt`，再提示设置加密脚本内私钥的安装口令。

普通用户可以通过 `--identity` 指定自己有权读取的原生私钥文件或加密导出。例如，使用上例的加密导出时，先输入导出口令，再设置不同的安装口令。私钥必须与工作区公钥配对。

选择 `--no-identities` 时，构建阶段跳过私钥读取，在 LiveCD 上通过脚本的 `--identity` 提供工作区私钥。完全未初始化密钥的工作区可以直接生成无敏感项的脚本。

在原生 Arch Linux x86_64 管理机上可准备离线材料。重新生成时，脚本和配套归档会覆盖各自的同名文件。

```bash
dotm installer script --host lab --offline
```

生成后，将脚本和 `install-lab.tar.zst` 一起复制到 LiveCD 能访问的介质。生成器输出两个文件的 SHA-256，可经可信渠道复核。配套文件包含软件和安装材料，密钥保存在脚本的口令加密载荷里，或由操作者单独带到现场。如果之后改为联网生成，现场可用 `--online` 跳过以前生成的同名归档。

## 装机后的工作区 {#installed-workspace}

`dotm installer script` 将构建时的工作区嵌入 LiveCD 脚本，`dotm installer image build` 在构建裸盘镜像时安装同样的工作区。两种方式都将其交付到 `/etc/dotm`，目录与内容归 `root:dotm`，根目录为 `0771`，子目录为 `0770`，普通文件为 `0660`，可执行文件为 `0770`，`dotm` 组内账号可读写配置。

普通目录按构建时的文件树交付。Git 仓库和链接工作树交付为可独立查看的 Git 仓库，包含历史、分支、标签、当前 `HEAD`、暂存和未暂存的修改、未忽略的新文件，以及远端和分支跟踪设置。构建机的钩子和凭据设置会排除。若工作区依赖外部文件或缺少必需的 Git 对象，安装器会报告无法打包的内容。工作区载荷最多压缩后 128 MiB、展开后的归档流 4 GiB。

在目标机上可从家目录运行以下命令。`dotm config` 显示实际使用的路径和来源。选中 `/etc/dotm` 时，`dotm plan` 和 Fish 主机名补全也读取其中的入口。dotm 的 Arch 包会安装 Ruby 和 ERB，可直接在目标机运行 `dotm plan` 求值。 [工作区查找顺序](./usage.md#workspace-discovery)

```bash
cd "$HOME"
dotm config
dotm plan
```

Git 工作区所需的 `git` 随目标软件安装。用管理员权限检查目标仓库的状态、历史和完整性。

```bash
sudo git -C /etc/dotm status
sudo git -C /etc/dotm log -1
sudo git -C /etc/dotm fsck
```

安装器在目标文件系统暂存并校验工作区后原子安装。续装能够复用相同的工作区。若已有不同的目录、符号链接，或主机声明占用仓库路径，安装器会报告冲突并保留原内容。

### 本机运行文件

装机时先发布工作区，再写入 `/etc/dotm/.current/` 下的运行文件。此目录由 root 管理，其他账号可以穿越目录来读取机器设置。系统私钥保持 `root:root`、`0600`。

| 文件或目录 | 用途 |
| --- | --- |
| `/etc/dotm/.current/config.toml` | 机器级设置。 |
| `/etc/dotm/.current/age.txt` | 系统 age 私钥。 |

应用配置时，系统环境快照生成在 `/var/lib/dotm/environment.json`，PAM 登录环境生成在 `/etc/security/dotm/`，服务专用环境值放在相应服务的 drop-in 目录。 [环境变量声明](./ruby-api.md#环境变量与登录会话)

在配置仓库根 `.gitignore` 添加 `/.current/`。安装器从所有工作区载荷排除根级 `.current`，并按需给目标 Git 仓库添加本地忽略规则。根级 `.current` 若已进入索引或随载荷保留的历史，需在构建前处理，否则构建会报错。

### 已有机器的旧路径 {#previous-system-paths}

升级已有机器时，由管理员先备份仓库、本机设置和系统私钥。将旧 `/etc/dotm/config.toml` 中的机器设置保存到 `/etc/dotm/.current/config.toml`，将匹配的 `/etc/dotm/age/keys.txt` 安装到 `/etc/dotm/.current/age.txt` 并保留 `root:root`、`0600`。

若旧版本已发布环境文件，在新版首次应用前备份旧文件、引用配置和目标状态库。检查 PAM、systemd 和自定义启动脚本是否仍引用 `/etc/dotm/.current/environment/`、更早的 `/etc/dotm/environment/` 或用户实际配置目录下的 `dotm/environment/units/`。首次应用新版时，dotm 可能清空旧的受管值文件。对仍需保留的独立引用，先将旧值复制到独立路径并保留原权限，再切换引用。PAM 值文件及其父目录须由 root 管理。systemd 引用变更后，重载对应的系统或用户管理器。

重新应用当前声明生成新文件并切换 dotm 管理的引用。用 `dotm config`、`dotm plan`、`dotm env exec` 及对应的登录和服务入口核对结果，再按预览清理已确认无引用的旧生成文件及空目录。

<a id="build-image"></a>

## 构建可直接 dd 的裸盘镜像

在原生 Arch Linux x86_64 管理机运行，可直接生成写入新系统硬盘的未压缩 GPT raw 镜像（默认 `install-<名称>.raw`，归调用者所有、权限 `0600`）。本机启用 `dotm.socket` 且当前账号属于 `dotm` 组时自动经 `/run/dotm/dotm.sock` 完成特权构建，无需 `sudo`：

```bash
dotm installer image build --host lab
dotm installer image build --host lab --mirror https://mirrors.ustc.edu.cn/archlinux --output lab.raw
dotm installer image build --host lab --no-identities --output lab.raw
```

未启用 `dotm.socket` 或当前账号不在 `dotm` 组时，可直接使用 `sudo dotm installer image build ...` 运行。若通过 `dotm.sock` 构建且需要配置 HTTP 代理或自定义工作目录，请在 `dotm.service` 的 systemd drop-in 中设置 `HTTP_PROXY`/`HTTPS_PROXY`/`NO_PROXY`、`DOTM_ARCH_WORK_DIR` 或 `DOTM_ARCH_AUR_CACHE`。

写入目标硬盘示例：

```bash
sudo dd if=install-lab.raw of=/dev/<目标盘> bs=4M status=progress conv=fsync
```

- 仅支持单块 GPT 磁盘布局（1 号分区为固定大小 ESP、2 号分区为根分区，支持 Btrfs 子卷、Snapper 及位于根分区之后的附加分区；不支持将 `/etc`、`/usr`、`/var`、`/boot` 等系统关键路径声明为延迟附加分区），镜像按最小适配容量生成。
- 首次启动复用 Arch 原生的 `systemd-repart.service`（不改动默认 `mkinitcpio` 钩子），按 `/etc/repart.d/*.conf` 自动将 GPT 备用头移至盘尾、扩容根分区及文件系统，并在存在声明的附加分区时按顺序创建与格式化；已挂载的非 swap 附加分区（如 `/home`）会通过 `CopyFiles=<挂载路径>:/` 自动迁移构建期落盘数据。
- 延迟分区里的[磁盘目录声明](./disks.md#disk-directories)在首启核验实际挂载后执行。首次失败可用 `dotm status` 和 `journalctl -u dotm-disk-directories.service` 查看；修复后可再次启动或运行 `dotm apply`。
- 工作区已初始化密钥且未指定 `--no-identities` 时，镜像内默认包含 `root:root 0600` 的 `/etc/dotm/.current/age.txt`；若无敏感密文，可加 `--no-identities` 跳过。若配置中没有已设密码的可登录账户，构建时会在控制终端提示设置初始密码。
- 构建过程使用 `EFI/BOOT/BOOTX64.EFI` 回退文件且不修改构建机自身的 UEFI NVRAM。安装和校验均通过后，构建日志显示一条引导成功结果。

<a id="write-image"></a>

## 通过 SSH 写入裸盘镜像

让远端主机从 Arch LiveCD 或 Linux 救援系统启动，使待覆盖的系统盘及其分区处于空闲状态。远端需要 Python 3、util-linux，以及 root SSH 登录或已有的 `sudo -n` 权限。发起端运行 `dotm` 和 OpenSSH 即可。

先预检目标盘，再开始写入。以下示例通过 `root` 登录 OpenSSH 别名 `lab-rescue`，目标是远端整盘 `/dev/vda`。也可用远端的 `/dev/disk/by-id/` 整盘路径。

```bash
dotm installer image write install-lab.raw --ssh root@lab-rescue --device /dev/vda --dry-run
dotm installer image write install-lab.raw --ssh root@lab-rescue --device /dev/vda
```

预检会显示磁盘路径、容量、可用的硬件标识和压缩模式。正式执行时，核对显示的目标，输入解析后的磁盘路径确认覆盖。自动化可显式传入 `--yes`。

默认使用 `zstd` 压缩，要求远端提供 `zstd` 解压命令。可传 `--compression openssh` 使用 SSH 内置压缩，或传 `--compression none` 关闭压缩。镜像直接写入目标盘。成功返回后可以从该盘启动，由 `systemd-repart` 扩容。如果写入过程中断，目标盘可能只写入了部分数据，重新执行会从盘首开始。

写入期间约每秒显示目标盘已写入的未压缩字节数、百分比和写入速度（MiB/s）。终端在同一行更新进度。重定向 stderr 或使用 `TERM=dumb` 时，进度逐行输出。接收完成时显示 100% 和平均写入速度，随后同步落盘。

<a id="build-image-ssh"></a>

### 通过 SSH 远程写入镜像

目标机已从 Arch Linux LiveCD 启动、管理机已生成 `install-lab.raw` 时，可通过 SSH 流式压缩写入目标整盘，无需先在目标机落盘：

1. **在 LiveCD 主机开启 SSH**：确认联网，查看 IP 并启用 `sshd`（Arch LiveCD 默认允许 root 密码登录）：

   ```bash
   ip a
   passwd
   systemctl start sshd
   ```

   其他发行版的 LiveCD 如禁止 root 密码登录，需先在 `/etc/ssh/sshd_config` 开启 `PermitRootLogin yes` 并重启 `sshd`。

2. **从管理机确认目标整盘并解除占用**：

   ```bash
   ssh root@<目标IP> 'lsblk -o NAME,SIZE,TYPE,FSTYPE,MODEL,TRAN,MOUNTPOINTS'
   ssh root@<目标IP> 'umount -R /mnt 2>/dev/null || true; swapoff -a'
   ```

   务必核对整盘设备名（如 `/dev/nvme0n1`、`/dev/sda` 或 `/dev/vda`）及磁盘字节容量（`lsblk -b` 须 ≥ `stat -c%s install-lab.raw`）。

3. **压缩流式传输并写入目标整盘**：

   ```bash
   # 检查目标机可用的压缩工具
   ssh root@<目标IP> 'command -v zstd || command -v gzip'

   # 双方都有 zstd（推荐）
   zstd -T0 -c install-lab.raw | ssh root@<目标IP> 'zstd -d -c | dd of=/dev/<目标盘> bs=4M conv=fsync status=progress'

   # 无 zstd 时改用 gzip
   gzip -c install-lab.raw | ssh root@<目标IP> 'gzip -d -c | dd of=/dev/<目标盘> bs=4M conv=fsync status=progress'
   ```

   ::: warning 注意
   - `of=` 须填写整盘设备，不要填写分区（如 `/dev/nvme0n1p1`）。
   - 管道已占用 `stdin`，不要在远端命令中使用需要交互输入密码的 `sudo`；请直接使用 `root` 登录或预先配置免密 `sudo`。
   - 网络不稳定时，改为先用 `scp`/`rsync` 传到目标机容量足够的临时目录或空闲盘，校验后再本地解压写入；若镜像内含明文 `/etc/dotm/.current/age.txt`，写入完成后及时删除临时副本。
   :::

4. **校验写入结果**：读回目标盘开头与镜像等长的字节比对 SHA-256：

   ```bash
   SIZE=$(stat -c%s install-lab.raw)
   sha256sum install-lab.raw
   ssh root@<目标IP> "head -c $SIZE /dev/<目标盘> | sha256sum"
   ```

5. **刷新分区表并重启**：

   ```bash
   ssh root@<目标IP> 'sync && partprobe /dev/<目标盘> && reboot'
   ```

   重启前移除 LiveCD U 盘或卸载虚拟机 ISO，确认目标机以 **64 位 UEFI 模式**启动且**关闭 Secure Boot**。首次启动时 `systemd-repart.service` 会自动扩容并迁移已挂载的附加分区数据。

## 在 LiveCD 上预览

```bash
bash install-lab.sh plan
bash install-lab.sh plan --mirror https://mirrors.ustc.edu.cn/archlinux
bash install-lab.sh plan --offline --resources /usb/install-lab.tar.zst
bash install-lab.sh plan --identity /usb/identity.txt --device system=/dev/vda
```

有同名归档时先检查配对，否则预览联网方案。可以用 `--online` 忽略同目录归档，或用 `--offline` 要求资源在现场可读。配对错误会终止预览。联网模式下可用 `--mirror <URL>` 或环境变量 `DOTM_ARCH_MIRROR` 临时改用其他 pacman 镜像源（`--mirror` 不能与离线模式同用）。预览展示选盘、启动模式、镜像源、软件来源和待确认项，不联网或修改目标盘。选盘未绑定时，分别列出已有布局和空白系统盘对应的重建范围。加 `--unlock` 可以提前验证脚本内置密钥及该主机的全部引用密文。

## 在 LiveCD 上安装

从 Arch Linux x86_64 LiveCD 启动，以 root 运行脚本。先检查选盘、安装介质和归档。安装器使用 LiveCD 的 `/mnt`，请先卸载其下的挂载并清空目录。脚本、资源包和现场私钥应位于独立介质。

```bash
bash /run/media/installer/install-lab.sh --device system=/dev/vda
bash /run/media/installer/install-lab.sh --mirror https://mirrors.ustc.edu.cn/archlinux --device system=/dev/vda
bash /run/media/installer/install-lab.sh --offline --device system=/dev/vda --preserve-data
```

现场会重新核对固件、磁盘、资源、密钥和登录方式。根、`/usr` 及安装要执行程序的路径必须允许执行。安装所需的 `/etc`、`/var` 等路径必须可写。独立文件系统按软件和工作区的实际写入位置核对可用空间，共用同一 Btrfs 分区的子卷合用该分区的容量。数据盘默认保留，询问时只有明确同意才进入重建候选。可用 `--preserve-data` 保留全部数据盘，或用 `--format-data data` 明确申请重建某块数据盘。用 `--keep system/root/@home` 或 `--rebuild system/root/@root` 明确选择对象，实际名称以预览和磁盘声明为准。系统盘兼容现有布局时默认重建系统根。独立 HOME 中已有的账户目录需要匹配声明的 UID 和数字 `primary_group`，并确保该组在新系统存在。

LiveCD 须以 64 位 UEFI 模式启动，关闭 Secure Boot，并使用挂载到 `/boot` 的 GPT ESP。生成脚本时会核对磁盘布局。可在管理机运行只读的 `plan`，预览会提示当前固件是否支持安装。该 ESP 必须在本轮获准新建或重建。例如在保留 HOME 的重装中，向脚本传入 `--rebuild system/esp`，具体盘和分区名称以预览为准。若选择保留现有 ESP，安装器在写盘前停止，因为 `bootctl install` 会写入 EFI 回退文件。引导器日后由 Arch 的 systemd 更新服务维护，内核和 initramfs 由原生 pacman 钩子维护。

手写 ESP 挂载选项时，可使用 `umask=0077`。分别配置 `fmask` 和 `dmask` 时，两者都须禁止组和其他用户写入。安装器为省略的掩码使用 `0077`。

有可用的本地密码账号时，按提示输入 `y` 确认。若需要设置初始密码，在控制终端输入两遍，脚本会校验并在装机时写入新系统。随后对每块将擦除的磁盘按提示输入 `y` 确认。等待全部核验和确认完成后，安装器才开始写盘。

软件从预先验证的本地事务安装，主机配置通过 chroot 在交付前应用。安装器输出报告路径，列出已完成的阶段、按策略跳过的动作、将在新系统启动时生效的服务，以及关闭独立自动连接的目标 NetworkManager 连接。完成后移除介质，手动重启。

全新 Btrfs 安装中，根子卷里的 `/var/lib/machines` 和 `/var/lib/portables` 会以普通目录初始化，避免系统软件在默认布局中自动创建妨碍重装的嵌套子卷。已有目录和独立挂载继续保留。选择性重装发现待重建对象包含未选中的嵌套子卷时会停止。

## 暂存与恢复

软件暂存在 LiveCD 的 `/tmp`。临时空间不足时，用 `--work-dir DIR` 选择容量足够且由 root 管控的绝对目录。联网安装还需要可执行的暂存文件系统。需要跨 LiveCD 重启保留安装记录时，首轮使用 `--state DIR` 指向独立可写介质上的新目录，联网时还需要保留同一工作目录中的资源。默认状态目录 `/run/dotm-install-<主机>` 随 LiveCD 重启丢失。

安装器保留已验证的磁盘身份绑定。首次开机后的 `dotm plan` 使用该绑定核对现有挂载。之后可从同一份磁盘声明管理 `/etc/fstab`。参见[日常管理已格式化的数据盘](./disks.md#日常管理已格式化的数据盘)。

写盘中断后查看状态目录中的 `report.json`。沿用同一脚本、介质、设备绑定、密钥及暂存位置运行：

```bash
bash /run/media/installer/install-lab.sh --resume \
  --state /run/media/state/lab --work-dir /run/media/state/cache \
  --device system=/dev/vda
```

重试恢复已确认的选择，核对安装输入、设备和已完成步骤，再继续未完成的阶段。磁盘操作中断且结果无法核对时停止，报告需要人工检查的对象。恢复时保留原安装 ID，已成功的安装动作按配置应用记录跳过。安装器会核对目标端配置库，只在确认此前的成功记录仍在时继续。
