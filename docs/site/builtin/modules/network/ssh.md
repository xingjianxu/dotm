# `network/ssh` {#builtin-network-ssh}

`ssh` 是面向单个账号的用户级 OpenSSH 配置模块，用来统一管理 Arch 的 `openssh` 软件包、用户出站连接配置（`~/.ssh/config`）、通过 `age` 加密分发的默认私钥，以及账号入站授权公钥（`~/.ssh/authorized_keys`）。

<BuiltinMeta
  kind="Module"
  scope="user"
  call='use_module "network/ssh", ...'
  path="builtin/modules/network/ssh/module.rb"
  pkg="openssh"
  pkg-source="official"
  targets="~/.ssh、~/.ssh/config、受管私钥、~/.ssh/authorized_keys"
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
           authorized_keys: File.read("keys/ssh/alice.pub").strip,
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

先在主机入口声明目标用户的 age 公钥，再用 `dotm secret set` 录入私钥，随后在 `ssh` 中通过 `identity_secret:` 引用：

```ruby
# hosts/laptop.rb
age_key user: "alice"
default_user "alice"

use_module "network/ssh",
           identity_file: "~/.ssh/id_deploy",
           identity_secret: "ssh-deploy",
           hosts: {
             build: { hostname: "build.example.org", user: "ci" }
           }
```

录入私钥并预览、应用：

```bash
dotm secret set --host laptop --user alice ssh-deploy < ~/.ssh/id_deploy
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

不需要出站 `~/.ssh/config` 时，可以只传 `authorized_keys:`，配合 [`sshd`](./sshd.md) 使用：

```ruby
# hosts/build.rb
default_user "alice"

use_module "network/ssh",
           authorized_keys: [File.read("keys/ssh/alice.pub").strip]

use_module "network/sshd", ports: [22, 2222]
```

### 4. 为多个用户分别配置 SSH

在同一个主机入口中，通过 `for_user` 为不同账号分别调用 `ssh`（模块实例按「主机 + 目标用户」隔离）：

```ruby
# hosts/build.rb
default_user "alice"
account "deploy"

use_module "network/ssh",
           authorized_keys: [File.read("keys/ssh/alice.pub").strip]

for_user "deploy" do
  use_module "network/ssh",
             authorized_keys: [File.read("keys/ssh/deploy.pub").strip]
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
