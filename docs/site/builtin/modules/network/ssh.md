# `network/ssh` {#builtin-network-ssh}

`ssh` 是面向单个账号的用户级 OpenSSH 配置模块，用来统一管理 Arch 的 `openssh` 软件包、用户出站连接配置（`~/.ssh/config`）、通过 `age` 加密分发的默认私钥，以及账号入站授权公钥（`~/.ssh/authorized_keys`）。

<BuiltinMeta
  kind="Module"
  scope="user"
  call='use_module "network/ssh", ...'
  path="builtin/modules/network/ssh/module.rb"
  pkg="openssh"
  pkg-source="official"
  targets="~/.ssh/config · <identity_file> · ~/.ssh/authorized_keys"
/>

> [!NOTE]
> 用 `use_module "network/ssh"` 启用内置模块。用 `use_module "@/network/ssh"` 引用工作区里的同名模块。

## 快速示例

::: code-group

```ruby [hosts/workstation.rb]
default_user "alice"

use_module "network/ssh",
           identity_file: "~/.ssh/id_ed25519",
           hosts: {
             build: { hostname: "build.example.org", user: "ci", port: 2222 },
             git: { hostname: "git.example.org", user: "git", identity_file: "~/.ssh/id_git" }
           },
           authorized_keys_files: "keys/ssh/alice.pub",
           extra_config: ["Host *", "  ServerAliveInterval 60"]
```

```ssh-config [生成的 ~/.ssh/config]
# Managed by dotm (builtin/network/ssh)
Match originalhost build
  HostName build.example.org
  User ci
  Port 2222

Match originalhost git
  HostName git.example.org
  User git
  IdentityFile "~/.ssh/id_git"
  IdentitiesOnly yes

Match originalhost *,!git
  IdentityFile "~/.ssh/id_ed25519"
  IdentitiesOnly yes

Host *
  ServerAliveInterval 60
```

:::

> [!TIP]
> 如果需要配置整机的 `sshd` 服务端（`/etc/ssh/sshd_config` 与 `sshd.service`），请配合使用 [`sshd`](./sshd.md)。

## 参数参考

<!--@include: ../../../../spec/network/ssh.md#params-->

## 受管资源与生效机制

### 受管资源

<!--@include: ../../../../spec/network/ssh.md#resources-->

### 校验与生效

<!--@include: ../../../../spec/network/ssh.md#validation-->

## 常见场景与协作

### 1. 用 `age` 加密分发默认私钥

先准备工作区 age 密钥，再用 `dotm secret encrypt` 录入 SSH 私钥。随后在 `ssh` 中通过 `identity_secret:` 引用。

```ruby
# hosts/laptop.rb
default_user "alice"

use_module "network/ssh",
           identity_file: "~/.ssh/id_deploy",
           identity_secret: "@/secrets/ssh-deploy.age",
           hosts: {
             build: { hostname: "build.example.org", user: "ci" }
           }
```

录入私钥并预览、应用：

```bash
dotm secret encrypt secrets/ssh-deploy.age < ~/.ssh/id_deploy
dotm plan --host laptop
dotm apply --host laptop
```

目标端缺少可用解密私钥或读取权限时，`plan` 会返回不完整。完整流程见 [敏感配置与密钥管理](../../../secrets.md)。

### 2. 多个 Feature 协作贡献主机别名

`hosts:` 使用 `merge: :by_key`，不同 feature 可以各自补充主机别名，主机入口可按同键覆盖或赋 `nil` 取消继承项：

```ruby
# features/dev.rb
use_module "network/ssh",
           hosts: {
             git: { hostname: "git.example.org", user: "git" }
           }

# features/ops.rb
use_module "network/ssh",
           hosts: {
             bastion: { hostname: "bastion.example.org", user: "ops", port: 2222 }
           }

# hosts/workstation.rb
default_user "alice"
use_feature "dev"
use_feature "ops"
use_module "network/ssh",
           identity_file: "~/.ssh/id_ed25519",
           hosts: {
             git: nil,
             bastion: { hostname: "bastion-eu.example.org", user: "ops", port: 2222 }
           }
```

### 3. 仅为服务器账号配置入站公钥

只管理入站公钥时，把公钥放在工作区根目录下的 `keys/ssh/alice.pub`，再配合 [`sshd`](./sshd.md) 使用。

```ruby
# hosts/build.rb
default_user "alice"

use_module "network/ssh",
           authorized_keys_files: "keys/ssh/alice.pub"

use_module "network/sshd", ports: [22, 2222]
```

### 4. 为多个用户分别配置 SSH

在同一个主机入口中，通过 `for_user` 为不同账号分别调用 `ssh`（模块实例按「主机 + 目标用户」隔离）：

```ruby
# hosts/build.rb
default_user "alice"
account "deploy"

use_module "network/ssh",
           authorized_keys_files: "keys/ssh/alice.pub"

for_user "deploy" do
  use_module "network/ssh",
             authorized_keys_files: "keys/ssh/deploy.pub"
end
```

## 安全边界、迁移与撤回

> [!WARNING]
> 在未设置 `default_user` 且不在 `for_user` 块内调用 `ssh` 会在构建阶段报错（系统级 SSH 服务请使用 [`sshd`](./sshd.md)）。修改或撤回正在使用的私钥与 `authorized_keys:` 前，请先保留现有会话或控制台，并用新会话验证仍可登录。

### 备份、撤回与恢复

<!--@include: ../../../../spec/network/ssh.md#withdrawal-->

首次覆盖备份与受管文件撤回机制详见 [核心机制与安全保护](../../../how-it-works.md)。

## 相关页面

- [内置配置单元总览](../../index.md)
- [`sshd`（系统 OpenSSH 服务端）](./sshd.md)
- [敏感配置与密钥管理](../../../secrets.md)
- [常见场景与示例：OpenSSH 客户端与服务端](../../../examples.md#openssh-modules)
- [`ssh` 内置模块规范（GitHub）](https://github.com/xingjianxu/dotm/blob/master/docs/spec/network/ssh.md)

## 实际系统操作与产出文件

该模块（`scope :user`）安装 `openssh` 软件包，并按需为目标账号创建 `~/.ssh` 目录及写入出站配置、加密分发的私钥和入站授权公钥；不传任何文件相关参数时仅安装包，不创建 `~/.ssh` 或任何文件。

### 实际配置操作

- **软件包管理**：`package:` 非 `nil`（默认 `"openssh"`）时声明 `packages params[:package]`；传入 `package: nil` 时省略。无 AUR 包声明。
- **目录与文件写入**：仅当至少需要写入 `config`、私钥或 `authorized_keys` 之一时创建 `~/.ssh`（`0700`），所有受管文件均为目标用户所有、权限 `0600`（无符号链接）。私钥使用原始 `secret(identity_secret)` 写入 `identity_file:` 指定路径（须位于 `~/.ssh/` 下且避开保留文件名）；`authorized_keys` 不加注释头，`authorized_keys_files` 从工作区读取公钥文件。
- **服务与系统命令 / 动作**：无服务管理、无环境变量声明、无 `action`。
- **校验动作**：公钥合法性在发起端构建期校验（优先调用 `ssh-keygen`，缺失时降级为纯 Ruby 校验并标记 `reusable: false`）；目标端无文件级 `validate:`。

### 产出文件与目录

| 路径 | 类型与权限 | 生成条件 | 用途与内容来源 |
| --- | --- | --- | --- |
| `~/.ssh` | 目录，`0700`（目标用户） | 需要写入下方任一文件 | 用户 SSH 配置目录 |
| `~/.ssh/config` | 文件，`0600`（目标用户） | 声明了 `identity_file`、有效 `hosts` 或非空 `extra_config` | 首行为 `# Managed by dotm (builtin/network/ssh)`，含按别名排序的 `Match originalhost` 块、默认身份块与 `extra_config` |
| `<identity_file>`（位于 `~/.ssh/` 下） | 文件，`0600`（目标用户） | 配置 `identity_secret` | 解密后的原始 SSH 私钥 |
| `~/.ssh/authorized_keys` | 文件，`0600`（目标用户） | `authorized_keys` 或 `authorized_keys_files` 非 `nil` | 去重后的纯公钥行（`[]` 时为空文件） |

模块自身无额外运行时副作用文件；首次覆盖已有文件时 dotm 会留存 `.bak` 备份（受管私钥为加密备份）。
