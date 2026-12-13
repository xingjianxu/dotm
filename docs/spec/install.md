# Arch LiveCD 安装脚本

`dotm install generate --host <名称> [--output <路径>] [--offline] [--no-identities]` 在管理机为指定主机生成 Linux x86_64 Arch LiveCD 可执行的 Bash 脚本。

## 工作区声明和生成

在 `hosts/<名称>.rb` 或 `hosts/<名称>/host.rb` 声明可选的顶层 `install do ... end`，磁盘布局继续使用内联 `disks` 或 `hosts/<名称>/disks.rb`。同一主机只能声明一块挂载到 `/` 的系统根。普通构建跳过 `install` 和 `disks` 的块体。

| 声明 | 值 | 默认值 |
| --- | --- | --- |
| `bootloader` | `:auto`、`:systemd_boot`、`:grub` | `:auto` |
| `kernel` | 一个或多个不同的 `:linux`、`:linux_lts`、`:linux_zen`、`:linux_hardened`。按声明顺序保存，第一个用于默认启动 | `:linux` |
| `dotm_channel` | `:latest`、`:stable` 或正式版本标签字符串，例如 `"v1.2.3"` | `:latest` |

生成器复用普通配置包的求值、密文验证和编码，取有效声明中的 Arch 软件、AUR 软件、内置 Rust 工具链和 NetworkManager 连接。网络描述中的 Wi-Fi 口令只保留全局敏感项名称。磁盘和安装选项的求值记录其读取文件。发布前复核普通包与安装描述所用的文件和声明，拒绝发布发生变更的输入。安装器拥有 `/etc/fstab`、磁盘声明中挂载点的系统 mount/automount 单元、磁盘声明所需的 Snapper 文件和引导策略的受控路径。生成时按路径组件检查冲突，并按 FAT 规则比较 ESP 内文件名的大小写。错误会列出主机声明及安装器所管理路径的来源。

默认在调用者当前目录生成 `install-<名称>.sh`。若指定 `--offline`，在本机原生 Arch Linux x86_64 上按发布渠道选定并核验 dotm 发布证明和软件包 SHA-256，再准备配对资源归档。归档取脚本路径去掉末尾 `.sh` 并追加 `.tar.zst`。两个产物先在输出目录内新建的 `0700` 私有目录中暂存并验证。脚本以 `0700`、归档以 `0600` 发布，已有文件或符号链接会阻止覆盖。生成器输出每个产物的 SHA-256。离线资源包含签名软件和安装材料；包格式、来源及构建环境见安装资源规范。生成联网脚本时，发布物的选择留到现场。

## 工作区身份和现场解锁

初始化工作区密钥后，生成器通过控制终端解锁管理身份并要求另一个安装口令，将同一把原生 age 私钥重新加密后内嵌。选用 `--no-identities` 时由操作者通过 `--identity PATH` 在现场提供原生 age 私钥文件或口令加密的导出文件。新工作区无公钥且无敏感项时跳过身份处理。配置包仅包含所选主机引用的密文。

带公钥的脚本附带固定的 Arch x86_64 age 和 age-keygen。生成器从 Arch 已验签版本 `age-1.3.2-1` 的包提取这两个程序，固定软件包和每个程序的 SHA-256。生成时优先使用 Arch 软件缓存 `/var/cache/pacman/pkg`，也可通过 `DOTM_INSTALL_AGE_PACKAGE` 指定同一个本地软件包，缺包时从 Arch Linux Archive 下载。LiveCD 预检验证工具载荷，核对恰好一把原生私钥及其公钥，并对配置包内所有引用密文验证解密。口令交给控制终端，明文身份和解密数据只保存在受限 tmpfs，脚本退出时清理。

## 现场预览与资源配对

`bash SCRIPT plan` 展示选盘、布局、引导、软件和待确认项。可传 `--device DISK=/absolute/path` 给动态盘绑定现场设备。固定盘由主机声明提供。已绑定整盘的预览会按设备层次显示现有分区。预览不联网、不修改所选磁盘、不启动配置应用。预览默认将解锁标为待确认，`plan --unlock` 可验证随附密钥，`plan --identity PATH` 可核对现场私钥。

- 未指定模式时优先使用脚本同目录的同名配套归档。无配套文件时显示联网流程。
- 显式 `--online` 忽略同目录资源。显式 `--offline` 要求本地资源。
- `--resources PATH` 指定配对归档，不能与 `--online` 同用。两种模式互斥。
- 发现损坏、错配或无法读取的配套文件时终止，禁止自动进入联网流程。预览按受信任脚本固定的整体 SHA-256 检查归档并展示已选 dotm 渠道、版本、提交、包摘要，以及 Arch 快照和配套的 AUR、Rust 来源。现场预检另核对资源清单和逐项内容。联网预览列出预计来源，快照和软件版本在现场选定。

本阶段脚本开放预览和现场材料检查。安装写入入口由完整 LiveCD 安装流程接通后提供。

## 安装编排接口

生成脚本的引导代码核对各个固定载荷的 SHA-256，在私有 tmpfs 目录解包，加载资源、引导与运行时定义，通过 `install_main "$@"` 委托现场编排。

| 变量或函数 | 约定 |
| --- | --- |
| `INSTALL_SCRIPT`、`INSTALL_DIR` | 实际脚本绝对路径、已验证的私有描述目录 |
| `install.json` | 版本 `schema: 1`、主机、引导器、有序内核、dotm 发布渠道、配置包摘要、工作区公钥、引用密文的名称与 blob 摘要。离线生成另含配对资源清单与归档 SHA-256，以及取自同一清单的 `resource_sources` 来源摘要 |
| `layout.json`、`network.json`、`requirements.json` | 磁盘、LiveCD 网络和软件需求描述，各使用 `schema: 1` |
| `bundle.tar.zst`、`disk-data.sh`、`disk-runtime.sh` | 普通配置包、磁盘常量和可复用的分阶段磁盘函数 |
| `install_select_resources MODE EXPLICIT_PATH` | `MODE` 为 `auto`、`online` 或 `offline`。成功会设置 `INSTALL_MODE`，离线时同时设置经校验的 `INSTALL_RESOURCES_ARCHIVE` |
| `install_check_resources OUTPUT_DIR` | 离线时通过固定清单 SHA-256 检查并解包归档。调用方提供安全暂存区内尚不存在的输出目录 |
| `install_unlock EXPLICIT_IDENTITY` | 私钥验证成功后设置 `INSTALL_IDENTITY`。可供 LiveCD 网络读取的单项在 `$INSTALL_SECRETS/<名称>`，即 `$INSTALL_DIR/secrets/<名称>`。无密钥时保持为空 |
| `install_on_exit STATUS` | 编排可定义此钩子，先清理其拥有的挂载、临时网络及软件暂存，再由引导代码删除 `INSTALL_DIR` |
