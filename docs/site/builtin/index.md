# 内置配置单元

dotm 随可执行文件内置了一组常用配置单元，你可以像调用自己仓库里的 `module` 或 `feature` 一样直接启用它们，无需在每个配置仓库中重复编写相同模板。

## 目录与现有内置单元

### 内置 Module

| 单元 | 作用域 | 简介 |
| --- | --- | --- |
| [`ssh`](./modules/ssh.md) | `scope :user` | 管理目标用户的 `openssh` 软件包、`~/.ssh/config`（出站默认身份与主机别名）、基于 `age` 的私钥部署，以及 `~/.ssh/authorized_keys` 入站授权公钥。 |
| [`sshd`](./modules/sshd.md) | `scope :system` | 管理整机 `openssh` 软件包、独立的 `/etc/ssh/sshd_config`、多端口监听、公钥或 CA 用户证书认证、`sshd.service` 自启以及配置校验后自动重载。 |
| [`xray`](./modules/xray.md) | `scope :system` | 部署 VLESS Reality 服务端、普通客户端或透明代理网关，管理 JSON 配置、age 凭据与 `xray.service`。 |
| [`sudo`](./modules/sudo.md) | `scope :system` | 安装 Arch 的 `sudo` 软件包，管理 `/etc/sudoers.d/` 下的规则文件，替换前用 `visudo` 校验。 |

---

## 调用方式与查找优先级

用 `use_module` 或 `use_feature` 按名称启用内置配置单元。

```ruby
use_module "ssh", identity_file: "~/.ssh/id_ed25519"
use_module "sshd", ports: [22, 2222]
```

1. **本地优先**：调用 `use_module "<名称>"` 时，dotm 会先检查工作区中的 `modules/<名称>.rb` 和 `modules/<名称>/module.rb`（`use_feature` 对应检查 `features/`）。两个标准入口都不存在时，才查找内置定义。
2. 工作区有同名定义时，可加 `builtin/` 前缀指定内置版本，例如 `use_module "builtin/ssh"` 或 `use_feature "builtin/<名称>"`。`builtin/` 后必须恰有一个有效名称。
3. 指向同一内置模块的短名与带前缀的名称共用一个实例。dotm 按模块、主机和目标用户汇总参数并展开一次。
4. **稳定的诊断位置**：只有实际引用到的内置单元才会参与求值。构建报错、预览输出、`dotm import` 冲突检查和包清单中都会显示稳定的逻辑路径（例如 `builtin/modules/ssh/module.rb:1`）。

---

## 作用域与参数合并

- **固有作用域（`scope`）**：
  - 声明了 `scope :user` 的内置单元（如 [`ssh`](./modules/ssh.md)）必须在存在目标用户的上下文中调用（例如已设置 `default_user` 或位于 `for_user` 块内）；在系统上下文调用会在构建阶段报错。
  - 声明了 `scope :system` 的内置单元（如 [`sshd`](./modules/sshd.md)）会自动在系统作用域求值并合并到该主机的唯一系统实例，在已设置 `default_user` 的主机中可直接调用而无需外层包裹 `for_system`（若直接写在显式 `for_user` 块内，仍按系统作用域生效并输出 `warning:`）。
- **参数合并与裁决**：多个 `feature` 可以同时调用同一个内置 Module，互补参数会自动合并，支持 `merge: :by_key` 的映射参数会按第一层键合并；存在分歧时可在主机入口 `hosts/<host>.rb` 中再次调用该内置 Module 裁决。

---

## 统一设计与使用约定

新增、重构或扩展内置 `module` 和 `feature` 时均须尽量遵循以下约定。若目标软件特性、配置模型、安全约束或运维机制与统一原则冲突，必须先停下来提醒用户确认，并记录例外依据。各单元当前支持的参数见对应页面。

- 每个内置单元在入口声明固有 `scope :system` 或 `scope :user`。同一软件的系统级和用户级能力分开实现，同一作用域内的多种运行模式用 `role:` 区分。角色专属参数只能在对应角色下传入，显式传 `nil` 也算传参。
- 安装软件的内置模块提供 `package:`，默认选择约定的 Arch 包，并以白名单限制包名。传入 `package: nil` 跳过包声明，目标机需自行提供可执行文件和适用的 systemd 单元。
- 封闭枚举及通配符用 Symbol，例如 `:server`、`:client`、`:all`。包名、路径、域名等外部系统字面值用字符串。
- 使用 `extra_config:` 补充模块未暴露的配置。行式配置接受 `nil`、字符串或字符串数组，校验后追加到生成的配置末尾。JSON 配置按键汇总，顶层 `nil` 取消继承项，其余值校验后递归合并。
- 上游提供单文件离线校验时，通过 `file(..., validate: [...])` 校验暂存文件。校验成功后才替换目标文件。
- 支持注释的文本配置以 `# Managed by dotm (builtin/<name>)` 为首行。JSON 和纯公钥列表直接写出数据。

完整约定见 [内置配置单元设计与实现原则](https://github.com/xingjianxu/dotm/blob/master/docs/spec/builtin.md)。Core DSL 的用法见 [构建期校验](../ruby-api.md#core-dsl-helpers)。

---

## 在本地封装或覆盖内置单元

如果你希望为内置模块统一预置团队默认参数，或附带额外声明，可以在工作区创建同名本地模块，然后在其中转发调用 `builtin/<名称>`：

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

主机和 feature 可用 `use_module "ssh", ...` 调用这个本地封装。

---

## 相关页面

- [Ruby DSL 编写指南：引用内置定义](../ruby-api.md#引用内置定义builtin)
- [常见场景与示例：配置 OpenSSH 客户端和服务端](../examples.md#openssh-modules)
- [导入现有配置：重复导入与内置声明冲突](../import.md#重复导入、重名与跳过规则)
- [设计规范：内置 module 与 feature](https://github.com/xingjianxu/dotm/blob/master/docs/spec/declarations.md#builtin)
