# dotm 软件设计与实现方案

`dotm` 是面向多台主机的软件与系统配置管理程序。用户在同一个配置仓库中维护主机、可复用的功能组（feature）和配置单元（module），用 Ruby 描述期望状态。发起端为每台主机生成自包含配置包，目标端根据实机状态预览和应用。项目名和可执行文件名均为小写 `dotm`。

第一版支持 Arch Linux，以 `pacman` 管理官方仓库软件包，以 `paru` 管理 AUR 软件包，以 `systemd` 管理服务和定时器。下面的规则同时适用于本机和远程执行。首个开发里程碑及其验收条件见[首个里程碑验收](docs/testing/acceptance.md#first-milestone)。KVM 测试拓扑、脚本归档及 `/data/dotm` 目录约定见[KVM 测试环境](docs/testing/kvm.md#kvm)。

从 [GitHub Issues](https://github.com/xingjianxu/dotm/issues) 查找各项能力的任务正文和直接前置。参与开发前阅读 [AGENTS.md](AGENTS.md)。

## 顶层 DSL 与 Arch Linux 后端

主机声明期望状态，feature 组合能力，发起端按目标平台离线选择实现，module 负责配置具体软件，目标端校验并应用已经解析的资源。首期后端仅支持 Arch Linux。

- [新版语法与各层职责](docs/spec/top-level-dsl.md#layers) · [适配、冲突与合并](docs/spec/top-level-dsl.md#resolution) · [Arch 实现与迁移](docs/spec/top-level-dsl.md#surface)
- [验收矩阵](docs/testing/top-level-dsl.md) · [GitHub 实施计划与依赖](https://github.com/xingjianxu/dotm/issues/525)

新建工作区使用 `dsl 2`。无标记入口保留历史语义。下表提供各领域的详细规范。

## 设计章节索引

| 原章节 | 现行规范 |
| --- | --- |
| 1. 使用方式与配置来源 | [CLI 与本地设置](docs/spec/cli.md#commands)、[工作区指纹与包缓存](docs/spec/bundle.md#cache)、[退出码与 JSON](docs/spec/cli.md#exit-codes) |
| 2. 两个运行角色与 Rust 工程 | [运行角色与工程约定](docs/spec/bundle.md#roles) |
| 3. 配置仓库、连接与主机绑定 | [配置仓库与主机绑定](docs/spec/cli.md#hosts)、[SSH 连接](docs/spec/cli.md#ssh-host) |
| Arch LiveCD 安装脚本 | [生成、预检、安装与恢复](docs/spec/install.md) |
| 主机磁盘布局与离线安装 | [磁盘与快照规范](docs/spec/disks.md) |
| 网络声明 DSL 与编译器 | [networks 高级声明式 DSL](docs/spec/networks.md) |
| 4. Ruby 声明、feature 与模板 | [主机与功能组合](docs/spec/declarations.md#ruby)、[可复用的 module](docs/spec/declarations.md#modules)、[账号](docs/spec/system-resources.md#accounts)、[软件包](docs/spec/system-resources.md#packages)、[环境变量](docs/spec/environment.md#environment)、[普通文件与 ERB](docs/spec/declarations.md#templates) |
| 内置配置单元统一原则 | [内置配置单元设计与实现原则](docs/spec/builtin.md)（所有内置 module 与 feature 均须遵循；遇冲突须先提醒用户确认） |
| `ai/antigravity` 内置模块 | [Antigravity CLI 安装](docs/spec/ai/antigravity.md) |
| `ai/codex` 内置模块 | [Codex CLI 用户配置、认证与多 Agent 协作](docs/spec/ai/codex.md) |
| `ai/pi` 内置模块 | [Pi 多服务商配置与认证](docs/spec/ai/pi.md) |
| `base` 内置 feature | [主机基础配置、系统工具与公钥登录](docs/spec/base.md) |
| `dev` 内置 feature | [开发工具组合](docs/spec/dev.md) |
| `dev/gh` 内置模块 | [GitHub CLI 登录与配置](docs/spec/dev/gh.md) |
| `dev/git` 内置模块 | [Git 用户配置](docs/spec/dev/git.md) |
| `dev/js` 内置模块 | [JavaScript 与 TypeScript 工具链](docs/spec/dev/js.md) |
| `dev/rust` 内置模块 | [Rust 工具链与 Cargo 镜像](docs/spec/dev/rust.md) |
| `dev/tools` 内置模块 | [开发附加工具](docs/spec/dev/tools.md) |
| `editor/neovim` 内置模块 | [Neovim 与系统命令别名](docs/spec/editor/neovim.md) |
| `network/caddy` 内置模块 | [Caddy 站点与插件包](docs/spec/network/caddy.md) |
| `network/dae` 内置模块 | [dae 透明代理](docs/spec/network/dae.md) |
| `network/ddns-go` 内置模块 | [Cloudflare 动态 DNS](docs/spec/network/ddns-go.md) |
| `network/dnsmasq` 内置模块 | [本机 DNS、双栈地址池与路由通告](docs/spec/network/dnsmasq.md) |
| `network/easytier` 内置模块 | [EasyTier 私有组网](docs/spec/network/easytier.md) |
| `network/fail2ban` 内置模块 | [Fail2Ban SSH 封禁](docs/spec/network/fail2ban.md) |
| `network/imnulogin` 内置模块 | [IMNU 校园网登录](docs/spec/network/imnulogin.md) |
| `network/networkmanager` 内置模块 | [双栈网络连接与虚拟接口](docs/spec/network/networkmanager.md) |
| `network/nftables` 内置模块 | [主机防火墙、IPv4 与 IPv6 转发、IPv4 NAT](docs/spec/network/nftables.md) |
| `network/pppoe` 内置模块 | [宽带拨号、运营商 DNS 与 DHCPv6 前缀委派](docs/spec/network/pppoe.md) |
| `network/smbd` 内置模块 | [Samba 文件共享与局域网发现](docs/spec/network/smbd.md) |
| `network/ssh` 内置模块 | [系统 OpenSSH 客户端](docs/spec/network/ssh.md) |
| `network/sshd` 内置模块 | [系统 OpenSSH 服务端](docs/spec/network/sshd.md) |
| `network/xray` 内置模块 | [Xray 代理与网关](docs/spec/network/xray.md) |
| `package-manager/arch` 内置模块 | [Arch pacman 与 paru 配置](docs/spec/package-manager/arch.md) |
| `shell` 内置 feature | [Fish 与命令行工具组合](docs/spec/shell.md) |
| `shell/fish` 内置模块 | [Fish 用户启动配置、函数与补全](docs/spec/shell/fish.md) |
| `shell/tools` 内置模块 | [终端附加工具](docs/spec/shell/tools.md) |
| `system/base` 内置模块 | [主机基础设置、监控和管理工具](docs/spec/system/base.md) |
| `system/sudo` 内置模块 | [Sudo 授权规则](docs/spec/system/sudo.md) |
| `system/sysctl` 内置模块 | [内核参数与路由设置](docs/spec/system/sysctl.md) |
| `system/users` 内置模块 | [本地账号、附加组、登录 shell 与密码状态](docs/spec/system/users.md) |
| `systemd/journald` 内置模块 | [系统日志存储、容量与保留期](docs/spec/systemd/journald.md) |
| `systemd/timesyncd` 内置模块 | [授时来源与启停保护](docs/spec/systemd/timesyncd.md) |
| 5. 声明合并与目标端判定 | [资源定位、优先级与实机差异](docs/spec/declarations.md#merge) |
| 6. 配置包与远程执行 | [包格式](docs/spec/bundle.md#bundle)、[两段式 stdin](docs/spec/bundle.md#framing)、[多机并发](docs/spec/bundle.md#batch) |
| 7. age 敏感配置与密钥 | [公钥与密文](docs/spec/secrets.md#secrets)、[工作区密钥管理](docs/spec/secrets.md#keys)、[独立文件解密](docs/spec/secrets.md#decrypt) |
| 实机文件改动 | [三方比较](docs/spec/target.md#sync)、[反向同步](docs/spec/import.md#pull) |
| 8. 导入现有配置 | [来源、回写与冲突处理](docs/spec/import.md#import) |
| 9. 预览、应用与受管文件撤回 | [目标端应用](docs/spec/target.md#apply)、[本机特权服务](docs/spec/target.md#sudo)、[首次接管的原件](docs/spec/target.md#backups)、[删除候选](docs/spec/target.md#withdrawal) |
| 10. systemd 与文件变更动作 | [服务与定时器](docs/spec/system-resources.md#systemd)、[变更动作与重试](docs/spec/system-resources.md#actions) |
| 11. SQLite 状态、锁与权限模型 | [权限与持久化内容](docs/spec/target.md#state) |
| 12. 实施顺序与验收 | [首个里程碑](docs/testing/acceptance.md#first-milestone)、[环境变量验收](docs/testing/acceptance.md#environment-tests)、[v1 集成验收](docs/testing/acceptance.md#v1-tests) |
| 13. KVM 测试环境及产物管理 | [拓扑与产物目录](docs/testing/kvm.md#kvm)、[双机验收顺序](docs/testing/kvm.md#two-vms) |
