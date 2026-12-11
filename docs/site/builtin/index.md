<script setup>
const builtinModules = [
  {
    name: 'journald',
    link: '/builtin/modules/journald.html',
    scope: 'system',
    pkg: 'Arch 系统基线',
    pkgSource: 'none',
    summary: '管理系统日志的持久化、容量上限和保留期。',
    targets: '/etc/systemd/journald.conf.d/60-dotm-journald.conf · systemd-journald.service',
  },
  {
    name: 'smbd',
    link: '/builtin/modules/smbd.html',
    scope: 'system',
    pkg: 'samba，启用 WSD 时另装 wsdd',
    pkgSource: 'official',
    summary: '管理 Samba 认证共享与访客共享，可启用 WSD 或 NetBIOS 发现，落盘前通过 testparm 校验。',
    targets: '/etc/samba/smb.conf · smb.service',
  },
  {
    name: 'ssh',
    link: '/builtin/modules/ssh.html',
    scope: 'user',
    pkg: 'openssh',
    pkgSource: 'official',
    summary: '管理目标用户的 ~/.ssh/config、通过 age 加密分发的默认私钥，以及 ~/.ssh/authorized_keys 入站授权公钥。',
    targets: '~/.ssh/config · authorized_keys',
  },
  {
    name: 'sshd',
    link: '/builtin/modules/sshd.html',
    scope: 'system',
    pkg: 'openssh',
    pkgSource: 'official',
    summary: '管理整机 /etc/ssh/sshd_config、多端口监听、公钥或 CA 用户证书认证、sshd.service 自启与校验后安全重载。',
    targets: '/etc/ssh/sshd_config · sshd.service',
  },
  {
    name: 'sudo',
    link: '/builtin/modules/sudo.html',
    scope: 'system',
    pkg: 'sudo',
    pkgSource: 'official',
    summary: '安装 Arch 官方 sudo 软件包，管理 /etc/sudoers.d/50-<dropin> 规则文件，落盘前通过 visudo -cf 校验。',
    targets: '/etc/sudoers.d/50-<dropin>',
  },
  {
    name: 'system',
    link: '/builtin/modules/system.html',
    scope: 'system',
    pkg: 'Arch 系统基线',
    pkgSource: 'none',
    summary: '管理 Arch 主机名、时区、locale、虚拟控制台、本地名称表和内核设置。',
    targets: '/etc/hostname · /etc/localtime · /etc/locale.conf · /etc/locale.gen · /etc/vconsole.conf · /etc/hosts · sysctl.d · modules-load.d',
  },
  {
    name: 'timesyncd',
    link: '/builtin/modules/timesyncd.html',
    scope: 'system',
    pkg: 'Arch systemd 基线',
    pkgSource: 'none',
    summary: '管理 NTP 和备用服务器，启用 systemd-timesyncd 前检查其他授时服务。',
    targets: '/etc/systemd/timesyncd.conf.d/60-dotm-timesyncd.conf · systemd-timesyncd.service',
  },
  {
    name: 'xray',
    link: '/builtin/modules/xray.html',
    scope: 'system',
    pkg: 'xray-bin',
    pkgSource: 'aur',
    summary: '部署 VLESS + TCP + Reality 服务端、本机代理客户端或 TPROXY 透明代理网关，管理 JSON、age 凭据与 xray.service。',
    targets: '/etc/xray/config.json · xray.service',
  },
]
</script>

# 内置配置单元

dotm 随可执行文件内置了一组常用配置单元，你可以像调用自己仓库里的 `module` 或 `feature` 一样直接启用它们，无需在每个配置仓库中重复编写相同模板。

## 目录与现有内置单元

### 内置 Module

<BuiltinCatalog :items="builtinModules" />

> [!NOTE]
> 当前内置交付均以单一职责的 `module` 为主（按字母序排列）。未来新增端到端跨软件组合时，将在「内置 Feature」分组中按同样标准提供文档。

## 调用方式与查找优先级

用 `use_module` 或 `use_feature` 按名称启用内置配置单元：

```ruby
use_module "ssh", identity_file: "~/.ssh/id_ed25519"
use_module "sshd", ports: [22, 2222]
```

1. **本地优先**：调用 `use_module "<名称>"` 时，dotm 会先检查工作区中的 `modules/<名称>.rb` 和 `modules/<名称>/module.rb`（`use_feature` 对应检查 `features/`）。两个标准入口都不存在时，才查找内置定义。
2. **显式指定内置版本**：工作区存在同名定义时，可加 `builtin/` 前缀指定内置版本，例如 `use_module "builtin/ssh"` 或 `use_feature "builtin/<名称>"`。`builtin/` 后必须恰有一个有效名称。
3. **短名与前缀名共用实例**：指向同一内置模块的短名与带前缀的名称合并到同一个实例。dotm 按「模块 + 主机 + 目标用户」汇总参数并展开一次。
4. **稳定的诊断位置**：只有实际引用到的内置单元才会参与求值。构建报错、预览输出、`dotm import` 冲突检查和包清单中都会显示稳定的逻辑路径（例如 `builtin/modules/ssh/module.rb:1`）。

## 作用域与参数合并

- **固有作用域（`scope`）**：
  - 声明了 `scope :user` 的内置单元（如 [`ssh`](./modules/ssh.md)）必须在存在目标用户的上下文中调用（例如已设置 `default_user` 或位于 `for_user` 块内）；在系统上下文调用会在构建阶段报错。
  - 声明了 `scope :system` 的内置单元（如 [`smbd`](./modules/smbd.md)、[`sshd`](./modules/sshd.md)、[`sudo`](./modules/sudo.md)、[`system`](./modules/system.md)、[`timesyncd`](./modules/timesyncd.md)、[`xray`](./modules/xray.md)）会自动在系统作用域求值并合并到该主机的唯一系统实例，在已设置 `default_user` 的主机中可直接调用而无需包裹 `for_system`（若直接写在显式 `for_user` 块内，仍按系统作用域生效并输出 `warning:`）。
- **参数合并与主机裁决**：多个 `feature` 可以同时调用同一个内置 Module，互补参数会自动合并，支持 `merge: :by_key` 的映射参数会按第一层键合并；存在分歧时可在主机入口 `hosts/<host>.rb` 中再次调用该内置 Module 裁决，或用同键 `nil` 取消继承项。

## 统一设计与使用约定

> [!IMPORTANT]
> 新增、重构或扩展内置 `module` 和 `feature` 时均须尽量遵循以下统一原则。若目标软件特性、配置模型、安全约束或运维机制与原则冲突，必须先停下来提醒用户确认并记录例外依据。

- **作用域与角色拆分**：每个内置单元在入口顶层静态声明 `scope :system` 或 `scope :user`。同一软件跨作用域的能力分开实现，同域多种运行形态用 `role:` 区分；角色专属参数在非所属角色下严格拒绝（显式传 `nil` 同样报错）。
- **统一的 `package:` 契约**：凡安装软件包的内置模块均提供 `package:` 参数，默认指向约定的 Arch 包并以白名单限制；传入 `package: nil` 跳过包声明，由目标机另行提供程序与服务单元。
- **Symbol 枚举与字面量分工**：封闭枚举与通配符统一使用 Symbol（如 `:server`、`:client`、`:all`）；包名、路径、域名、用户名等外部系统字面值使用 String。
- **受控逃生舱 `extra_config:`**：行式文本配置模块接受 `nil`、字符串或单行字符串数组，校验后追加到主配置末尾；JSON 配置模块按顶层键 `by_key` 汇总，顶层 `nil` 取消继承项，其余键值递归深合并。
- **落盘前离线校验**：上游提供单文件语法/结构检查时，通过 `file(..., validate: [...])` 校验暂存文件，通过后才替换目标文件。
- **确定性输出与文件头**：可注释文本配置以 `# Managed by dotm (builtin/<name>)` 作为首行；JSON 与纯公钥列表不加注释头。

完整约定与文档编写规则见 [内置配置单元设计与实现原则](https://github.com/xingjianxu/dotm/blob/master/docs/spec/builtin.md)，Core DSL 校验原语见 [构建期校验](../ruby-api.md#core-dsl-helpers)。

## 在本地封装或覆盖内置单元

如果你希望为内置模块统一预置团队默认参数，或附带额外声明，可以在工作区创建同名本地模块，并在其中转发调用 `builtin/<名称>`：

```ruby
# modules/ssh.rb
scope :user

param :hosts, merge: :by_key, default: {}
param :authorized_keys

use_module "builtin/ssh",
           identity_file: "~/.ssh/id_ed25519",
           hosts: params[:hosts],
           authorized_keys: params[:authorized_keys]
```

主机和 feature 随后可直接通过 `use_module "ssh", ...` 调用这个本地封装。

## 相关页面

- [Ruby DSL 编写指南：引用内置定义](../ruby-api.md#引用内置定义builtin)
- [常见场景与示例：内置模块组合用法](../examples.md#openssh-modules)
- [导入现有配置：重复导入与内置声明冲突](../import.md#重复导入、重名与跳过规则)
- [内置配置单元设计与实现原则（权威规范）](https://github.com/xingjianxu/dotm/blob/master/docs/spec/builtin.md)
