# `network/sshd` {#builtin-network-sshd}

`sshd` 是系统级 OpenSSH 服务端配置模块，负责管理整机的 `/etc/ssh/sshd_config`、多端口监听、公钥或 CA 用户证书认证以及 `sshd.service` 自启，并在落盘前与变更后自动执行语法校验与安全重载。

<BuiltinMeta
  kind="Module"
  scope="system"
  call='use_module "network/sshd", ...'
  path="builtin/modules/network/sshd/module.rb"
  pkg="openssh"
  pkg-source="official"
  validate="sshd -t -f"
  targets="/etc/ssh/sshd_config、CA 公钥文件、sshd.service、reload-sshd"
/>

> [!NOTE]
> 用 `use_module "network/sshd"` 启用内置模块。用 `use_module "@/network/sshd"` 引用工作区里的同名模块。

## 快速示例

::: code-group

```ruby [hosts/build.rb]
default_user "alice"

# sshd 声明了 scope :system，在 default_user 下可直接调用
use_module "network/sshd",
           ports: [22, 2222],
           extra_config: "ClientAliveInterval 60"
```

```ssh-config [生成的 /etc/ssh/sshd_config]
# Managed by dotm (builtin/network/sshd)
Port 22
Port 2222
UsePAM yes
PrintMotd no
Subsystem sftp /usr/lib/ssh/sftp-server
AuthenticationMethods publickey
PubkeyAuthentication yes
PasswordAuthentication no
KbdInteractiveAuthentication no
AuthorizedKeysCommand none
AuthorizedKeysFile .ssh/authorized_keys
ClientAliveInterval 60
```

:::

> [!TIP]
> 如需同时管理账号的 `~/.ssh/authorized_keys` 或出站 `~/.ssh/config`，请配合使用 [`ssh`](./ssh.md)。

## 参数参考

<!--@include: ../../../../spec/network/sshd.md#params-->

## 受管资源与生效机制

### 受管资源

<!--@include: ../../../../spec/network/sshd.md#resources-->

### 生成配置示例

::: code-group

```ssh-config [:public_key 模式（默认）]
# Managed by dotm (builtin/network/sshd)
Port 22
Port 2222
UsePAM yes
PrintMotd no
Subsystem sftp /usr/lib/ssh/sftp-server
AuthenticationMethods publickey
PubkeyAuthentication yes
PasswordAuthentication no
KbdInteractiveAuthentication no
AuthorizedKeysCommand none
AuthorizedKeysFile .ssh/authorized_keys
ClientAliveInterval 60
```

```ssh-config [:certificate 模式]
# Managed by dotm (builtin/network/sshd)
Port 22
UsePAM yes
PrintMotd no
Subsystem sftp /usr/lib/ssh/sftp-server
AuthenticationMethods publickey
PubkeyAuthentication yes
PasswordAuthentication no
KbdInteractiveAuthentication no
AuthorizedKeysCommand none
AuthorizedKeysFile none
TrustedUserCAKeys /etc/ssh/dotm-user-ca-keys.pub
```

:::

### 校验与生效

<!--@include: ../../../../spec/network/sshd.md#validation-->

[安装动作与重试](../../../ruby-api.md#action)

落盘前校验机制详见 [Ruby DSL：落盘前校验参数](../../../ruby-api.md#file-validation)。

## 常见场景与协作

### 1. 安全迁移 SSH 监听端口

远程修改 SSH 端口时，推荐分两步切换以避免失联：

**第一步：同时监听旧端口与新端口**

```ruby
# hosts/build.rb
default_user "alice"

use_module "network/ssh",
           authorized_keys_files: "keys/ssh/alice.pub"
use_module "network/sshd", ports: [22, 2222]
```

执行 `dotm apply --host build --sudo` 后，**保持现有 SSH 会话不退出**，另开终端验证新端口连通性：

```bash
ssh -p 2222 build
```

**第二步：更新管理机 SSH 连接配置并移除旧端口**

在管理机 `~/.ssh/config` 中将 `build` 的 `Port` 改为 `2222`，再将声明改为 `ports: 2222` 并再次执行 `dotm apply --host build --sudo`。

### 2. 启用 OpenSSH 用户证书认证

```ruby
# hosts/build.rb
default_user "alice"

use_module "network/sshd",
           ports: 22,
           authentication: :certificate,
           trusted_user_ca_keys: File.read("keys/ssh/user-ca.pub").strip
```

切换前请确认：
1. 已使用该 CA 为目标账号签发有效用户证书，且证书的 `principal` 包含该登录账号名（例如 `alice`）。
2. 保留已有远程会话或主机控制台，应用后用新会话验证证书登录成功，再关闭旧会话。

### 3. 配合登录会话环境变量（`login_env`）

在主机入口顶层同时声明 `login_env "sshd"` 时，由于 `sshd` 生成的配置已启用 `UsePAM yes`，SSH 登录会话会自动加载受管环境变量：

```ruby
# hosts/build.rb
default_user "alice"
login_env "sshd"

env "EDITOR", "nvim"
use_module "network/sshd", ports: [22]
```

同一配置包启用 `sshd` 时，预检会按即将写入的 `/etc/ssh/sshd_config` 核对有效的 `UsePAM yes`；即使目标机当前为 `UsePAM no`，也可一次应用 `sshd` 与 `login_env "sshd"`。

## 安全边界、迁移与撤回

> [!WARNING]
> 模块固定禁用 `PasswordAuthentication` 与 `KbdInteractiveAuthentication`，并接管完整的 `/etc/ssh/sshd_config`。首次应用前请先检查原有主配置中的 `Include`、`Match` 与 drop-in，并确保目标账号已部署可用公钥（例如搭配 [`ssh`](./ssh.md)）或有效的 CA 证书。另请勿将 `sshd` 写在显式 `for_user` 块内（构建时会输出 `warning:` 并仍归一化为系统作用域）。

### 备份、撤回与恢复

<!--@include: ../../../../spec/network/sshd.md#withdrawal-->

首次覆盖备份与受管文件撤回机制详见 [核心机制与安全保护](../../../how-it-works.md)。

## 相关页面

- [内置配置单元总览](../../index.md)
- [`ssh`（用户 SSH 配置）](./ssh.md)
- [核心机制与安全保护（首次覆盖备份与撤回）](../../../how-it-works.md)
- [安装与部署（SSH 连接配置）](../../../usage.md)
- [常见场景与示例：OpenSSH 客户端与服务端](../../../examples.md#openssh-modules)
- [`sshd` 内置模块规范（GitHub）](https://github.com/xingjianxu/dotm/blob/master/docs/spec/network/sshd.md)

## 实际系统操作与产出文件

该模块（`scope :system`）安装 `openssh`，接管主配置 `/etc/ssh/sshd_config`（并在证书认证模式下写入 CA 公钥文件），启用 `sshd.service` 并在配置变更时校验并重载服务。

### 实际配置操作

- **软件包管理**：`package:` 非 `nil`（默认 `"openssh"`）时声明 `packages params[:package]`；传入 `package: nil` 时省略。无 AUR 包声明。
- **端口声明**：指定 `ports` 时声明 `port(:sshd, claim: ...)`，否则声明 `port(:sshd, default: 22)`。
- **目录与文件写入**：不显式创建目录或符号链接，始终以 `root:root`、`0644` 写入 `/etc/ssh/sshd_config`（强制 `UsePAM yes`、`PrintMotd no`、`Subsystem sftp /usr/lib/ssh/sftp-server`、`AuthenticationMethods publickey`、禁用密码/键盘交互登录与 `AuthorizedKeysCommand none`，末尾追加 `extra_config`）；仅当 `authentication: :certificate` 时写入 `/etc/ssh/dotm-user-ca-keys.pub`（`root:root`，`0644`）。
- **服务与系统命令 / 动作**：
  - 始终声明 `systemd.enable "sshd.service"`；
  - 声明 `action "reload-sshd"`（`watch:` 为 `sshd_config`，证书模式下同时监听 `dotm-user-ca-keys.pub`；`on_install: :skip`），执行 `/usr/bin/sshd -t && /usr/bin/systemctl reload sshd.service`。
- **校验动作**：`/etc/ssh/sshd_config` 落盘前执行校验脚本——若目标机尚无 `/etc/ssh/ssh_host_{ed25519,rsa,ecdsa}_key`，则在 `mktemp -d` 临时目录生成一次性 ed25519 主机密钥并运行 `/usr/bin/sshd -t -f "$1" -o "HostKey=$dir/host_key"`（退出时清理临时目录）；否则直接执行 `/usr/bin/sshd -t -f "$1"`。`/etc/ssh/dotm-user-ca-keys.pub` 无落盘前 `validate:`。

### 产出文件与目录

| 路径 | 类型与权限 | 生成条件 | 用途与内容来源 |
| --- | --- | --- | --- |
| `/etc/ssh/sshd_config` | 文件，`root:root`，`0644` | 始终 | 整机 OpenSSH 服务端主配置 |
| `/etc/ssh/dotm-user-ca-keys.pub` | 文件，`root:root`，`0644` | `authentication: :certificate` | 经校验的受信任用户 CA 公钥列表 |

运行时副作用：`systemd.enable` 维护 `sshd.service` 启用符号链接；校验时生成的临时主机密钥目录会自动删除。首次覆盖已有文件时 dotm 会留存 `.bak` 备份。
