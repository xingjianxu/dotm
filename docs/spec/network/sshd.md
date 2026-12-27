# `network/sshd` 内置模块

## 定位与作用域

`network/sshd` 声明 `scope :system`，每台主机合并为一个系统级实例，负责安装 `openssh` 软件包、管理完整独立的 `/etc/ssh/sshd_config`、可选部署 CA 受信公钥文件、启用并启动 `sshd.service`，并在配置变更后自动校验与重载服务。在已设置 `default_user` 的主机中可直接调用而无需包裹 `for_system`；显式置于 `for_user` 块内时会输出构建告警并仍按系统作用域求值。整机客户端配置由 [`ssh`](ssh.md) 管理，用户密钥由 [账号 DSL](../system-resources.md#account-ssh) 管理。[内置模块解析与合并](../declarations.md#builtin)

```ruby
default_user "alice"

use_module "network/sshd",
  ports: [22, 2222],
  extra_config: "ClientAliveInterval 60"
```

## 参数与逃生舱

<!-- #region params -->

| 参数 | 类型 | 默认值 | 说明 |
| --- | --- | --- | --- |
| `package:` | `String \| nil` | `"openssh"` | 仅接受 `"openssh"` 或 `nil`。传 `nil` 省略包声明，目标机须另行提供 OpenSSH 程序与 `sshd.service`。 |
| `ports:` | `Integer \| Array<Integer>` | 端口表 `:sshd`，默认 `22` | 接受单个端口或非空数组，每项为 `1..65535` 整数。去重并升序输出，最多 **8** 个不同端口，端口表覆写也受此限制。 |
| `authentication:` | `:public_key \| :certificate` | `:public_key` | 认证模式：`:public_key` 读取各账号 `~/.ssh/authorized_keys`；`:certificate` 仅信任受信 CA 签发的用户证书。 |
| `trusted_user_ca_keys:` | `String \| Array<String>` | 省略 | 仅 `authentication: :certificate` 时**必填**；接受单条 OpenSSH CA 公钥或非空公钥数组。 |
| `extra_config:` | `String \| Array<String> \| nil` | `nil` | 受控文本逃生舱。字符串可含换行，数组每项须为单行；允许制表符，拒绝其他控制字符；追加在主配置末尾并参与 `sshd -t -f` 校验。 |

### `ports:` 监听端口约束

- 多个调用方传入的端口按整数集合比较，`2222` 与 `[2222]` 等价。不同集合由主机显式裁决。未传入时才查询并登记端口表默认值。
- 支持单端口简写（如 `ports: 2222`）或数组（如 `ports: [22, 2222]`），自动去重并按升序输出 `Port <port>`，同时监听 IPv4 与 IPv6。
- 最多允许 **8 个不同端口**（Arch OpenSSH 默认最多允许 16 个监听 socket，每个端口分别占用 IPv4 与 IPv6 两个 socket）。

### `authentication:` 与 `trusted_user_ca_keys:`

| 认证模式 | 行为说明 |
| --- | --- |
| `:public_key`（默认） | 启用 `AuthorizedKeysFile .ssh/authorized_keys`，固定关闭 `PasswordAuthentication`、`KbdInteractiveAuthentication` 与 `AuthorizedKeysCommand`。必须省略 `trusted_user_ca_keys:`，显式传 `nil` 或 `[]` 也会在构建期报错。 |
| `:certificate` | 关闭本地公钥文件（`AuthorizedKeysFile none`），将去重后的 `trusted_user_ca_keys:` 写入 `/etc/ssh/dotm-user-ca-keys.pub`（`root:root`、`0644`），并配置 `TrustedUserCAKeys /etc/ssh/dotm-user-ca-keys.pub`。用户证书的 `principal` 必须包含目标登录账号名。 |

- `trusted_user_ca_keys:` 中每条 CA 公钥须为单行 OpenSSH 公钥（禁止 `\r`、`\n`、`\x00`），规范 Base64 编码，不接受证书。

<!-- #endregion params -->

## 受管资源与生效机制

### 受管资源

<!-- #region resources -->

| 资源 | 属主与权限 | 触发条件 | 说明 |
| --- | --- | --- | --- |
| `packages "openssh"` | — | `package:` 非 `nil`（默认 `"openssh"`） | 安装 Arch 官方 `openssh` 软件包。 |
| `/etc/ssh/sshd_config` | 继承目标机属性 | 始终声明 | 原生主配置，关联选定的 `openssh` 包与 `sshd.service`。保留 Arch PAM 与 SFTP 支持。 |
| `/etc/ssh/dotm-user-ca-keys.pub` | `root:root`，`0644` | `authentication: :certificate` | 写入去重后的受信用户 CA 公钥列表（纯公钥行，无注释头）。 |
| `systemd.enable "sshd.service"` | — | 始终声明 | 确保 `sshd.service` 开机自启并处于运行状态。 |
| `action "reload-sshd"` | `root` | 监听主配置（证书模式同时监听 CA 公钥文件） | 文件内容变化后先校验整机配置再重载 `sshd.service`。 |

<!-- #endregion resources -->

### 校验与生效

<!-- #region validation -->

- 省略 `ports:` 时，sshd 使用并占用 `:sshd` 的生效端口。显式传入 `ports:` 时按实际监听集合登记 `:sshd`。若与生效覆写或此前读取的集合不同，发起端报错并指出两处来源。其他名称占用相同端口也会触发冲突。
- 端口表不会解析 `extra_config:` 中的 `Port` 或 `ListenAddress` 指令。在这些指令中添加的监听端口可能绕过整机冲突检查。请优先通过模块的 `ports:` 或主机的 `port :sshd, ...` 指定监听端口。
- **发起端 CA 公钥校验**：`:certificate` 模式下优先调用发起端 `ssh-keygen -l -f -` 校验每条 CA 公钥；缺少该工具时自动降级为 Core DSL 纯 Ruby 校验，并将当次构建标记为 `reusable: false`。
- **目标端落盘前校验（`validate:`）**：dotm 将同目录暂存的主配置传入 `/bin/sh -ec` 包装命令。若目标机已有默认的 Ed25519、RSA 或 ECDSA 主机私钥，直接执行 `/usr/bin/sshd -t -f "$1"`；三者均缺失时，在 `mktemp -d` 创建的临时目录生成临时 Ed25519 主机密钥并通过 `-o HostKey=...` 校验，命令退出时清理临时目录，不改动 `/etc/ssh` 下原有主机密钥。校验失败时原文件保持不变且不创建备份。
- **变更后安全重载（`action "reload-sshd"`）**：监听 `/etc/ssh/sshd_config`（证书模式下同时监听 `/etc/ssh/dotm-user-ca-keys.pub`），内容变更后执行 `/bin/sh -ec '/usr/bin/sshd -t && /usr/bin/systemctl reload sshd.service'`，确保整机语法通过后才重载服务。
- Arch LiveCD 安装时仍通过 `sshd -t` 检查暂存文件，缺少主机密钥时仅供本次校验的临时密钥会被清理。重载动作记为跳过，`sshd.service` 开机加载。

<!-- #endregion validation -->

[落盘前校验](../target.md#writes) · [变更动作](../system-resources.md#actions)

## 安全边界、备份与撤回

<!-- #region withdrawal -->

- **接管前检查与防自锁**：模块接管完整 `/etc/ssh/sshd_config` 并固定禁用密码与键盘交互认证。首次启用前，请检查现有主配置中的 `Include`、`Match` 和 drop-in 以便迁移，并确认目标账号已部署有效公钥或 CA 用户证书。切换端口或认证方式时，务必保留现有 SSH 会话或主机控制台，用新会话验证登录成功后再关闭旧会话。
- **首次覆盖备份**：首次接管已有 `/etc/ssh/sshd_config` 时，dotm 保存原件。
- **撤回与恢复步骤**：
  1. **切回 `:public_key` 模式**：将 `authentication:` 改回 `:public_key` 并移除 `trusted_user_ca_keys:`，应用后服务恢复读取 `~/.ssh/authorized_keys`，原 `/etc/ssh/dotm-user-ca-keys.pub` 进入受管文件删除候选流程。
  2. **撤回整个模块**：从主机配置移除 `sshd` 调用后，`/etc/ssh/sshd_config`（及 CA 公钥文件）按受管文件撤回流程列为删除候选，同时撤回 `reload-sshd` 动作；已有软件包与服务启用状态需按需另行处理。
  3. **恢复接管前主配置**：保留一条管理连接，在交互式应用中恢复原件。核对权限和 SSH 配置，并使用独立连接验证后再退出原连接。
  4. **校验并重载服务**：执行 `/usr/bin/sshd -t` 核对配置无误后运行 `systemctl reload sshd.service`，再以新会话验证远程登录。

<!-- #endregion withdrawal -->

[首次覆盖备份](../target.md#backups) · [受管文件撤回](../target.md#withdrawal) · [SSH 连接配置](../cli.md#ssh-host)
