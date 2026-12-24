# `network/ssh` 内置模块

## 定位与作用域

`network/ssh` 声明 `scope :system`，按主机合并，管理 Arch 的 `openssh` 软件包与整机客户端配置。账号私钥与授权公钥通过 [用户 DSL](../system-resources.md#account-ssh) 部署，SSH 服务端由 [`network/sshd`](sshd.md) 管理。

```ruby
use_module "network/ssh",
  hosts: { build: { hostname: "build.example.org", user: "ci", port: 2222 } },
  extra_config: ["Host *", "  ServerAliveInterval 60"]
```

## 参数与逃生舱

<!-- #region params -->

| 参数 | 类型 | 默认值 | 说明 |
| --- | --- | --- | --- |
| `package:` | `String \| nil` | `"openssh"` | 安装 Arch 官方包。传 `nil` 省略包声明，目标机须提供 `/usr/bin/ssh` 和系统客户端配置入口。 |
| `hosts:` | `Hash` | `{}` | **by_key**。各 feature 可补充整机别名，主机入口用同类型同拼写的键覆盖或设为 `nil` 取消。 |
| `extra_config:` | `String \| Array<String> \| nil` | `nil` | 文本或单行数组。在别名后从全局匹配块追加。允许 `Host`，拒绝 `Include`、`Match`、`IgnoreUnknown` 和非字面指令名。 |

### 主机别名

别名须匹配 `[A-Za-z0-9_][A-Za-z0-9_.-]*`。按小写解析，大小写变体与同名 String/Symbol 键视为冲突。

| 参数 | 类型 | 默认值 | 说明 |
| --- | --- | --- | --- |
| `hostname:` | `String` | **必填** | 字面主机名或 IP，生成 `HostName`。 |
| `user:` | `String` | 省略 | 远程登录账号，生成 `User`。 |
| `port:` | `Integer` | 省略 | `1..65535`，生成 `Port`。 |
| `identity_file:` | `String` | 省略 | 生成 `IdentityFile` 和 `IdentitiesOnly yes`。 |
| `certificate_file:` | `String` | 省略 | 生成 `CertificateFile`。 |

别名的文件路径支持绝对路径及 `~/`。拒绝环境变量替换、控制字符、双引号和反斜杠，并对字面百分号转义。使用 `~/` 时，OpenSSH 按执行客户端的账号解析路径。

<!-- #endregion params -->

## 受管资源与生效机制

### 受管资源

<!-- #region resources -->

| 资源 | 属主与权限 | 触发条件 | 说明 |
| --- | --- | --- | --- |
| `packages "openssh"` | 由 pacman 管理 | `package:` 非 `nil` | 安装官方 OpenSSH 包。 |
| `/etc/ssh/ssh_config.d` | `root:root`，`0755` | 有别名或附加配置 | Arch 系统客户端配置的原生片段目录。 |
| `/etc/ssh/ssh_config.d/50-dotm.conf` | `root:root`，`0644` | 有别名或附加配置 | 生成的整机客户端配置，按小写别名排序并以 `Match originalhost` 匹配。 |

<!-- #endregion resources -->

### 校验与生效

<!-- #region validation -->

- 构建时校验别名、路径及扩展文本。发布前以 `ssh -G -o CanonicalizeHostname=no -F <暂存文件> dotm-check.invalid` 检查配置，失败保留原文件。
- Arch 官方包的 `/etc/ssh/ssh_config` 加载该目录下的 `*.conf`。已有自定义主配置时，检查其中的 `Include` 和顺序。OpenSSH 在每次启动客户端时读取配置，用户可按 OpenSSH 自身规则覆盖系统默认值。
- 用普通的 `ssh -G <别名>` 确认可见的主机名、端口、登录用户及身份路径。

<!-- #endregion validation -->

## 安全边界、备份与撤回

<!-- #region withdrawal -->

1. 用同键 `nil` 撤回继承别名，或删除相应附加配置。
2. 移除最后一项配置或模块调用后，先用 `plan` 检查片段的删除候选，再在 `apply` 时确认。目录保留。
3. 初次覆盖同路径现有文件时，dotm 留存同目录备份。结束管理后可从实际报告的备份恢复。
4. 变更管理连接使用的别名后，保留原会话，用 `ssh -G` 检查并通过新会话确认连接。

<!-- #endregion withdrawal -->

升级时将原模块的 `identity_secret:`、`identity_file:` 和授权公钥参数移至账号声明。保留原私钥路径可避免生成文件删除候选。原来作用于单个账号的 SSH 别名可通过普通 `file` 管理原路径。需要整机共享的别名可提交给系统模块，并在撤回旧的 `~/.ssh/config` 前验证新入口。
