# `network/ssh` 内置模块

## 定位与作用域

`network/ssh` 声明 `scope :user`，按「主机 + 目标用户」隔离并合并为单个用户级实例，负责管理目标用户的 `openssh` 软件包、出站配置（`~/.ssh/config`）、通过 `age` 加密分发的默认私钥以及入站授权公钥（`~/.ssh/authorized_keys`）。在未设置 `default_user` 且不在 `for_user` 块内的系统作用域调用时，构建阶段报错。整机 SSH 服务端由 [`sshd`](sshd.md) 管理。[内置模块解析与合并](../declarations.md#builtin) · [age 敏感配置](../secrets.md#secrets)

```ruby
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

## 参数与逃生舱

<!-- #region params -->

| 参数 | 类型 | 默认值 | 说明 |
| --- | --- | --- | --- |
| `package:` | `String \| nil` | `"openssh"` | 仅接受 `"openssh"` 或 `nil`。默认通过 `packages` 声明安装；传 `nil` 省略包声明。 |
| `identity_file:` | `String \| nil` | `nil` | 未单独指定身份的主机所使用的默认私钥路径，须为绝对路径或 `~/` 路径。 |
| `identity_secret:` | `String \| nil` | `nil` | 目标用户的私钥密文路径，支持相对 `.age` 路径或 `@/` 工作区路径。设置后将解密后的原始字节以 `0600` 写入 `identity_file:`。 |
| `hosts:` | `Hash` | `{}` | **`by_key`** 按字面 SSH 别名合并。主机可用同类型、同拼写的键赋值为 `nil` 取消继承项。 |
| `authorized_keys:` | `String \| Array<String> \| nil` | `nil` | 入站授权公钥，接受单条公钥、非空数组或用于接管并清空的 `[]`。 |
| `authorized_keys_files:` | `String \| Array<String> \| nil` | `nil` | 单个公钥路径或非空路径数组，相对于发起端的工作区根目录。每个 UTF-8 文件存放一条 OpenSSH 公钥。 |
| `extra_config:` | `String \| Array<String> \| nil` | `nil` | 受控文本逃生舱。字符串可含换行，数组每项须为单行；允许制表符，拒绝其他控制字符。非空时在生成块后空一行追加。 |

### `identity_file:` 与 `identity_secret:`

- `identity_file:` 须为字面绝对路径（`/` 开头）或以 `~/` 开头的路径，禁止 `${` 环境变量替换、控制字符、双引号 `"` 与反斜杠 `\`；允许空格与 `%`（写入 `~/.ssh/config` 时自动将 `%` 转义为 `%%` 并加双引号）。
- 设置 `identity_file:` 后，模块会在所有主机匹配块之后生成默认匹配块 `Match originalhost *[,!<alias>...]` 并启用 `IdentitiesOnly yes`，自动排除已在 `hosts:` 中单独声明 `identity_file:` 的别名，避免 OpenSSH 累积多个私钥。
- 启用 `identity_secret:` 时，**必须同时提供 `identity_file:`**，且路径必须是 `~/.ssh/` 下的直接子文件（文件名匹配 `[A-Za-z0-9_][A-Za-z0-9_.-]*`，不能位于子目录）。
- `identity_file:` 与 `identity_secret:` 联用时禁止使用以下 OpenSSH 保留文件名：`authorized_keys`、`authorized_keys2`、`config`、`environment`、`known_hosts`、`known_hosts.old`、`rc`。

### `hosts:` 主机别名映射

别名（键）可写为 Symbol 或 String，按小写解析，须匹配 `[A-Za-z0-9_][A-Za-z0-9_.-]*`；大小写变体及同名 String/Symbol 键视为重复并报错。每个有效条目为 Hash（子键可用 Symbol 或 String）：

| 子键 | 类型 | 默认值 | 说明 |
| --- | --- | --- | --- |
| `hostname:` | `String` | **必填** | 匹配 `[A-Za-z0-9:][A-Za-z0-9._:-]*` 的字面主机名或 IP，生成 `HostName`。 |
| `user:` | `String` | 省略 | 合法用户名（`[A-Za-z0-9_][A-Za-z0-9_.-]*`），生成 `User`。 |
| `port:` | `Integer` | 省略 | 整数 `1..65535`，生成 `Port`。 |
| `identity_file:` | `String` | 省略 | 遵循顶层 `identity_file:` 路径规则，生成 `IdentityFile` 并自动附加 `IdentitiesOnly yes`。 |
| `certificate_file:` | `String` | 省略 | 遵循顶层 `identity_file:` 路径规则，生成 `CertificateFile`；也可沿用 OpenSSH 默认的 `<IdentityFile>-cert.pub` 约定。 |

### 入站授权公钥

| 传入值 | 行为 |
| --- | --- |
| 两个参数都省略或为 `nil` | 尚未由 dotm 接管时保留目标机原状。此前已接管的文件在下次 `apply` 时进入受管文件删除候选确认流程。 |
| `authorized_keys: []` | 接管 `~/.ssh/authorized_keys`（`0600`）并写入空文件，禁止通过该文件进行公钥登录。 |
| 从任一参数提供一个或多个公钥 | 接管完整 `~/.ssh/authorized_keys`（`0600`），按首次出现去重后逐行写入纯公钥行（不加注释头）。 |

- 汇总主机与各 feature 的声明后，如果两个参数都有非 `nil` 值，构建报错。主机切换来源时可把继承的参数设为 `nil`，并给另一参数传值。
- 文件内容读取后去除首尾空白。绝对路径、工作区之外的路径、解析到工作区之外的符号链接及非普通文件均在构建时报错。
- 每条公钥须为单行（禁止 `\r`、`\n`、`\x00`），格式为 `<算法> <规范 Base64 公钥> [可选注释]`，不接受证书。
- 如需在 `authorized_keys` 中配置 `command="..."`、`from="..."` 等授权选项，请改用 Ruby DSL 的 `file "~/.ssh/authorized_keys", ...` 直接声明。

<!-- #endregion params -->

## 受管资源与生效机制

### 受管资源

<!-- #region resources -->

| 资源 | 属主与权限 | 触发条件 | 说明 |
| --- | --- | --- | --- |
| `packages "openssh"` | — | `package:` 非 `nil`（默认 `"openssh"`） | 安装 Arch 官方 `openssh` 软件包。 |
| `~/.ssh` | 目标用户，`0700` | 声明出站配置、私钥或授权公钥任一项 | 按需创建并维护用户 SSH 目录权限。 |
| `~/.ssh/config` | 目标用户，`0600` | 声明默认身份、保留至少一个有效别名或非空 `extra_config:` | 整文件管理，首行为 `# Managed by dotm (builtin/network/ssh)`。 |
| `identity_file` 指定路径 | 目标用户，`0600` | 传入 `identity_secret:` | 以 `secret(identity_secret)` 原始字节写入受管私钥。 |
| `~/.ssh/authorized_keys` | 目标用户，`0600` | `authorized_keys:` 或 `authorized_keys_files:` 非 `nil` | 整文件管理，仅写入去重后的公钥行。 |

仅调用 `use_module "network/ssh"` 而不传任何文件相关参数时，仅声明安装 `openssh`，不会创建或修改 `~/.ssh` 及任何文件。

<!-- #endregion resources -->

### 校验与生效

<!-- #region validation -->

- **发起端公钥校验与优雅降级**。公钥文件内容参与构建指纹，改动后重新构建。构建期优先调用发起端 `ssh-keygen -l -f -` 校验每条公钥。缺少 `ssh-keygen` 时，自动降级为 Core DSL 的纯 Ruby 校验，并将当次构建标记为 `reusable: false`，避免缓存降级结果。工具可用且校验通过时保持 `reusable: true`。
- **确定性输出**：`hosts:` 按小写别名升序生成 `Match originalhost <alias>` 块，路径自动转义 `%` 并加双引号；远程主机密钥校验沿用目标机 OpenSSH 的 `known_hosts` 策略。
- **敏感凭据保护**：`identity_secret:` 引用的私钥在配置包中始终以 `age` 密文保存，`plan` 在目标端内存中解密比对并隐藏明文，仅在 `apply` 时以 `0600` 落盘。

<!-- #endregion validation -->

## 安全边界、备份与撤回

<!-- #region withdrawal -->

- **首次覆盖备份**：首次接管已有 `~/.ssh/config` 或 `~/.ssh/authorized_keys` 时，dotm 在原目录留存 `.bak`（或顺延编号）备份；首次覆盖受管私钥路径时，原文件使用目标用户的 `age` 公钥加密备份。
- **撤回与恢复步骤**：
  1. **单项撤回**。删除单个出站别名，或在主机入口将继承别名的同名键设为 `nil`。从已使用的列表中移除公钥或路径。要保留由 dotm 管理的空授权文件，传入 `authorized_keys: []` 并清除原路径参数。
  2. **结束文件或整模块管理**。移除所有出站配置参数以撤回 `~/.ssh/config`，省略公钥的两个参数或将它们设为 `nil` 以撤回 `~/.ssh/authorized_keys`，移除 `identity_secret:` 以撤回受管私钥（仍需沿用磁盘文件时可保留 `identity_file:`）。先通过 `plan` 确认删除候选，再在 `apply` 时决定保留或删除。会保留 `~/.ssh` 目录。
  3. **恢复接管前内容**：结束对应文件管理后，从原目录实际 `.bak` 或编号备份恢复 `config` 与 `authorized_keys`；受管私钥的加密备份用仓库对应的 age 私钥执行 `dotm secret decrypt <备份> -i <age 私钥路径> -o <新文件>` 解密后放回原路径，归属目标账号并将权限设为 `0600`。
  4. **实机核验与防自锁**：用 `ssh -G <别名>` 核对出站配置；变更或撤回正在使用的密钥与授权前，务必保留现有会话或控制台，并通过新会话确认仍可正常登录。

<!-- #endregion withdrawal -->

[首次覆盖备份](../target.md#backups) · [受管文件撤回](../target.md#withdrawal) · [敏感项授权](../secrets.md#secrets)
