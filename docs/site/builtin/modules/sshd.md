# `sshd` {#builtin-sshd}

`sshd` 管理整机的 `/etc/ssh/sshd_config`，启用并启动 `sshd.service`。dotm 在替换主配置前校验暂存文件，在主配置或受信 CA 公钥变更后校验整机配置并重载服务。

## 模块概览

| 项目 | 说明 |
| --- | --- |
| 单元类型 | 内置 Module |
| 调用方式 | `use_module "sshd", ...` |
| 固有作用域 | `scope :system`（在已设置 `default_user` 的主机中可直接调用，无需包裹 `for_system`） |
| 逻辑路径 | `builtin/modules/sshd/module.rb` |
| 软件包 | 默认 `openssh`，可用 `package: nil` 跳过 |
| 受管资源 | `/etc/ssh/sshd_config`（`root:root`, `0644`）、可选 `/etc/ssh/dotm-user-ca-keys.pub`（`root:root`, `0644`）、`systemd.enable "sshd.service"`、`action "reload-sshd"` |

工作区存在同名模块时，可加 `builtin/` 前缀指定内置模块。[调用方式与查找优先级](../index.md#调用方式与查找优先级)

---

## 快速示例

```ruby
# hosts/build.rb
default_user "alice"

# sshd 声明了 scope :system，在 default_user 下可直接调用
use_module "sshd", ports: [22, 2222], extra_config: "ClientAliveInterval 60"
```

> [!TIP]
> 如需同时管理账号的 `~/.ssh/authorized_keys` 或出站 `~/.ssh/config`，请配合使用 [`ssh`](./ssh.md)。

---

## 参数参考

| 参数 | 类型 | 默认值 | 说明 |
| --- | --- | --- | --- |
| `package:` | `String \| nil` | `"openssh"` | 只接受 `"openssh"` 或 `nil`。跳过包声明时，目标机须已有 OpenSSH 程序和服务单元。 |
| `ports:` | `Integer \| Array<Integer>` | `[22]` | 单个端口或非空端口数组，每项为 `1..65535` 的整数。自动去重排序，最多 8 个不同端口。 |
| `authentication:` | `:public_key \| :certificate` | `:public_key` | 认证模式：`:public_key` 使用各账号 `~/.ssh/authorized_keys`；`:certificate` 仅信任指定 CA 签发的用户证书。 |
| `trusted_user_ca_keys:` | `String \| Array<String>` | 省略 | `authentication: :certificate` 时必填，接受单条 OpenSSH CA 公钥或非空公钥数组。 |
| `extra_config:` | `String \| Array<String> \| nil` | `nil` | 附加在主配置末尾。字符串可含换行，数组每项须为单行。允许制表符，拒绝其他控制字符。 |

### `ports:`

- 单端口可直接写成 `ports: 2222`。
- 会自动去重并按升序输出 `Port <port>` 指令，同时监听 IPv4 与 IPv6。
- 最多允许 **8 个不同端口**（Arch OpenSSH 默认最多允许 16 个监听 socket，每个端口分别占用 IPv4 与 IPv6 两个 socket）。
- 需要变更 SSH 端口时，推荐先同时声明旧端口与新端口（如 `ports: [22, 2222]`），用新端口验证登录无误后再移除旧端口。

### `authentication:` 与 `trusted_user_ca_keys:`

| 认证模式 | 行为说明 |
| --- | --- |
| `:public_key`（默认） | 启用 `AuthorizedKeysFile .ssh/authorized_keys`，关闭密码认证与键盘交互认证，关闭 `AuthorizedKeysCommand`。必须省略 `trusted_user_ca_keys:`，显式传 `nil` 或 `[]` 也会报错。 |
| `:certificate` | 关闭本地公钥文件（`AuthorizedKeysFile none`），将 `trusted_user_ca_keys:` 去重后部署到 `/etc/ssh/dotm-user-ca-keys.pub`（`root:root`, `0644`）并写入 `TrustedUserCAKeys /etc/ssh/dotm-user-ca-keys.pub`。登录用户的证书 principal 必须包含目标登录账号名。 |

`trusted_user_ca_keys:` 中的每条 CA 公钥在构建阶段经过格式检查，优先调用发起端 `ssh-keygen -l -f -` 校验。缺少该工具时，自动改用纯 Ruby 校验，当次构建标记为 `reusable: false`。

- 须为单行 OpenSSH 公钥（不含 `\r`、`\n`、`\x00`），Base64 必须为规范编码，公钥类型须由所用校验器支持。
- 不接受证书。

---

## 受管资源与生成效果

### 生成的 `/etc/ssh/sshd_config`

模块会生成一份独立生效的 `/etc/ssh/sshd_config`（`root:root`, `0644`），保留 Arch Linux 的 PAM 会话与 SFTP 支持，且不依赖外部 drop-in。

**快速示例的 `:public_key` 配置**

```ssh-config
# Managed by dotm (builtin/sshd)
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

**`:certificate` 模式（以 `ports: [22]` 为例）：**

```ssh-config
# Managed by dotm (builtin/sshd)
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

### 服务自启与安全重载

dotm 通过 `validate:` 检查同目录的暂存主配置。目标机已有默认的 Ed25519、RSA 或 ECDSA 主机私钥时，直接执行 `/usr/bin/sshd -t -f`。三者均缺失时，在 `mktemp -d` 创建的目录里生成临时 Ed25519 主机密钥，再通过 `-o HostKey=...` 校验。命令退出时清理临时密钥和目录，`/etc/ssh` 下的主机密钥保持原状。校验失败时保留原文件，本次不创建备份。[落盘前校验参数](../../ruby-api.md#file-validation)

模块同时声明以下自动化行为：
- `systemd.enable "sshd.service"`：确保 `sshd.service` 开机自启并处于运行状态。
- `action "reload-sshd"`：监听 `/etc/ssh/sshd_config`（证书模式下同时监听 `/etc/ssh/dotm-user-ca-keys.pub`）；文件内容变更后执行：
  ```bash
  /bin/sh -ec '/usr/bin/sshd -t && /usr/bin/systemctl reload sshd.service'
  ```
  只有 `sshd -t` 配置语法检查通过后才会重载 `sshd.service`，避免错误配置中断服务。

---

## 常见用法场景

### 1. 安全迁移 SSH 监听端口

远程修改 SSH 端口时，分两步切换可避免失联：

**第一步：同时监听旧端口与新端口**

```ruby
# hosts/build.rb
default_user "alice"

use_module "ssh",
           authorized_keys: File.read("keys/ssh/alice.pub").strip
use_module "sshd", ports: [22, 2222]
```

执行 `dotm apply --host build --sudo` 后，**保持现有 SSH 会话不退出**，另开终端测试新端口连通性：

```bash
ssh -p 2222 build
```

**第二步：更新本地 SSH 连接配置并移除旧端口**

在管理机的 `~/.ssh/config` 中将 `build` 的 `Port` 更新为 `2222`，然后将声明改为 `ports: 2222` 并再次 `dotm apply --host build --sudo`。

### 2. 启用 OpenSSH 用户证书认证

```ruby
# hosts/build.rb
default_user "alice"

use_module "sshd",
           ports: 22,
           authentication: :certificate,
           trusted_user_ca_keys: File.read("keys/ssh/user-ca.pub").strip
```

切换前请务必确认：
1. 你已经使用该 CA 为目标账号签发了有效用户证书，且证书的 `principal` 包含该登录账号名（例如 `alice`）。
2. 保留已有远程会话或主机控制台，应用后用新会话验证证书登录成功，再关闭旧会话。

### 3. 配合登录会话环境变量

如果该主机还使用了 `env` 声明管理环境变量，可以在主机入口顶层声明 `login_env "sshd"`，由于 `sshd` 生成的配置已启用 `UsePAM yes`，SSH 登录会话会自动加载受管环境变量：

```ruby
# hosts/build.rb
default_user "alice"
login_env "sshd"

env "EDITOR", "nvim"
use_module "sshd", ports: [22]
```

同一配置包启用 `sshd` 时，预检会根据即将写入的 `/etc/ssh/sshd_config` 核对有效的 `UsePAM yes`。即使目标机当前为 `UsePAM no`，也可以一次应用 `sshd` 和 `login_env "sshd"`。如果配置包未声明 `/etc/ssh/sshd_config` 的内容，目标机当前有效配置须已启用 `UsePAM yes`。

---

## 迁移、切回与撤回注意事项

- **接管前的检查** 生成的主配置替换完整的 `/etc/ssh/sshd_config`。首次启用前，检查现有 `Include`、`Match` 和 drop-in 中需要迁移的设置。
- **首次覆盖备份**：首次覆盖原有的 `/etc/ssh/sshd_config` 时，dotm 会自动保留 `.bak` 备份（详见 [核心机制与安全保护](../../how-it-works.md)）。
- **关闭了密码登录**：模块固定禁用 `PasswordAuthentication` 与 `KbdInteractiveAuthentication`。应用前请确保目标账号已经部署了可用的公钥（例如搭配 [`ssh`](./ssh.md)）或有效的 CA 证书。
- **切回 `:public_key`**：将 `authentication:` 改回 `:public_key` 并移除 `trusted_user_ca_keys:` 后，服务恢复读取 `~/.ssh/authorized_keys`，原 `/etc/ssh/dotm-user-ca-keys.pub` 会在 `apply` 时按受管文件撤回流程提示确认删除。
- **撤回整个模块**：从主机配置移除 `sshd` 后，`/etc/ssh/sshd_config` 同样会按受管文件撤回流程处理；如需恢复接管前的原配置，请从首次覆盖备份恢复，运行 `sshd -t` 检查无误后再重载 `sshd.service`。
- **关于 `for_user` 块内的调用**：虽然在 `default_user` 下可直接调用 `sshd`，但请勿把它放进显式 `for_user(...) { ... }` 块内（否则构建时会输出 `warning:` 并仍归一化为系统作用域）。

---

## 相关页面

- [内置配置单元总览](../index.md)
- [`ssh`（用户 SSH 配置）](./ssh.md)
- [核心机制与安全保护（首次覆盖备份与撤回）](../../how-it-works.md)
- [安装与部署（SSH 连接配置）](../../usage.md)
- [OpenSSH 内置模块规范](https://github.com/xingjianxu/dotm/blob/master/docs/spec/ssh.md)
