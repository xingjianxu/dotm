<script setup>
const builtinFeatures = [
  {
    name: 'base',
    link: '/builtin/features/base.html',
    scope: 'user',
    pkg: 'fish、openssh、bind、btop、inetutils、iperf3、lm_sensors、nmap、smartmontools、usbutils、wget',
    pkgSource: 'official',
    summary: '设置主机名、时区和语言，安装系统工具，为主账号配置 Fish 与 SSH 公钥登录。',
    targets: '/etc/hostname · /etc/localtime · /etc/locale.conf · /etc/locale.gen · ~/.config/fish/conf.d/50-dotm.fish · ~/.config/fish/functions/take.fish · /etc/ssh/sshd_config',
  },
  {
    name: 'dev',
    link: '/builtin/features/dev.html',
    scope: 'user',
    pkg: 'rustup、base-devel、python、nodejs、npm、typescript、typescript-language-server、node-gyp、gcc、make、biome、pnpm、git、github-cli、cmake、ninja、just、jq、shellcheck、shfmt、uv',
    pkgSource: 'official',
    summary: '安装 Rust 和 JS 工具链，按用户配置 Git 与 GitHub CLI。',
    targets: '~/.config/dotm/rust-toolchains.json · ~/.cargo/config.toml · ~/.gitconfig · ~/.git-credentials · ~/.config/gh/hosts.yml · ~/.config/gh/config.yml',
  },
  {
    name: 'shell',
    link: '/builtin/features/shell.html',
    scope: 'user',
    pkg: 'fish、ripgrep、fd、fzf、bat、eza、zoxide',
    pkgSource: 'official',
    summary: '组合 Fish、ripgrep、fzf 和 zoxide 等命令行工具。',
    targets: '~/.config/fish/conf.d/50-dotm.fish · ~/.config/fish/functions/*.fish · ~/.config/fish/completions/*.fish',
  },
]

const builtinModules = [
  {
    name: 'ai/antigravity',
    link: '/builtin/modules/ai/antigravity.html',
    scope: 'system',
    pkg: 'antigravity-cli',
    pkgSource: 'aur',
    summary: '安装 Google Antigravity CLI。登录和设置由目标用户通过 agy 管理。',
    targets: '无',
  },
  {
    name: 'ai/codex',
    link: '/builtin/modules/ai/codex.html',
    scope: 'user',
    pkg: 'openai-codex、python',
    pkgSource: 'official',
    summary: '按用户管理 Codex CLI 访问权限、双身份认证及多 Agent 协作。',
    targets: '~/.codex/config.toml · ~/.codex/AGENTS.md · ~/.codex/agents/*.toml · ~/.codex/dotm/api-key · ~/.codex/dotm-api.config.toml · ~/.codex/dotm/chatgpt-auth.seed · ~/.codex/dotm-chatgpt.config.toml',
  },
  {
    name: 'ai/pi',
    link: '/builtin/modules/ai/pi.html',
    scope: 'user',
    pkg: 'pi-coding-agent-bin',
    pkgSource: 'aur',
    summary: '为 Pi 配置 OpenAI 等服务商的 API key、自定义模型及启动设置。',
    targets: '~/.pi/agent/models.json · ~/.pi/agent/settings.json',
  },
  {
    name: 'dev/gh',
    link: '/builtin/modules/dev/gh.html',
    scope: 'user',
    pkg: 'github-cli',
    pkgSource: 'official',
    summary: '安装 GitHub CLI，按站点管理目标用户的登录令牌。',
    targets: '~/.config/gh/hosts.yml · ~/.config/gh/config.yml',
  },
  {
    name: 'dev/git',
    link: '/builtin/modules/dev/git.html',
    scope: 'user',
    pkg: 'git',
    pkgSource: 'official',
    summary: '安装 Git，管理用户的全局配置、HTTPS 凭据助手和凭据文件。',
    targets: '~/.gitconfig · ~/.git-credentials',
  },
  {
    name: 'dev/js',
    link: '/builtin/modules/dev/js.html',
    scope: 'system',
    pkg: 'nodejs、npm、typescript、typescript-language-server、node-gyp、gcc、make、python、biome、pnpm',
    pkgSource: 'official',
    summary: '通过 pacman 为整台主机安装 JavaScript 和 TypeScript 开发工具。',
    targets: '无',
  },
  {
    name: 'dev/rust',
    link: '/builtin/modules/dev/rust.html',
    scope: 'user',
    pkg: 'rustup、base-devel、python',
    pkgSource: 'official',
    summary: '用 rustup 安装指定版本的工具链、组件和编译目标，默认使用清华 TUNA 镜像。',
    targets: '~/.config/dotm/rust-toolchains.json · ~/.cargo/config.toml',
  },
  {
    name: 'dev/tools',
    link: '/builtin/modules/dev/tools.html',
    scope: 'system',
    pkg: 'cmake、ninja、just、jq、shellcheck、shfmt、uv',
    pkgSource: 'official',
    summary: '按主机选装 CMake、Ninja、jq 等开发工具。',
    targets: '无',
  },
  {
    name: 'editor/neovim',
    link: '/builtin/modules/editor/neovim.html',
    scope: 'system',
    pkg: 'neovim',
    pkgSource: 'official',
    summary: '安装 Neovim，默认提供全机共享的 vi 和 vim 命令。',
    targets: '/usr/local/bin/vi · /usr/local/bin/vim',
  },
  {
    name: 'network/caddy',
    link: '/builtin/modules/network/caddy.html',
    scope: 'system',
    pkg: 'caddy',
    pkgSource: 'official',
    summary: '通过站点快捷入口和原生 Caddyfile 部署反代、静态网站及 Cloudflare DNS 插件。',
    targets: '/etc/caddy/Caddyfile',
  },
  {
    name: 'network/dae',
    link: '/builtin/modules/network/dae.html',
    scope: 'system',
    pkg: 'dae、python',
    pkgSource: 'official',
    summary: '为本机或下游 LAN 部署 dae 透明代理，按域名、GeoSite 或 GeoIP 分流，支持自动更新的内置 Geo 数据。',
    targets: '/etc/dae/config.dae · /etc/dae/assets/geoip-<sha256>.dat · /etc/dae/assets/geosite-<sha256>.dat · /usr/local/lib/dotm/dae-geo-update.py · /etc/systemd/system/dae.service.d/50-dotm-config.conf · /etc/systemd/system/loyalsoldier-v2ray-rules-dat-update.service · /etc/systemd/system/loyalsoldier-v2ray-rules-dat-update.timer',
  },
  {
    name: 'network/ddns-go',
    link: '/builtin/modules/network/ddns-go.html',
    scope: 'system',
    pkg: 'ddns-go',
    pkgSource: 'aur',
    summary: '将公网 IPv4 或 IPv6 地址同步到 Cloudflare，使用age Token。',
    targets: '/etc/ddns-go/config.yml',
  },
  {
    name: 'network/dnsmasq',
    link: '/builtin/modules/network/dnsmasq.html',
    scope: 'system',
    pkg: 'dnsmasq',
    pkgSource: 'official',
    summary: '管理 DNS 转发和本地记录，按网段提供 DHCPv4、DHCPv6 和 IPv6 路由通告。',
    targets: '/etc/dnsmasq.conf',
  },
  {
    name: 'network/easytier',
    link: '/builtin/modules/network/easytier.html',
    scope: 'system',
    pkg: 'easytier-core、easytier-cli',
    pkgSource: 'official',
    summary: '部署 EasyTier 私有组网，管理虚拟地址、对等节点、监听、代理网段及 age 密钥。',
    targets: '/etc/easytier/config.toml · /etc/systemd/system/easytier.service.d/50-dotm-config.conf',
  },
  {
    name: 'network/fail2ban',
    link: '/builtin/modules/network/fail2ban.html',
    scope: 'system',
    pkg: 'fail2ban',
    pkgSource: 'official',
    summary: '管理 Fail2Ban 的 SSH jail，支持 journald、整机 :sshd 端口表联动与 nftables 封禁。',
    targets: '/etc/fail2ban/jail.d/50-dotm-sshd.local',
  },
  {
    name: 'network/imnulogin',
    link: '/builtin/modules/network/imnulogin.html',
    scope: 'system',
    pkg: 'python、polkit',
    pkgSource: 'official',
    summary: '登录 IMNU 校园网，通过动态用户服务执行定时登录和普通用户触发的登录。',
    targets: '/etc/imnulogin/credentials · /etc/imnulogin/site.json · /usr/local/lib/imnulogin/login.py · /usr/local/bin/imnulogin · /etc/polkit-1/rules.d/50-imnulogin.rules · /etc/systemd/system/imnulogin.service · /etc/systemd/system/imnulogin.timer',
  },
  {
    name: 'network/networkmanager',
    link: '/builtin/modules/network/networkmanager.html',
    scope: 'system',
    pkg: 'networkmanager',
    pkgSource: 'official',
    summary: '管理双栈以太网、Wi-Fi、Bond、VLAN 和网桥连接。',
    targets: '/etc/NetworkManager/system-connections/50-dotm-<name>.nmconnection · /etc/NetworkManager/conf.d/50-dotm-static-dns.conf · /etc/resolv.conf',
  },
  {
    name: 'network/nftables',
    link: '/builtin/modules/network/nftables.html',
    scope: 'system',
    pkg: 'nftables',
    pkgSource: 'official',
    summary: '管理主机入站白名单、独立的 IPv4 与 IPv6 转发策略、IPv4 NAT、本地端口重定向和 TCP MSS 钳制。',
    targets: '/etc/nftables.conf · /etc/systemd/system/nftables.service.d/50-dotm-config.conf · /etc/nftables.d/50-dotm.nft',
  },
  {
    name: 'network/pppoe',
    link: '/builtin/modules/network/pppoe.html',
    scope: 'system',
    pkg: 'ppp、iproute2、util-linux、dhcpcd（可选）',
    pkgSource: 'official',
    summary: '复用 Arch 原生 ppp 管理单条 PPPoE 线路，支持 DHCPv6 前缀委派。',
    targets: '/etc/ppp/peers/<name> · /etc/systemd/system/ppp@<name>.service.d/50-dotm-pppoe.conf · /etc/ppp/ip-{up,down}.d/50-dotm-<name>-dns.sh · /etc/ppp/dotm-<name>-pd.conf（可选）',
  },
  {
    name: 'network/smbd',
    link: '/builtin/modules/network/smbd.html',
    scope: 'system',
    pkg: 'samba',
    pkgSource: 'official',
    summary: '管理 Samba 认证共享与访客共享，可启用 WSD 或 NetBIOS 发现，落盘前通过 testparm 校验。',
    targets: '/etc/samba/smb.conf · /etc/conf.d/wsdd',
  },
  {
    name: 'network/ssh',
    link: '/builtin/modules/network/ssh.html',
    scope: 'system',
    pkg: 'openssh',
    pkgSource: 'official',
    summary: '安装 OpenSSH，生成整机客户端别名与配置片段。',
    targets: '/etc/ssh/ssh_config.d/50-dotm.conf',
  },
  {
    name: 'network/sshd',
    link: '/builtin/modules/network/sshd.html',
    scope: 'system',
    pkg: 'openssh',
    pkgSource: 'official',
    summary: '管理整机 /etc/ssh/sshd_config、多端口监听、公钥或 CA 用户证书认证、sshd.service 自启与校验后安全重载。',
    targets: '/etc/ssh/sshd_config · /etc/ssh/dotm-user-ca-keys.pub',
  },
  {
    name: 'network/xray',
    link: '/builtin/modules/network/xray.html',
    scope: 'system',
    pkg: 'xray-bin',
    pkgSource: 'aur',
    summary: '部署 VLESS + TCP + Reality 服务端、本机代理客户端或 TPROXY 透明代理网关，管理 JSON 配置与 age 凭据，沿用 xray.service。',
    targets: '/etc/xray/config.json',
  },
  {
    name: 'package-manager/arch',
    link: '/builtin/modules/package-manager/arch.html',
    scope: 'system',
    pkg: 'paru',
    pkgSource: 'archlinuxcn',
    summary: '管理 Arch 主机上的 pacman 和 paru 系统配置，使用上游工具进行落盘前校验。',
    targets: '/etc/pacman.conf · /etc/paru.conf',
  },
  {
    name: 'shell/fish',
    link: '/builtin/modules/shell/fish.html',
    scope: 'user',
    pkg: 'fish',
    pkgSource: 'official',
    summary: '管理 Fish 会话的变量与 PATH、交互别名和缩写，以及按名称加载的函数与补全。',
    targets: '<config_dir>/conf.d/50-dotm.fish · <config_dir>/functions/*.fish · <config_dir>/completions/*.fish',
  },
  {
    name: 'shell/tools',
    link: '/builtin/modules/shell/tools.html',
    scope: 'system',
    pkg: 'ripgrep、fd、fzf、bat、eza、zoxide',
    pkgSource: 'official',
    summary: '按主机选装 ripgrep、fd、fzf 等终端工具。',
    targets: '无',
  },
  {
    name: 'system/base',
    link: '/builtin/modules/system/base.html',
    scope: 'system',
    pkg: 'bind、btop、inetutils、iperf3、lm_sensors、nmap、smartmontools、usbutils、wget',
    pkgSource: 'official',
    summary: '管理 Arch 主机基础设置，安装温度、磁盘健康与系统管理工具。',
    targets: '/etc/hostname · /etc/sysctl.d/60-dotm-system.conf · /etc/localtime · /etc/locale.conf · /etc/locale.gen · /etc/vconsole.conf · /etc/hosts · /etc/modules-load.d/60-dotm-system.conf',
  },
  {
    name: 'system/sudo',
    link: '/builtin/modules/system/sudo.html',
    scope: 'system',
    pkg: 'sudo',
    pkgSource: 'official',
    summary: '安装 Arch 官方 sudo 软件包，管理 /etc/sudoers.d/50-<dropin> 规则文件，落盘前通过 visudo -cf 校验。',
    targets: '/etc/sudoers.d/50-<dropin>',
  },
  {
    name: 'system/sysctl',
    link: '/builtin/modules/system/sysctl.html',
    scope: 'system',
    pkg: '无',
    pkgSource: 'none',
    summary: '汇总并应用显式的内核参数。',
    targets: '/etc/sysctl.d/60-dotm-system.conf',
  },
  {
    name: 'system/users',
    link: '/builtin/modules/system/users.html',
    scope: 'system',
    pkg: '无',
    pkgSource: 'none',
    summary: '创建和管理本地账号、密码哈希、SSH 密钥、附加组、登录 shell、linger 与免密 sudo。',
    targets: '~/.ssh/id_rsa · ~/.ssh/authorized_keys',
  },
  {
    name: 'systemd/journald',
    link: '/builtin/modules/systemd/journald.html',
    scope: 'system',
    pkg: '无',
    pkgSource: 'none',
    summary: '管理系统日志的持久化、容量上限和保留期。',
    targets: '/etc/systemd/journald.conf.d/60-dotm-journald.conf',
  },
  {
    name: 'systemd/timesyncd',
    link: '/builtin/modules/systemd/timesyncd.html',
    scope: 'system',
    pkg: '无',
    pkgSource: 'none',
    summary: '管理 NTP 和备用服务器，启用 systemd-timesyncd 前检查其他授时服务。',
    targets: '/etc/systemd/timesyncd.conf.d/60-dotm-timesyncd.conf',
  },
]
</script>

# 内置配置单元

dotm 的 Arch 包把常用配置单元安装到 `/usr/share/dotm/builtin/`。你可以按名称启用这些模块和 feature，多个配置仓库可以共用随包提供的模板。

## 目录与现有内置单元

在终端运行 `dotm builtin list` 浏览此目录，或用 `dotm builtin info network/sshd` 查看单元的参数、调用示例和文档地址。 [命令参数](../cli.md#builtin)

### 内置 Feature

<BuiltinCatalog :items="builtinFeatures" />

### 内置 Module

<BuiltinCatalog :items="builtinModules" />

## 调用方式与查找优先级

用 `use_module` 或 `use_feature` 按名称启用内置配置单元：

```ruby [hosts/index.rb]
default_user "alice"
use_module "network/ssh", hosts: { build: { hostname: "build.example.org" } }
use_module "network/sshd", ports: [22, 2222]
```

客户端和服务端模块都在系统作用域生效。用户密钥可随 `default_user` 或其他账号声明部署。

- 裸名引用内置模块，例如 `use_module "network/ssh"`。
- `@/` 引用工作区模块。例如 `use_module "@/network/ssh"` 检查 `modules/network/ssh.rb` 和 `modules/network/ssh/module.rb`。两个入口都存在时报错。
- feature 的裸名优先查找本地定义，`use_feature "@/name"` 只查本地，`use_feature "builtin/name"` 直接引用内置 feature。
- 构建错误、预览、导入冲突和包清单显示实际逻辑路径，例如 `builtin/modules/network/ssh/module.rb:1`。

## 作用域与参数合并

- **固有作用域（`scope`）**：
  - 声明了 `scope :user` 的内置单元（如 [`shell/fish`](./modules/shell/fish.md)）必须在存在目标用户的上下文中调用（例如已设置 `default_user` 或位于 `for_user` 块内）；在系统上下文调用会在构建阶段报错。
  - 声明了 `scope :system` 的内置单元（如 [`network/smbd`](./modules/network/smbd.md)、[`network/sshd`](./modules/network/sshd.md)、[`system/sudo`](./modules/system/sudo.md)、[`system/base`](./modules/system/base.md)、[`systemd/timesyncd`](./modules/systemd/timesyncd.md)、[`network/xray`](./modules/network/xray.md)）会自动在系统作用域求值并合并到该主机的唯一系统实例，在已设置 `default_user` 的主机中可直接调用而无需包裹 `for_system`（若直接写在显式 `for_user` 块内，仍按系统作用域生效并输出 `warning:`）。
- **参数合并与主机裁决**：多个 `feature` 可以同时调用同一个内置 Module，互补参数会自动合并，支持 `merge: :by_key` 的映射参数会按第一层键合并；存在分歧时可在主机入口 `hosts/<host>.rb` 中再次调用该内置 Module 裁决，或用同键 `nil` 取消继承项。

## 统一设计与使用约定

以下约定帮助你选择模块参数。开发或扩展内置模块时，请参阅本节末尾的设计原则。

- **作用域与角色拆分**：每个内置单元在入口顶层静态声明 `scope :system` 或 `scope :user`。同一软件跨作用域的能力分开实现，同域多种运行形态用 `role:` 区分；角色专属参数在非所属角色下严格拒绝（显式传 `nil` 同样报错）。
- **统一的 `package:` 契约**：凡安装软件包的内置模块均提供 `package:` 参数，默认指向约定的 Arch 包并以白名单限制；传入 `package: nil` 跳过包声明，由目标机另行提供程序与服务单元。
- **Symbol 枚举与字面量分工**：封闭枚举与通配符统一使用 Symbol（如 `:server`、`:client`、`:all`）；包名、路径、域名、用户名等外部系统字面值使用 String。
- **自定义扩展配置 `extra_config:`**：行式文本配置模块接受 `nil`、字符串或单行字符串数组，校验后追加到主配置末尾；JSON 配置模块按顶层键 `by_key` 汇总，顶层 `nil` 取消继承项，其余键值递归深合并。
- **落盘前离线校验**：上游提供单文件语法/结构检查时，通过 `file(..., validate: [...])` 校验暂存文件，通过后才替换目标文件。
- **确定性输出与文件头**：可注释文本配置以 `# Managed by dotm (builtin/<name>)` 作为首行；JSON 与纯公钥列表不加注释头。

完整约定与文档编写规则见 [内置配置单元设计与实现原则](https://github.com/xingjianxu/dotm/blob/master/docs/spec/builtin.md)，Core DSL 校验原语见 [构建期校验](../ruby-api.md#core-dsl-helpers)。

## 在本地封装内置模块

```ruby
# modules/network/ssh.rb
scope :user

param :hosts, merge: :by_key, default: {}
param :authorized_keys
param :authorized_keys_files

use_module "network/ssh",
           identity_file: "~/.ssh/id_ed25519",
           hosts: params[:hosts],
           **params.slice(:authorized_keys, :authorized_keys_files).compact
```

主机和 feature 用 `use_module "@/network/ssh"` 启用此工作区封装。

## 升级现有模块调用

用旧版本完成待重试的应用。更新工作区中的调用，然后用新版重新构包并预览。

`network/nftables` 网关在重新应用后默认允许 IPv4 转发。要保留原有的转发白名单，请先显式设置 `forward_policy: :drop`。[网关升级与首次接管检查](./modules/network/nftables.md#安全边界、迁移与撤回)

| 旧的内置模块名（含旧 `builtin/` 写法） | 新的内置模块名 |
| --- | --- |
| `dev/antigravity` | `ai/antigravity` |
| `dev/codex` | `ai/codex` |
| `development/git` | `dev/git` |
| `smbd` | `network/smbd` |
| `ssh` | `network/ssh` |
| `sshd` | `network/sshd` |
| `xray` | `network/xray` |
| `system` | `system/base` |
| `sudo` | `system/sudo` |
| `journald` | `systemd/journald` |
| `timesyncd` | `systemd/timesyncd` |

将主机和 feature 中的 `use_module "dev/antigravity"` 和 `use_module "dev/codex"` 分别改为 `use_module "ai/antigravity"` 和 `use_module "ai/codex"`。旧名称不再可用。首次预览时，Codex 配置文件头的模块名会随之更新。

原先解析到工作区的调用要加 `@/`，例如把 `use_module "git"` 改为 `use_module "@/git"`。原先同名覆盖的调用也要显式指向工作区，封装内部的调用改用新的内置完整名称。

启用 `shell/fish` 模块后，Fish 默认优先查找 `~/.local/bin` 中的命令。可用 [`path_prepend: nil`](./modules/shell/fish.md#参数参考) 关闭前置。

直接调用 `shell/fish` 时，旧登录 shell 参数的替换方式见 [Fish 模块迁移说明](./modules/shell/fish.md#安全边界、迁移与撤回)。

### 迁移 `system/shell`

原内置模块 `system/shell` 已移除。未标记主机仍由 [`system/base`](./modules/system/base.md) 默认安装原有七个工具，`builtin/base` 也会引用该模块。新版主机在 `system/base` 的 `package:` 中显式选择所需工具。

```ruby
packages %w[bind btop inetutils iperf3 nmap usbutils wget]
```

- 原来通过 `package:` 选择了单个包或部分包时，只在 `packages` 中列出原先选择的包。例如 `packages "bind", "wget"`。
- 原来传入 `package: nil` 时，删除旧调用即可。移除声明后，已安装的软件包仍保留。

如果旧配置通过 `builtin/shell` 安装这些工具，按 [Shell feature 的迁移说明](./features/shell.md#安全边界、迁移与撤回) 更新。

## 相关页面

- [Ruby DSL 编写指南：引用内置定义](../ruby-api.md#引用内置定义builtin)
- [常见场景与示例：内置模块组合用法](../examples.md#openssh-modules)
- [导入现有配置：重复导入与内置声明冲突](../import.md#重复导入、重名与跳过规则)
- [内置配置单元设计与实现原则（权威规范）](https://github.com/xingjianxu/dotm/blob/master/docs/spec/builtin.md)
