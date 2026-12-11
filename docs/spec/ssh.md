# OpenSSH 内置模块

用户配置（出站连接与账号入站公钥）和整机服务分别使用 `ssh` 和 `sshd`。前者按目标账号解析真实家目录，后者在系统作用域执行。一台主机可以启用任意组合。同一组配置需要复用时，可从 [feature](declarations.md#ruby) 启用所需模块。

```ruby
default_user "alice"

use_module "builtin/ssh",
  identity_file: "~/.ssh/id_ed25519",
  hosts: {
    build: {hostname: "build.example.org", user: "ci", port: 2222},
    git: {hostname: "git.example.org", user: "git", identity_file: "~/.ssh/id_git"}
  },
  authorized_keys: alice_public_key,
  extra_config: ["Host *", "  ServerAliveInterval 60"]

use_module "builtin/sshd", ports: [22, 2222], extra_config: "ClientAliveInterval 60"
```

示例中的 `alice_public_key` 取自允许登录 Alice 账号的 OpenSSH 公钥文件，为单行字符串。`builtin/sshd` 在模块顶层声明了 `scope :system`，在设置了 `default_user` 的主机中可直接调用而无需包裹 `for_system`。

## ssh

模块声明了 `scope :user`，默认安装 Arch 的 `openssh` 包。在系统作用域调用时，缺少目标用户会导致构建报错。

| 参数 | 行为 |
| --- | --- |
| `package:` | 默认为 `"openssh"`，通过 `packages` 声明。仅接受 `"openssh"` 或 `nil`。传 `nil` 时省略包声明。 |
| `identity_file:` | 可选。已有私钥的绝对路径或 `~/` 路径，用于未单独指定身份的主机。声明身份时，同时设置 `IdentitiesOnly yes`。 |
| `identity_secret:` | 可选。指定 [用户级 age 敏感项](secrets.md#secrets)的名称，目标端以 `0600` 把敏感项原始字节写入 `identity_file:`。此时路径必须是 `~/.ssh/` 下的独立密钥文件。 |
| `hosts:` | 默认为 `{}`，按字面别名合并。用相同类型和拼写的键赋值为 `nil` 可取消继承项。其余值须包含 `hostname:`，可另设 `user:`、`port:`（整数 `1..65535`）、`identity_file:` 和 `certificate_file:`。别名按小写解析，大小写变体及同名的 String/Symbol 键视为重复。 |
| `authorized_keys:` | 接受单条 OpenSSH 公钥或公钥数组，按首次出现去重。每条公钥为一行，包含算法、Base64 公钥和可选注释。省略或传 `nil` 时不声明授权文件，传 `[]` 时接管并清空。带授权选项的条目可用 Ruby DSL 的 `file` 声明管理。 |
| `extra_config:` | 接受 `nil`、可含换行的字符串或单行字符串数组。允许制表符及字符串中的换行，拒绝其他控制字符。非空行列表会触发管理 `~/.ssh` 和 `~/.ssh/config`，在生成的匹配块之后空一行追加。 |

生成了默认身份、主机匹配块或扩展配置时，以 `0600` 管理完整的 `~/.ssh/config`，首行为 `# Managed by dotm (builtin/ssh)`。声明私钥、授权文件或出站配置时，以 `0700` 管理 `~/.ssh`。受管私钥和 `~/.ssh/authorized_keys` 的权限为 `0600`，授权文件只写公钥行。

发起端优先通过 `ssh-keygen -l -f -` 校验授权公钥与 `sshd` 的 CA 公钥。缺少 `ssh-keygen` 时自动改用 Core DSL 的纯 Ruby 校验，当次构建标记为 `reusable: false`。工具可用且校验成功时，模块求值保持可复用。

单主机的 `identity_file:` 取代此模块的默认身份。证书文件可用 `certificate_file:` 指定，也可采用 OpenSSH 的 `<IdentityFile>-cert.pub` 命名约定。SSH 仍按本机的主机密钥验证规则校验远程服务器。

例如要部署密钥，在主机入口声明 `age_key user: "alice"`，将 `identity_file:` 设为 `"~/.ssh/id_deploy"`，并设置 `identity_secret: "ssh-deploy"`。用 `dotm secret set --host laptop --user alice ssh-deploy < ~/.ssh/id_deploy` 录入私钥。构建包保存加密内容，预览隐去明文。

### 撤回与恢复

1. 删除单个出站别名，或在主机入口把继承别名的同名键设为 `nil`。撤回单条入站公钥时保留其余公钥。需要保留由 dotm 管理的空授权文件时，传 `authorized_keys: []`。
2. 撤回出站配置时移除默认身份、别名和 `extra_config:`，撤回授权公钥文件时将 `authorized_keys:` 省略或设为 `nil`，撤回受管私钥时移除 `identity_secret:`。仍需使用该路径时可保留 `identity_file:`。预览 `~/.ssh/config`、`~/.ssh/authorized_keys` 和受管私钥的删除候选，再应用并决定保留或删除。撤回整个模块时同样处理，`~/.ssh` 目录保留。
3. 恢复接管前的内容时，先撤回对应文件的最后一条声明并结束管理，再按应用记录找到实际的 `.bak` 或编号备份。将出站配置和授权公钥备份恢复到原路径。受管私钥的加密备份用对应用户的 age 私钥执行 `dotm decrypt <备份> -i <age 私钥路径> -o <新文件>`，再将解密文件恢复到原路径。恢复文件归目标账号，权限为 `0600`。
4. 用 `ssh -G <别名>` 核对恢复后的出站设置。在改变入站公钥或移除正在使用的私钥前，保留独立会话或控制台，从新会话确认仍能登录。

[首次覆盖备份](target.md#backups) · [受管文件撤回](target.md#withdrawal)

## sshd

模块声明了 `scope :system`，默认安装 Arch 的 `openssh`，管理完整的 `/etc/ssh/sshd_config` 并启用和启动 `sshd.service`。首行为 `# Managed by dotm (builtin/sshd)`，文件归 `root:root`，权限为 `0644`。原主配置按首次覆盖规则备份。生成的主配置保留 Arch 的 PAM 会话和 SFTP 支持。迁移时检查现有主配置中的 `Include`、`Match` 以及所引用的 drop-in。

| 参数 | 行为 |
| --- | --- |
| `package:` | 默认为 `"openssh"`，通过 `packages` 声明。仅接受 `"openssh"` 或 `nil`。传 `nil` 时省略包声明，目标机须已有模块所需的 OpenSSH 程序与服务单元。 |
| `ports:` | 一个端口整数或非空数组，取值 `1..65535`，默认 `[22]`。去重后按升序输出，最多八个不同端口，支持 IPv4 与 IPv6 同时监听。 |
| `authentication: :public_key` | 默认模式。从每个账号的 `~/.ssh/authorized_keys` 读取授权，关闭密码和键盘交互认证。必须省略 `trusted_user_ca_keys:`，显式传 `nil` 或 `[]` 也会报错。 |
| `authentication: :certificate` | 只接受受信 CA 签发的 OpenSSH 用户证书。必须传入 `trusted_user_ca_keys:`，接受一条 CA 公钥或非空公钥数组。模块关闭本地授权公钥文件和命令查询，并将去重后的公钥行写入 `/etc/ssh/dotm-user-ca-keys.pub`（`root:root`、`0644`）。证书的 principal 必须包含登录账号名。 |
| `extra_config:` | 与 `ssh` 的文本参数使用相同格式和控制字符规则，追加在生成的主配置末尾。 |

dotm 通过 `validate:` 将同目录暂存的主配置传给 `/bin/sh -ec` 包装命令。只要存在一个默认的 Ed25519、RSA 或 ECDSA 主机私钥，包装命令就直接执行 `/usr/bin/sshd -t -f "$1"`。三者均缺失时，用 `mktemp -d` 创建临时目录，在其中生成 Ed25519 主机密钥，并通过 `-o HostKey=...` 校验。校验命令退出时清理临时目录，`/etc/ssh` 下的主机密钥保持原状。通过后才备份并替换原文件。

主配置内容变化时触发 `action "reload-sshd"`，证书模式下 CA 公钥文件内容变化也触发该动作。动作在应用后执行 `sshd -t`，通过后才重载服务。重载动作和首次覆盖备份遵循 [变更动作](system.md#actions)与 [目标端备份](target.md#backups)规则。切换远程端口或认证方式时，保留现有会话或主机控制台，用新会话验证目标设置，再更新发起端的 [SSH 连接配置](cli.md#ssh-host)。

切回 `:public_key` 后服务重新读取账号的 `authorized_keys`，原 CA 文件按 [受管文件撤回](target.md#withdrawal)处理。撤回整个 `sshd` 模块时，按同一规则处理主配置的删除候选。需要恢复首次覆盖前的配置时，从备份恢复并在校验后重载服务。
