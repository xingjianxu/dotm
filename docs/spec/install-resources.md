# Arch LiveCD 安装资源

联网预取和离线打包共用同一资源目录。生成器从主机配置、支持的引导和磁盘选项以及配置包所需软件派生需求。安装器应在授权擦除前完成目录校验、Arch 签名验证及对空白包数据库的事务预检。联网预取完成后也用本地材料安装。

## 准备输入

`src/install_cli/prepare-arch.sh REQUIREMENTS_DIR OUTPUT_DIR` 在原生 Arch Linux x86_64 运行。输出目录必须尚未存在，父目录必须已存在。非 root 调用通过 sudo 执行构建和验证，再将清单覆盖的载荷传给降权进程校验并发布。root 的暂存目录和临时密钥环始终保留原有访问限制。

| 文件 | 内容 |
| --- | --- |
| `requirements.json` | UTF-8 JSON，`schema: 1`，主机名 `host`，官方包名、包组及提供项数组 `packages`，AUR 包名数组 `aur`，Rust 需求数组 `rust`。 |
| `dotm.json` | 发布渠道验证器已核对发布者证明后的 JSON，含版本、包修订、架构、发布 URL、提交、摘要和能力。 |
| `dotm-<version>-<pkgrel>-x86_64.pkg.tar.zst` | 与已验证发布清单配对的 Arch 包，由调用方在准备前取得。 |

需求文档可指定 `dotm_channel`（`latest`、`stable` 或正式标签）和 `required_capabilities` 数组。准备时核对所选包的实际身份、能力、架构和摘要。选择渠道与验证发布者在调用该入口前完成。

随安装器交付工作区时，需求清单包含 `installed-workspace`。所选发行包须支持 `/etc/dotm` 和 `.current` 布局，渠道校验在目标写盘前验证该能力。

嵌入 Git 工作区时，安装器将官方 `git` 纳入 `packages`，由联网预取、配对离线资源及裸盘镜像共用的目标软件事务解析并验签。工作区载荷随安装器交付，软件准备环境只接收软件需求和发行物。 [工作区交付规则](install.md#installed-workspace)

`rust` 的每项沿用内置 `dev/rust` 管理的工具链 JSON，含 `mirror`、`default_toolchain` 与 `toolchains`。工具链条目含 `profile`、`components` 和 `targets`。声明 Rust 资源时，目标事务须包含官方 `rustup` 与 `python` 包。Rustup 使用同一镜像下锁定的渠道清单、组件和目标包。准备时核对上游清单和组件的 SHA-256。缺少请求的工具链、组件或目标时停止准备。

## 联网预取

LiveCD 连通软件来源后，在独立于待安装磁盘的私有工作区预取资源。验签工具、包数据库、下载缓存和密钥环也放在此工作区。工作区须允许执行程序，并有足够空间容纳临时验证环境和完整的软件事务。

安装器从本轮选定的最新 Arch pacman 镜像源解析 `github-cli` 及其依赖，使用 LiveCD 自带的 Arch 信任材料核对每个包的官方签名，通过空包数据库事务检查依赖，再将已验证的文件暂存到临时 Arch 根。获取 GitHub 和 Sigstore 的信任根及核对发行证明时，`gh` 在该根中使用临时配置及 LiveCD 的 DNS 和 TLS 信任。LiveCD 的全局 pacman 配置、已装软件和密钥环保持原状。此阶段遇到签名、依赖或连接错误即停止预取。[Arch 官方 github-cli 包](https://archlinux.org/packages/extra/x86_64/github-cli/) · [GitHub CLI 信任根](https://cli.github.com/manual/gh_attestation_trusted-root)

安装器按脚本指定的 dotm 渠道取得一次发行索引，核对发布者、全部所需能力和配套软件包的 SHA-256。随后释放临时验证环境，在同一 Arch 镜像源上调用 `prepare-arch.sh`。该入口单独取得软件需求和已验发行物，构建环境不接收配置包、解锁密钥或网络凭据。输出目录和解包归档遵守同一清单格式，授权擦除前仍须核对资源及空白 pacman 事务。

## Arch 软件事务

- 默认直接使用最新的 TUNA 官方镜像源 `https://mirrors.tuna.tsinghua.edu.cn/archlinux/$repo/os/$arch`，不再使用 Arch Linux Archive 仓库快照。可通过主机声明 `install { mirror ... }`、构建选项 `dotm installer script --mirror <URL>`、安装脚本选项 `--mirror <URL>` 或环境变量 `DOTM_ARCH_MIRROR` 指定其他 HTTPS 或本地 `file:///` pacman 镜像源。传入镜像根地址（如 `https://mirrors.ustc.edu.cn/archlinux`）时自动规范化为 `/$repo/os/$arch` 模板；传入含占位符的模板地址时仅允许 `$repo` 与 `$arch` 且必须包含 `$repo`。`core`、`extra`、`multilib` 三份官方仓库共用该镜像模板。
- 基础事务补齐 `base`、`archlinux-keyring`，并在全新的 pacman 数据库中展开官方包组、虚拟提供项和依赖。管理机已安装的软件不参与解析。生成器负责枚举现场可选的内核、固件、微码、引导器、文件系统工具和 Snapper。安装器在持有全部候选包的前提下执行现场决策。
- 官方包使用 Arch 原生 OpenPGP 签名，在独立的 Arch 密钥环中核验发布者与包内容。仓库索引签名如存在也必须通过。AUR 和已验证的 dotm 发行包由本轮的独立事务密钥签名。只在隔离的临时 pacman 密钥环信任该公钥。安装前先用官方密钥环独立核对官方包，再引入清单约束的事务公钥。整个本地事务强制验证每个包的签名。[pacman 签名策略](https://man.archlinux.org/man/pacman.conf.5.en)
- AUR 依据 HTTPS 提供的包信息及 Git 提交读取 `.SRCINFO`，解析官方与 AUR 构建依赖。虚拟依赖先搜索提供者名称，再批量查询包详情，按详情中的提供项及其版本筛选。包缺少唯一匹配的 AUR 提供者时报告失败。源签名核验与下载由 makepkg 在专用非 root 用户及临时 Arch 根中执行。依赖安装事务跳过构建根里的包脚本和 hook。实际构建在无外部网络的命名空间中运行。该步骤需要所有构建输入在源码获取阶段就绪。工作目录和环境不含管理机的家目录、私钥或配置包。[AUR RPC](https://wiki.archlinux.org/title/Aurweb_RPC_interface) · [AUR .SRCINFO](https://man.archlinux.org/man/SRCINFO.5.en)
- 可选的 `DOTM_ARCH_AUR_CACHE` 指向调用者事先准备且由 root 独占的目录，权限为 `0700`。按提交、源码内容摘要、架构及全部选定构建依赖的版本和包摘要锁定。缓存产物再次核对大小与摘要，当前资源目录仍为其签发本轮签名。

## 清单、归档与调用

`manifest.json` 版本为 1。记录架构、Arch 镜像源模板（`arch_mirror`）、需求的语义摘要、完整 dotm 发布清单、软件包和 Rust 资源。文件表为每个载荷记录安全相对路径、字节数和 SHA-256。包条目记录版本、架构、来源和签名路径。清单必须包含基础事务已准备的 `base`、`archlinux-keyring`、`dotm` 和 dotm 直接依赖的 `glibc`。缺少其中任意包时，清单校验会在求解 pacman 事务前点名缺项。AUR 包另有源提交、源码摘要、构建依赖版本和构建锁摘要。Rust 条目记录镜像来源、渠道和版本，组件条目同时记录目标三元组。

使用受信安装脚本预先固定的清单 SHA-256 校验随附资源。资源归档使用 zstd 压缩的 ustar 流，首项是 `manifest.json`。校验器先核对完整清单及需求配对，再逐项流式校验并写入私有暂存目录。目录对外发布前拒绝额外、重复、越界、符号链接、硬链接、特殊文件和不匹配的数据。输入迭代不遵循归档中的路径权限或属主。安装脚本与清单的信任来自生成和交付流程。

`resources.sh` 与 `resources.py` 相邻放置，Bash 调用方加载 `resources.sh`。成功后 stdout 返回清单 SHA-256，诊断通过 stderr 输出。

| 入口 | 行为 |
| --- | --- |
| `resources_check RESOURCES REQUIREMENTS_DIR` | 核对目录、全部载荷和需求，便于生成器和安装器配对。 |
| `resources_pack RESOURCES ARCHIVE` | 校验已准备目录后创建一个新的配套文件。 |
| `resources_unpack ARCHIVE MANIFEST_SHA REQUIREMENTS_DIR OUTPUT_DIR` | 用脚本中固定的清单摘要校验并原子发布到尚不存在的目录。 |
| `resources_preflight RESOURCES REQUIREMENTS_DIR` | 以 Arch root 身份在独立的无网络环境中验证签名、实际包元数据和空白 pacman 数据库事务。 |
| `resources_install RESOURCES REQUIREMENTS_DIR ROOT` | 在已挂载且经过上层验证的独立目标根重验资源，再用本地包执行安装。安装事务使用独立的网络、进程与挂载命名空间，以及私有的 `/run`、`/dev` 和 `/tmp`。pacman 读取目标根下由 root 控制的 `etc/pacman.d/hooks`，以便引导预设在包事务期间屏蔽相关内核 hook。事务完成后以目标系统随包安装的 Arch 密钥材料初始化目标官方密钥环。 |

安装器使用 root 控制的暂存位置，校验后保持资源目录私有，直到安装结束。`DOTM_ARCH_WORK_DIR` 可将 Arch 下载、密钥环、包数据库、构建根及签名预检移到调用方准备的 root 私有目录，目录权限为 `0700`。未设置时在 `/var/tmp` 下创建私有目录。归档和解包的私有暂存区跟随各自输出目录的父目录。LiveCD 应在预取前确定独立于目标磁盘且有足够空间的暂存位置。

安装和构建子进程使用 Arch 的系统目录权限，支持调用方设置 `umask 077`。空白目标在首次包事务前也规范化引导预检已创建的系统目录。AUR 构建根的上层暂存目录仍只允许 root 访问，chroot 内的构建工作目录及家目录只允许构建账号访问。

在首次向新的 Btrfs 根安装软件时，如果 `/var/lib` 与根位于同一挂载及子卷，安装器会先为缺失的 `/var/lib/machines` 和 `/var/lib/portables` 建立由 root:root 持有的 `0700` 普通目录。Arch 的包事务会运行 systemd-tmpfiles，这两个默认条目会为缺失的目录创建 Btrfs 子卷。提前建立普通目录可使系统根按声明独立重建。独立挂载、其他子卷、符号链接和已有目录保留原样。[systemd tmpfiles.d(5)](https://www.freedesktop.org/software/systemd/man/latest/tmpfiles.d.html)

准备端和安装端需要 Bash、Python 3.11+、pacman、Arch 密钥环、GnuPG 和 util-linux。准备还需 curl，传输归档需 zstd。

Rust 镜像安装到目标根的 `/var/lib/dotm/install-resources/rust/<mirror>`。目标端的安装动作环境设置 `DOTM_INSTALL_RUST_DIST_DIR=/var/lib/dotm/install-resources/rust`。内置安装动作按用户清单选择镜像，将本次 rustup 分发地址设为相应的 `file://` 路径。缺少该镜像或必需载荷时安装失败。安装器在完成或放弃恢复后清理临时镜像。
