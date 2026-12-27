# dotm 用户文档

**dotm** 是一款面向 Arch Linux 的声明式配置管理工具。你可以用一套 Ruby 代码描述多台主机的系统配置与个人 dotfiles，用 module 封装 Git 等独立配置，用 feature 组合常用场景，再按主机启用。

dotm 能帮你统一管理：

- **文件与目录**：普通文件、ERB 模板、符号链接，以及整棵配置目录。
- **软件包与账号**：官方仓库包（`pacman`）、AUR 包（`paru`），以及系统用户和 `linger` 状态。
- **服务与自动化**：`systemd` 系统/用户级服务与定时器，以及文件变更后的自动重载动作。
- **环境变量**：系统与用户级环境变量、`PATH` 拼接，以及登录会话与服务专用环境。
- **敏感配置**：基于 `age` 加密的密钥、令牌与私密配置文件，密文可放心提交到 Git。

## dotm 是怎么工作的？

简单来说，dotm 把**“写配置”**和**“改系统”**分成了两步：

1. **打包（在你的管理机或本机）**：dotm 用本地的 Ruby 解析配置仓库，把目标主机需要的文件、模板渲染结果和规则打包成一个自包含的配置包（`.tar.zst`）。
2. **预览与应用（在目标主机）**：目标主机上的 `dotm` 直接读取配置包，对照实机当前状态计算差异（`plan`），确认无误后再安全写入（`apply`）。

这样做的好处是：**纯远程目标机只需要安装一个 `dotm` 二进制包，不需要安装 Ruby，也不需要克隆你的配置仓库。** 当然，你也可以只在一台机器上既写配置又直接应用到本机。

## 文档导航

如果你是第一次使用 dotm，建议按下面的顺序阅读：

### 入门与概念

| 页面 | 适合什么时候看 |
| --- | --- |
| [快速上手](./quickstart.md) | 5 分钟从零安装并跑通第一份本机配置。 |
| [安装与部署](./usage.md) | 了解环境要求、仓库目录结构、主机绑定、本机提权与 SSH 批量部署。 |
| [核心机制与安全保护](./how-it-works.md) | 了解首次接管的原件保存、移除配置后的删除确认、配置合并优先级和失败恢复。 |

### 编写与管理配置

| 页面 | 适合什么时候看 |
| --- | --- |
| [Ruby DSL 编写指南](./ruby-api.md) | 查阅所有 Ruby 配置语法：文件、目录、模板、软件、服务、环境变量和动作。 |
| [顶层 DSL 与迁移](./top-level-dsl.md) | 声明站点、网络、账号与任务，查看 Arch 实现和主机裁决。 |
| [常见场景与示例](./examples.md) | 直接参考或复制多主机部署、Nginx 自动重载、整目录管理、定时任务等实用例子。 |
| [磁盘布局、挂载与 Snapper](./disks.md) | 预览和重建本机硬盘、管理日常挂载，或为离线目标机生成磁盘脚本。 |
| [导入现有配置](./import.md) | 将本机已有的文件、目录或符号链接导入配置仓库。 |
| [敏感配置与密钥管理](./secrets.md) | 使用 `age` 管理密码、API Token 和私密文件，以及密钥轮换与备份解密。 |

### 内置配置单元

| 页面 | 适合什么时候看 |
| --- | --- |
| [内置配置单元总览](./builtin/index.md) | 查看内置单元目录、按名称调用的查找顺序与本地同名封装示例。 |
| [`ai/antigravity`](./builtin/modules/ai/antigravity.md) | 安装 Google Antigravity CLI。 |
| [`ai/codex`](./builtin/modules/ai/codex.md) | 按目标用户配置 Codex CLI 的访问权限、API key 和 ChatGPT 登录，默认部署多 Agent 角色和协作指令。 |
| [`ai/pi`](./builtin/modules/ai/pi.md) | 为 Pi 配置 OpenAI 等服务商的 API key、自定义模型及启动设置。 |
| [`base`](./builtin/features/base.md) | 配置 Arch 主机基础设置和系统工具，为主账号配置 Fish 与 SSH 公钥登录。 |
| [`dev`](./builtin/features/dev.md) | 准备 Rust 和 JS 工具链，在同一处配置 Git 与 GitHub CLI。 |
| [`dev/gh`](./builtin/modules/dev/gh.md) | 安装 GitHub CLI 并为目标用户部署登录令牌。 |
| [`dev/git`](./builtin/modules/dev/git.md) | 安装 Git 并管理用户的全局配置和 HTTPS 凭据。 |
| [`dev/js`](./builtin/modules/dev/js.md) | 通过 pacman 安装全机共享的 TypeScript、pnpm 等开发工具，可选 Bun。 |
| [`dev/rust`](./builtin/modules/dev/rust.md) | 用 rustup 安装指定版本的 Rust 工具链，配置 Rust 和 Cargo 镜像。 |
| [`dev/tools`](./builtin/modules/dev/tools.md) | 按主机选装 CMake、Ninja、jq 等开发工具。 |
| [`editor/neovim`](./builtin/modules/editor/neovim.md) | 安装 Neovim，默认提供全机共享的 `vi` 和 `vim` 命令。 |
| [`network/caddy`](./builtin/modules/network/caddy.md) | 通过原生 Caddyfile 和站点快捷入口部署反向代理、静态网站以及带插件的 Caddy。 |
| [`network/dae`](./builtin/modules/network/dae.md) | 为本机或下游 LAN 部署 dae 透明代理，按域名、GeoSite 或 GeoIP 分流，支持自动更新的内置 Geo 数据。 |
| [`network/ddns-go`](./builtin/modules/network/ddns-go.md) | 将公网 IPv4 或 IPv6 地址同步到 Cloudflare，使用age Token。 |
| [`network/dnsmasq`](./builtin/modules/network/dnsmasq.md) | 配置本机 DNS 缓存，或为直连网段提供 DHCPv4、DHCPv6 与 IPv6 路由通告。 |
| [`network/easytier`](./builtin/modules/network/easytier.md) | 部署 EasyTier 私有组网，管理虚拟地址、对等节点、监听、代理网段和 age 密钥。 |
| [`network/fail2ban`](./builtin/modules/network/fail2ban.md) | 使用 journald 和 nftables 保护 SSH，联动整机 `:sshd` 端口表。 |
| [`network/imnulogin`](./builtin/modules/network/imnulogin.md) | 使用加密配置登录 IMNU 校园网，支持定时登录和普通用户手动触发。 |
| [`network/networkmanager`](./builtin/modules/network/networkmanager.md) | 用 NetworkManager 管理双栈以太网、Wi-Fi、Bond、VLAN 和网桥连接。 |
| [`network/nftables`](./builtin/modules/network/nftables.md) | 管理主机入站防火墙、独立的 IPv4 与 IPv6 转发策略、IPv4 NAT 与 TCP MSS 钳制。 |
| [`network/pppoe`](./builtin/modules/network/pppoe.md) | 管理单条 PPPoE 宽带线路，支持显式启用 DHCPv6 前缀委派。 |
| [`network/smbd`](./builtin/modules/network/smbd.md) | 管理 Samba 认证共享、访客共享和可选的 WSD、NetBIOS 发现。 |
| [`network/ssh`](./builtin/modules/network/ssh.md) | 管理整机 OpenSSH 客户端配置及主机别名。 |
| [`network/sshd`](./builtin/modules/network/sshd.md) | 管理整机 `/etc/ssh/sshd_config`、多端口监听、公钥或 CA 证书认证与安全重载。 |
| [`network/xray`](./builtin/modules/network/xray.md) | 部署 VLESS + TCP + Reality 服务端、代理客户端或 TPROXY 网关，含 `age` 凭据与脱敏校验。 |
| [`package-manager/arch`](./builtin/modules/package-manager/arch.md) | 管理 Arch 主机上的 pacman 和 paru 系统配置。 |
| [`shell`](./builtin/features/shell.md) | 为目标用户组合 Fish、文本搜索、文件浏览和目录跳转工具。 |
| [`shell/fish`](./builtin/modules/shell/fish.md) | 管理用户的 Fish 启动环境、交互快捷命令、函数和命令补全。 |
| [`shell/tools`](./builtin/modules/shell/tools.md) | 按主机选装 ripgrep、fd、fzf 等终端工具。 |
| [`system/base`](./builtin/modules/system/base.md) | 管理主机基础设置，安装温度、磁盘健康与系统管理工具。 |
| [`system/sudo`](./builtin/modules/system/sudo.md) | 管理 `/etc/sudoers.d/50-<dropin>` 授权规则与默认项，落盘前由 `visudo -cf` 校验。 |
| [`system/sysctl`](./builtin/modules/system/sysctl.md) | 汇总并应用显式的内核参数。 |
| [`system/users`](./builtin/modules/system/users.md) | 创建和管理本地账号、SSH 密钥、附加组、登录 shell、linger、免密 sudo 与密码哈希。 |
| [`systemd/journald`](./builtin/modules/systemd/journald.md) | 管理系统日志的持久化、容量上限和保留期。 |
| [`systemd/timesyncd`](./builtin/modules/systemd/timesyncd.md) | 管理 NTP 服务器和 systemd-timesyncd 服务，启用时检查其他授时服务。 |

### 查询与排错

| 页面 | 适合什么时候看 |
| --- | --- |
| [命令行参考](./cli.md) | 查阅所有子命令、选项、本地配置文件、退出码、JSON 输出和 Fish 补全。 |
| [常见问题与故障排查](./troubleshooting.md) | 遇到路径找不到、权限不足、主机名冲突、解密失败或安装报错时查阅。 |

---

本文档对应项目默认分支。查看源码、提交问题或参与开发，请前往 [dotm GitHub 仓库](https://github.com/xingjianxu/dotm) 和 [Issues](https://github.com/xingjianxu/dotm/issues)。
