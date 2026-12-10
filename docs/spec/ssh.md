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
  authorized_keys: [alice_public_key]

use_module "builtin/sshd", ports: [22, 2222]
```

示例中的 `alice_public_key` 取自允许登录 Alice 账号的 OpenSSH 公钥文件，为单行字符串。`builtin/sshd` 在模块顶层声明了 `scope :system`，在设置了 `default_user` 的主机中可直接调用而无需包裹 `for_system`。

## ssh

模块声明了 `scope :user`，总是声明安装 Arch 的 `openssh` 包。声明默认身份、主机别名或入站公钥时，以 `0700` 管理目标用户的 `~/.ssh`。声明默认身份或主机时，以 `0600` 管理完整的 `~/.ssh/config`；传入 `authorized_keys:` 时，以 `0600` 管理完整的 `~/.ssh/authorized_keys`。在系统作用域调用会因缺少目标用户而在构建阶段报错（系统 SSH 服务请使用 `builtin/sshd`）。

| 参数 | 行为 |
| --- | --- |
| `identity_file:` | 可选。已有私钥的绝对路径或 `~/` 路径，用于未单独指定身份的主机。声明身份时，同时设置 `IdentitiesOnly yes`。 |
| `identity_secret:` | 可选。指定 [用户级 age 敏感项](secrets.md#secrets)的名称，目标端以 `0600` 把敏感项原始字节写入 `identity_file:`。此时路径必须是 `~/.ssh/` 下的独立密钥文件。 |
| `hosts:` | 可选。以字面别名为键的映射，按别名合并。每个值必须包含 `hostname:`，可另设 `user:`、`port:`（整数 `1..65535`）、`identity_file:` 和 `certificate_file:`。别名按小写解析，大小写变体视为重复。 |
| `authorized_keys:` | 可选。单行 OpenSSH 公钥数组，格式为算法、Base64 公钥和可选注释。省略时不管理 `~/.ssh/authorized_keys`；传入 `[]` 会接管并清空文件。发起端通过本机的 `ssh-keygen` 校验公钥格式，相同的行保留一次。带授权选项的条目可用 Ruby DSL 的 `file` 声明管理。 |

单主机的 `identity_file:` 取代此模块的默认身份。证书文件可用 `certificate_file:` 指定，也可采用 OpenSSH 的 `<IdentityFile>-cert.pub` 命名约定。SSH 仍按本机的主机密钥验证规则校验远程服务器。

例如要部署密钥，在主机入口声明 `age_key user: "alice"`，将 `identity_file:` 设为 `"~/.ssh/id_deploy"`，并设置 `identity_secret: "ssh-deploy"`。用 `dotm secret set --host laptop --user alice ssh-deploy < ~/.ssh/id_deploy` 录入私钥。构建包保存加密内容，预览隐去明文。

## sshd

模块声明了 `scope :system`，安装 Arch 的 `openssh`，管理完整的 `/etc/ssh/sshd_config` 并启用和启动 `sshd.service`。原主配置按首次覆盖规则备份。生成的主配置独立生效并保留 Arch 的 PAM 会话和 SFTP 支持。迁移时检查现有主配置中的 `Include`、`Match` 以及所引用的 drop-in。

| 参数 | 行为 |
| --- | --- |
| `ports:` | 非空端口数组，取值 `1..65535`，默认 `[22]`。最多八个不同端口，支持 IPv4 与 IPv6 同时监听。声明多个端口可用于迁移。 |
| `authentication: :public_key` | 默认模式。从每个账号的 `~/.ssh/authorized_keys` 读取授权，关闭密码和键盘交互认证。 |
| `authentication: :certificate` | 只接受受信 CA 签发的 OpenSSH 用户证书。必须设置 `trusted_user_ca_keys:`，其值为非空的 CA 公钥行数组。模块关闭本地授权公钥文件和命令查询，并把 CA 公钥部署到 `/etc/ssh/dotm-user-ca-keys.pub`。证书的 principal 必须包含登录账号名。 |

配置文件或 CA 公钥内容变化时，模块先执行 `sshd -t`，通过后才重载服务。重载动作和首次覆盖备份遵循 [变更动作](system.md#actions)与 [目标端备份](target.md#backups)规则。切换远程端口或认证方式时，保留现有会话或主机控制台，用新会话验证目标设置；随后更新发起端的 [SSH 连接配置](cli.md#ssh-host)。

切回 `:public_key` 后服务重新读取账号的 `authorized_keys`，原 CA 文件按 [受管文件撤回](target.md#withdrawal)处理。撤回整个 `sshd` 模块时，按同一规则处理主配置的删除候选。需要恢复首次覆盖前的配置时，从备份恢复并在校验后重载服务。
