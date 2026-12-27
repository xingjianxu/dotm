# Arch LiveCD 安装脚本

`dotm installer script -H <名称> [-o <路径>] [--offline] [--mirror <URL>] [-i <私钥路径> | --no-identities]` 在管理机为指定主机生成 Linux x86_64 Arch LiveCD 可执行的 Bash 脚本。

## 工作区声明和生成

在 `hosts/<名称>.rb` 或 `hosts/<名称>/host.rb` 声明可选的顶层 `install do ... end`，磁盘布局继续使用内联 `disks` 或 `hosts/<名称>/disks.rb`。同一主机只能声明一块挂载到 `/` 的系统根。普通构建跳过 `install` 块，并从 `disks` 生成日常挂载声明。

安装要求 x86-64 UEFI/GPT，并将本轮新建或获准重建的 FAT32 ESP 挂载到 `/boot`。默认通过[原生 systemd-boot 流程](install-boot.md#native-systemd-boot)安装 Arch 的 `linux` 内核。用主机入口的 `boot` 块设置内核用途及启动参数，同一声明供日常 `plan` 和 `apply` 使用。无版本标记时用原有的 `boot bootloader: :systemd_boot` 语法。两个版本的 `install` 块均拒绝旧 `bootloader` 和 `kernel` 方法。

| `install` 块声明 | 值 | 默认值 |
| --- | --- | --- |
| `dotm_channel` | `:latest`、`:stable` 或正式版本标签字符串，例如 `"v1.2.3"` | `:latest` |
| `mirror` | HTTPS 或本地 `file:///` 镜像根地址。无版本标记的主机也接受含 `$repo`/`$arch` 的 pacman 模板 | `"https://mirrors.tuna.tsinghua.edu.cn/archlinux/$repo/os/$arch"` |

Arch 后端给镜像根地址补全 `/$repo/os/$arch`。新版主机的 pacman 模板可通过安装器的 `--mirror` 或环境选项传入。`dotm installer script --mirror <URL>` 可在构建时覆盖主机声明的 `mirror`（或默认 TUNA 镜像源），同时作用于离线资源准备和联网脚本的默认镜像源。现场执行或预览导出脚本时，可通过 `--mirror <URL>` 或 `DOTM_ARCH_MIRROR` 覆盖默认镜像源（优先级：脚本 `--mirror` > `DOTM_ARCH_MIRROR` > 构建 `--mirror` > `install { mirror }` > 默认 TUNA）。`--mirror` 与 `--offline`、`--resources`、`--resume` 互斥。

生成器复用普通配置包的求值、密文验证和编码，从有效资源取得 Arch 软件、AUR 软件、账号和引导信息。具体模块提供合并后的安装网络与 Rust 工具链数据。联网脚本、离线资源和裸盘镜像共用这些输入及包中的发行能力要求。Wi-Fi 的 `psk_secret:` 与普通构建按[同一套密文路径规则](secrets.md#secret-paths)解析，安装网络描述用配置包内对应的密文 blob 摘要标识口令。磁盘和安装选项的求值记录其读取文件。发布前复核普通包与安装描述所用的文件和声明，拒绝发布发生变更的输入。安装器拥有 `/etc/fstab`、`/var/lib/dotm/disk-binding.json`、磁盘声明中挂载点的系统 mount/automount 单元、磁盘声明所需的 Snapper 文件和引导策略的受控路径。生成时按路径组件检查冲突，并按 FAT 规则比较 ESP 内文件名的大小写。错误会列出主机声明及安装器所管理路径的来源。

默认在调用者当前目录生成 `install-<名称>.sh`。若指定 `--offline`，在本机原生 Arch Linux x86_64 上按发布渠道选定并核验 dotm 发布证明和软件包 SHA-256，再准备配对资源归档。归档取脚本路径去掉末尾 `.sh` 并追加 `.tar.zst`。产物先在输出目录内新建的 `0700` 私有目录中暂存并验证，再以 `0700` 发布脚本、以 `0600` 发布归档。发布时直接替换同名的普通文件或符号链接，目录和其他类型的输出路径会导致报错。生成器输出每个产物的 SHA-256。离线资源包含签名软件和安装材料；包格式、来源及构建环境见安装资源规范。生成联网脚本时仅发布脚本，发布物的选择留到现场。

<a id="installed-workspace"></a>

## 随安装器交付工作区

`dotm installer script` 和 `dotm installer image build` 默认打包本次求值所用的工作区，安装在 `/etc/dotm`。两个入口共用载荷和校验。LiveCD 脚本内嵌工作区，配对软件归档仍走独立的[安装资源流程](install-resources.md)。裸盘镜像由调用账号打包，root 直跑和 socket 代理使用同一格式的已校验输入。

- 非 Git 工作区保留现有文件树。Git 工作区及链接工作树生成可独立使用的 Git 仓库，保留历史、分支、标签、当前 `HEAD`、暂存区、未暂存修改和未忽略的新文件，以及远端地址、fetch、push 和分支跟踪设置。打包排除构建机 Git 钩子、凭据设置、外部对象库引用及本轮构建输出和暂存内容。工作树定位和独立仓库的完整性检查分别参照 [Git 工作树路径](https://git-scm.com/docs/git-rev-parse) 和 [Git 对象检查](https://git-scm.com/docs/git-fsck)。
- 无法完整嵌入工作区依赖或 Git 对象时报告错误。工作区载荷上限为压缩后 128 MiB，展开后的归档流上限为 4 GiB。发布前重新核对工作区载荷与构建输入的一致性，拒绝发布发生不一致的产物。
- 安装器将解包大小计入承载 `/etc/dotm` 的目标文件系统空间预算。在目标文件系统私有暂存，校验后原子落盘。仓库内容归 `root:dotm`，根目录为 `0771`，其他目录为 `0770`，普通文件为 `0660`，可执行文件为 `0770`，便于 `dotm` 组内账号读写配置。根目录允许其他账号穿越，以便访问本机设置。完成前复核已安装的工作区。恢复时复用与载荷一致的仓库。遇到内容不同的已有目录、仅有运行文件的目录、符号链接或声明冲突时，保留原内容并报告错误。`/etc/dotm` 由安装器占用，生成时按路径组件核对有效配置声明。

LiveCD 重装时会在写盘前检查可定位的现有工作区。显式整盘重建时，如果无法按声明定位旧挂载，安装器按整盘擦除流程确认该磁盘。

### 本机运行文件

安装器先发布仓库，再写入或生成本机运行文件。根级 `.current/` 归 `root:root`，目录权限为 `0755`，只允许 root 写入。恢复时分别核对仓库内容和运行文件，并保留可继续使用的运行文件。

| 路径 | 用途 |
| --- | --- |
| `/etc/dotm/.current/config.toml` | 机器级 `host` 和 `aur_user` 设置。 |
| `/etc/dotm/.current/age.txt` | 系统 age 私钥，归 `root:root`，权限 `0600`。 |

配置应用按[环境文件规范](environment.md#目标端的文件与调用入口)在工作区之外生成系统环境快照、PAM 登录环境和服务专用环境文件。

Git 工作区在根 `.gitignore` 中约定添加 `/.current/`。两类工作区的安装载荷均排除根级 `.current`。打包保持源工作树和暂存区，必要时给目标仓库的 `.git/info/exclude` 添加同一规则。如果索引或将保留的 Git 历史包含根级 `.current` 路径，构建报错。 [Git 忽略规则](https://git-scm.com/docs/gitignore)

装机后 `dotm config`、`dotm plan` 和 Fish 主机名候选按相同顺序发现工作区。详见 [dotm 自身的本地设置](cli.md#dotm-自身的本地设置)。

## 工作区身份和现场解锁

初始化工作区密钥后，生成器默认读取发起端的 `/etc/dotm/.current/age.txt`。可用 `-i` 或 `--identity` 指定调用者可读的原生私钥或口令加密副本。生成器核对私钥与工作区公钥匹配，再用控制终端输入并确认的安装口令加密私钥并嵌入脚本。选用加密副本时，先用原口令解锁，再设置不同的安装口令。

`--no-identities` 与生成时的 `--identity` 互斥。选用 `--no-identities` 时，由操作者在 LiveCD 上通过脚本的 `--identity PATH` 提供原生私钥或口令加密副本。新工作区无公钥且无敏感项时跳过身份处理。配置包仅包含所选主机引用的密文。

带公钥的脚本附带固定的 Arch x86_64 age 和 age-keygen。生成器从 Arch 已验签版本 `age-1.3.2-1` 的包提取这两个程序，固定软件包和每个程序的 SHA-256。生成时优先使用 Arch 软件缓存 `/var/cache/pacman/pkg`，也可通过 `DOTM_INSTALL_AGE_PACKAGE` 指定同一个本地软件包，缺包时从 Arch Linux Archive 下载。LiveCD 预检验证工具载荷，核对恰好一把原生私钥及其公钥，并对配置包内所有引用密文验证解密。口令交给控制终端，明文身份和解密数据只保存在受限 tmpfs，脚本退出时清理。

## 现场预览与资源配对

`bash SCRIPT plan` 展示选盘、布局、引导、软件和待确认项。可传 `--device DISK=/absolute/path` 给动态盘绑定现场设备。固定盘由主机声明提供。已绑定整盘的预览会按设备层次显示现有分区。预览不联网、不修改所选磁盘、不启动配置应用。预览默认将解锁标为待确认，`plan --unlock` 可验证随附密钥，`plan --identity PATH` 可核对现场私钥。

- 未指定模式时优先使用脚本同目录的同名配套归档。无配套文件时显示联网流程。
- 显式 `--online` 忽略同目录资源。显式 `--offline` 要求本地资源。
- `--resources PATH` 指定配对归档，不能与 `--online` 同用。两种模式互斥。
- 发现损坏、错配或无法读取的配套文件时终止，禁止自动进入联网流程。预览按受信任脚本固定的整体 SHA-256 检查归档并展示已选 dotm 渠道、版本、提交、包摘要，以及 Arch 镜像源和配套的 AUR、Rust 来源。现场预检另核对资源清单和逐项内容。联网预览列出当前生效的 Arch 镜像源与预计来源，软件版本在现场选定。

## 安装、登录和完成条件

在 Arch Linux x86_64 LiveCD 中以 root 执行 `bash SCRIPT`，用 `--device DISK=PATH` 指定动态盘。安装根使用预先核对为空且无挂载的 `/mnt`。安装器在私有挂载命名空间建立目标挂载，保护 LiveCD、安装脚本、私钥、资源、暂存区及状态目录所依赖的设备。接口沿用 [选择性重装](disks.md) 的整盘、分区与子卷策略。数据盘默认询问是否授权擦除，默认回答为否。可传 `--preserve-data` 或对指定数据盘使用 `--format-data DISK`，预览和实装均支持重复传 `--keep OBJECT` 或 `--rebuild OBJECT`。同一对象只能选择一次。相应的擦除授权仍需在控制终端按盘输入 `y` 确认。

实际安装重新核验脚本、固件、软件能力、资源签名和摘要、磁盘布局、保护路径、保留对象及安装设备。离线模式完全跳过临时接入。在线模式按 LiveCD 网络接入规则准备资源，选择改用离线资源时重新校验脚本的配对归档及其介质。工作区私钥和明确引用的解密文件保存在受限 tmpfs，私钥在 chroot 应用前以 root:root、0600 安装到目标的 `/etc/dotm/.current/age.txt`。保留 HOME 中已有的账户目录需要用声明的 UID 和数字主 GID 校验，保留其原属主。

清盘前核对本地登录。选择声明了有效本地密码、未锁定且 Shell 允许登录的账户，在控制终端输入 `y` 确认。优先选择具备该条件的 root，其次按账号名排序。没有配置密码的合格账户可现场设置初始密码，口令只通过控制终端输入两遍，对显式锁定或禁止登录的账户不作变更。初始密码在配置应用后写入并复核。预检、登录确认和全部逐盘确认通过后开始写盘。

目标系统经 R1 的已验签 `pacman --root` 完整本地事务落盘。D2 快照配置复用事务已装软件，B1 绑定实际设备和文件系统 UUID 并通过 `arch-chroot` 生成和验证引导。chroot 内的 `__install-apply` 使用同一已验证配置包和安装 ID 完成应用。实时服务操作留待系统正常开机行为，部署在安装中完成。读取最终 fstab、目标登录记录与引导产物，在卸载本轮挂载后提示移除介质并手动重启。 若磁盘挂载点承载安装器写入的系统路径或下级挂载，挂载块中的 `directory "."` 必须保持 root 所有且不给组或其他用户写权限。安装器可在核验独立数据挂载后接受声明的属主和权限。

LiveCD 安装器在已核验目标挂载上生成并复核带 dotm 围栏的 fstab。它在 `root:root 0755` 的 `/var/lib/dotm/` 下原子写入 `root:root 0600` 的 `disk-binding.json`。绑定格式为 `schema: 1`，包含 `host` 和 `partitions`。每项记录 `disk`、`partition`、`fs`、`uuid` 和 `partuuid`。内部安装应用只登记已有的 fstab 归属，后续由[日常挂载管理](disks.md#daily-fstab)维护。

## 暂存、阶段报告和恢复

软件默认在 `/tmp` 中暂存。用 `--work-dir DIR` 指定已有的安全目录。目录必须由 root 控制，联网准备需要可执行文件系统。软件、安装包解包和临时签名检查使用该目录，避免占用 LiveCD 根覆盖层。生成时校验根和关键操作系统路径的挂载语义。根及关键可执行路径须允许执行，安装路径须可写。chroot 和包事务会自己挂载 `/dev`、`/proc`、`/run`、`/sys` 和 `/tmp`，这些目录不能在安装布局中单设挂载。现场启动时复核布局。授权擦除前，安装器从已核验软件包的文件清单把空间预算按最长挂载路径分配至物理分区，Btrfs 同分区的各子卷使用同一可用空间。预算包括包库、日志、ESP 引导产物、Rust 本地镜像和用户工具链。Pacman 的包缓存、已安装包数据库和目标密钥环目录必须可写。已安装包数据库的预算计入承载 `/var/lib/pacman/local` 的文件系统。ESP 使用引导预检的容量要求。持有磁盘锁后再次核对可用空间。

`--state DIR` 在执行磁盘操作前输出安装凭证，默认 `/run/dotm-install-<主机>`。跨 LiveCD 重启需要把状态保存在独立可写介质，在线安装还要保留已预取且固定摘要的软件目录。恢复命令为 `bash SCRIPT --resume --state DIR`，重传相同的设备绑定、现场私钥和自选暂存目录。离线恢复使用原配对归档，在线恢复使用之前预取的软件。保留原安装 ID 并重新核对脚本、主机、配置包、资源清单、介质、引导布局和设备证据。结果未能读回的磁盘操作停止恢复并要求检查。已核对完成的磁盘阶段直接继续挂载和安装。已成功的配置动作由目标应用状态判定，失败或结果未知的动作进入同一次安装的恢复逻辑。安装记录保留配置应用的阶段凭证。恢复时以只读方式核对目标 SQLite 状态库的主机绑定、安装 ID、配置包摘要、成功的运行及已记账的动作。状态库缺失、回退、无法验证或中断后的配置结果无法确定时停止，保留记录供检查。已有配置报告记载成功运行或动作而恢复凭证不足时，也会在写入前停止。

状态目录内的 `report.json` 记录安装 ID、主机、执行模式、当前阶段和结果、磁盘决策、引导方式、软件版本与摘要、登录账号、动作来源及状态、服务启用状态。报告区分已执行成功、此前成功、按安装策略跳过、待执行、失败和结果未知。LiveCD 上未运行的服务显示为开机生效或跳过实时操作。报告、控制台和恢复记录禁止保留未脱敏配置、敏感明文、口令、私钥或相应明文摘要。

## 安装编排接口

生成脚本的引导代码核对各个固定载荷的 SHA-256，在私有 tmpfs 目录解包，加载资源、引导与运行时定义，通过 `install_main "$@"` 委托现场编排。

| 变量或函数 | 约定 |
| --- | --- |
| `INSTALL_SCRIPT`、`INSTALL_DIR` | 实际脚本绝对路径、已验证的私有描述目录 |
| `install.json` | 版本 `schema: 1`、主机、引导器、有序内核、dotm 发布渠道、默认 Arch 镜像源（`arch_mirror`）、配置包摘要、工作区公钥、引用密文的工作区相对路径与 blob 摘要。离线生成另含配对资源清单与归档 SHA-256，以及取自同一清单的 `resource_sources` 来源摘要 |
| `layout.json`、`network.json`、`requirements.json` | 磁盘、LiveCD 网络和软件需求描述，各使用 `schema: 1` |
| `bundle.tar.zst`、`disk-data.sh`、`disk-runtime.sh` | 普通配置包、磁盘常量和可复用的分阶段磁盘函数 |
| `install_select_resources MODE EXPLICIT_PATH` | `MODE` 为 `auto`、`online` 或 `offline`。成功会设置 `INSTALL_MODE`，离线时同时设置经校验的 `INSTALL_RESOURCES_ARCHIVE` |
| `install_check_resources OUTPUT_DIR` | 离线时通过固定清单 SHA-256 检查并解包归档。调用方提供安全暂存区内尚不存在的输出目录 |
| `install_unlock EXPLICIT_IDENTITY` | 私钥验证成功后设置 `INSTALL_IDENTITY`。可供 LiveCD 网络读取的单项在 `$INSTALL_SECRETS/<blob SHA-256>`，即 `$INSTALL_DIR/secrets/<blob SHA-256>`。无密钥时保持为空 |
| `install_on_exit STATUS` | 编排可定义此钩子，先清理其拥有的挂载、临时网络及软件暂存，再由引导代码删除 `INSTALL_DIR` |

<a id="build-image"></a>

## 裸盘镜像与 systemd-repart

`dotm installer image build -H <名称> [-o <镜像路径>] [--mirror <URL>] [-i <私钥路径> | --no-identities]` 在原生 Arch Linux x86_64 管理机运行，复用现有主机求值、配置包编码、资源准备（`prepare-arch.sh` / `resources.py`）、`install_apply`、`boot.py` 与登录校验逻辑，输出可直接 `dd` 写入新系统硬盘的未压缩 GPT raw 镜像（默认当前目录 `install-<名称>.raw`，权限 `0600`）。镜像按[工作区交付规则](#installed-workspace)安装并校验 `/etc/dotm`。

- **特权代理与执行权限**：当本机启用了 `dotm.socket` 且当前账号属于 `dotm` 组（非 `root`）时，工作区读取、Ruby/ERB 求值、打包、基础布局校验与无密文登录预判（及初始密码采集）始终在调用账号下运行；特权阶段（读取 `/etc/dotm/.current/age.txt` 解密敏感密文、`channel.sh resolve` 与 `dotm` 包下载、资源准备及 `unshare`/`losetup`/`mkfs`/`mount`/`arch-chroot` 构建镜像）自动经 `/run/dotm/dotm.sock` 交由 `dotm.service`（`dotm __build-image`）执行，服务端透传自身环境中的 `HTTP_PROXY`/`HTTPS_PROXY`/`NO_PROXY`（大小写）及 `DOTM_ARCH_WORK_DIR`/`DOTM_ARCH_AUR_CACHE`。服务端完成构建后以 `O_RDONLY | O_NOFOLLOW` 打开镜像、立即删除临时暂存目录，再经 `SCM_RIGHTS` 将只读文件描述符传回客户端；客户端校验大小与 SHA-256 后以调用者归属、权限 `0600` 原子发布到目标路径。客户端中途断连时，服务端向子进程组发送 `SIGTERM`（超时升级 `SIGKILL`）以触发卸载与 loop 清理。以 `root` 运行（如 `sudo dotm installer image build`）时沿用本地直跑路径；非 `root` 且无法连接 `/run/dotm/dotm.sock` 时报错返回退出码 `1`。
- **布局范围**：首版仅支持单块 GPT 磁盘布局，要求 1 号分区为固定容量的 FAT32 ESP（挂载 `/boot`）、2 号分区为 Linux 根分区（`btrfs`、`xfs` 或 `ext4`），支持 Btrfs 子卷、Snapper 及位于根分区之后（分区号 `> 2`）的声明附加分区；多盘、MBR、非 `(1, 2)` 的 ESP/根分区顺序、ESP `:remaining`、同时将根和附加分区设为 `:remaining`、同一非 swap 附加分区声明多个挂载点，以及将系统关键路径（`/etc`、`/usr`、`/var`、`/boot`、`/dev`、`/proc`、`/run`、`/sys`、`/tmp`、`/bin`、`/sbin`、`/lib`、`/lib64` 及其子路径）声明为延迟附加分区的布局在准备资源前拒绝。
- **分区与扩容**：镜像内仅创建最小适配容量的 ESP 与根分区（根分区使用 GPT x86-64 root 类型 GUID `4f68bce3-e8cd-4db1-96e7-fbcaf984b709`）。首次启动复用 Arch 原生启用的 `systemd-repart.service`（不改动默认 `mkinitcpio` 钩子），按 `/etc/repart.d/20-root.conf`（`GrowFileSystem=yes`）自动将 GPT 备用头迁移到盘尾并扩容根分区，同时在 `/etc/fstab` 的 `/` 条目附加 `x-systemd.growfs` 触发 `systemd-growfs-root.service` 在线扩容根文件系统。声明的附加分区写入 `/etc/repart.d/30-*.conf`，使用 `PARTUUID` 与 `/etc/fstab` 对齐；已挂载的非 swap 附加分区（如 `/home`）额外写入 `CopyFiles=<挂载路径>:/`，在首启创建新分区时迁移构建期落盘数据，避免空白分区遮盖文件。镜像发布前会为这类挂载补齐尚不存在的来源目录，并保留已有目录内容与权限。同时附加 `/etc/systemd/system/systemd-repart.service.d/10-dotm-order.conf` 确保在 `local-fs-pre.target` 和 `swap.target` 前完成创建与格式化。
- **磁盘绑定**：镜像中的 ESP 与根分区记录实际 UUID 和 PARTUUID。首启延迟创建的分区记录由 repart 采用的 PARTUUID，并暂时留空文件系统 UUID。日常应用在首启后按实际设备解析 UUID。
- LiveCD 的安装应用与镜像构建都在目标账号就绪后为已挂载分区处理 `directory`。镜像将延迟分区的目录任务记录到目标状态库。在首次启动时，`dotm-disk-directories.service` 等待本地文件系统，然后依照原绑定核对 PARTUUID、文件系统和挂载位置。执行失败时记录原因，每隔 30 秒重试，单次启动最多尝试三次。任务失败不阻止正常启动，待处理记录可在下次启动或正常 `dotm apply` 时收敛。
- **引导与 NVRAM**：调用 `boot.py install/verify --no-variables` 安装 `systemd-boot`、`EFI/BOOT/BOOTX64.EFI` 回退文件及启动项，避免改动构建机自身的 UEFI NVRAM。
- **私钥与登录**：工作区存在公钥且未传 `--no-identities` 时，默认与 `dotm installer script` 一致将私钥以 `root:root 0600` 写入镜像内 `/etc/dotm/.current/age.txt` 并给出安全提示；传 `--no-identities` 时跳过私钥写入，但配置若引用敏感密文则报错拒绝。若配置中不存在已设密码的可登录账户，经 `dotm.sock` 构建时先由客户端通过 `installer.py login-plan` 预判并在控制终端两次采集密码生成 sha512-crypt 哈希行随流传入，服务端校验文件属主、权限、账号与哈希格式后写入并复核；`root` 直跑且无预置哈希时直接在控制终端交互设置。
- **冲突保留路径**：额外保留 `/etc/repart.d/` 和 `/etc/systemd/system/systemd-repart.service.d/`，避免主机声明与其冲突。

<a id="write-image"></a>

## 通过 SSH 写入裸盘镜像

`dotm installer image write <镜像> --ssh <目标> --device <整盘> [--compression zstd|openssh|none] [--dry-run | --yes]` 在发起端打开 `installer image build` 生成的 512 字节逻辑扇区 GPT raw 普通文件，通过 SSH 将镜像流式写入远端整盘。命令可在任意目录运行。`--ssh` 接收 OpenSSH 别名、主机名或 IP，可带 `user@`。`--device` 是远端整盘的绝对路径，可使用 `/dev/disk/by-id/` 下的整盘别名。

远端从 Arch LiveCD 或 Linux 救援系统启动，需要 Python 3、util-linux 及 root SSH 登录或现有的 `sudo -n` 授权。发起端随 SSH 命令携带写入程序。三种传输模式如下。

| 模式 | 传输行为 |
| --- | --- |
| `zstd`（默认） | 由 dotm 在本地压缩，远端通过 `zstd` 解压并直接写盘。预检检查远端解压器。 |
| `openssh` | 请求 OpenSSH 压缩，由 SSH 服务端协商。 |
| `none` | 关闭 SSH 压缩，直接发送镜像字节。 |

写盘前在同一 SSH 会话中以排他方式打开目标，核对整盘类型、占用情况、可写性、字节容量和逻辑扇区。展示目标、解析后的路径、容量、可用的型号和设备标识以及压缩模式后，默认通过本地控制终端输入解析后的路径确认。`--dry-run` 只读预检。`--yes` 跳过终端确认，仍执行预检。这两个选项互斥。

确认后从偏移零开始写入。写入期间约每秒向 stderr 报告已写入的未压缩字节数、向下取整的百分比和上次报告以来的写入速度（MiB/s）。在支持原地刷新的终端上，这些进度更新共用一行。stderr 重定向或 `TERM=dumb` 时，每次更新独占一行。接收完成时报告 100% 和接收写入阶段的平均速度，随后同步落盘。发送和接收的镜像字节数一致、压缩流完整、远端同步落盘且 SSH 成功退出时才报告成功。开始写入后发生传输、解压或设备错误时返回非零，磁盘可能只写入了部分数据。重新执行会从盘首开始。写入范围为镜像本身，首次引导后由镜像内的 `systemd-repart.service` 扩容。
