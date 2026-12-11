# `ssh` {#builtin-ssh}

`ssh` 是面向单个账号的用户级 OpenSSH 配置模块，用来统一管理 Arch 的 `openssh` 软件包、用户出站连接配置（`~/.ssh/config`）、通过 `age` 加密分发的默认私钥，以及账号入站授权公钥（`~/.ssh/authorized_keys`）。

## 模块概览

| 项目 | 说明 |
| --- | --- |
| 单元类型 | 内置 Module |
| 调用方式 | `use_module "ssh", ...` |
| 固有作用域 | `scope :user`（需存在目标用户，例如已声明 `default_user` 或位于 `for_user` 块内；系统上下文调用会报错） |
| 逻辑路径 | `builtin/modules/ssh/module.rb` |
| 软件包 | 默认声明 `packages "openssh"`，可用 `package: nil` 跳过 |
| 受管资源 | 按需管理 `~/.ssh`（`0700`）、`~/.ssh/config`（`0600`）、私钥文件（`0600`）、`~/.ssh/authorized_keys`（`0600`） |

工作区存在同名模块时，可加 `builtin/` 前缀指定内置模块。[调用方式与查找优先级](../index.md#调用方式与查找优先级)

---

## 快速示例

```ruby
# hosts/workstation.rb
default_user "alice"

use_module "ssh",
           identity_file: "~/.ssh/id_ed25519",
           hosts: {
             build: { hostname: "build.example.org", user: "ci", port: 2222 },
             git: { hostname: "git.example.org", user: "git", identity_file: "~/.ssh/id_git" }
           },
           authorized_keys: File.read("keys/ssh/alice.pub").strip,
           extra_config: ["Host *", "  ServerAliveInterval 60"]
```

> [!TIP]
> 如果需要配置整机的 `sshd` 服务端（`/etc/ssh/sshd_config` 与 `sshd.service`），请配合使用 [`sshd`](./sshd.md)。

---

## 参数参考

| 参数 | 类型 | 默认值 | 合并策略 | 说明 |
| --- | --- | --- | --- | --- |
| `package:` | `String \| nil` | `"openssh"` | 标准合并 | 只接受 `"openssh"` 或 `nil`，传 `nil` 省略包声明。 |
| `identity_file:` | `String \| nil` | `nil` | 标准合并 | 未单独指定身份的主机所使用的默认私钥路径，支持绝对路径或 `~/` 路径。 |
| `identity_secret:` | `String \| nil` | `nil` | 标准合并 | 用户级 `age` 敏感项名称；设置后会将密文解密后的原始字节以 `0600` 写入 `identity_file:`。 |
| `hosts:` | `Hash` | `{}` | `merge: :by_key` | 按字面 SSH 别名合并。用同类型、同拼写的键赋值为 `nil` 可取消继承项。 |
| `authorized_keys:` | `String \| Array<String> \| nil` | `nil` | 标准合并 | 接受一条或多条入站公钥。`nil` 不声明授权文件，`[]` 接管并清空。 |
| `extra_config:` | `String \| Array<String> \| nil` | `nil` | 标准合并 | 字符串可含换行，数组每项须为单行。接受制表符，拒绝其他控制字符。生成的匹配块与扩展行之间空一行。 |

### `identity_file:`

- 必须是字面绝对路径（`/` 开头）或以 `~/` 开头的路径。
- 不允许包含 `${` 环境变量替换、控制字符、双引号 `"` 或反斜杠 `\`。
- 允许路径包含空格和 `%`（生成 `~/.ssh/config` 时会自动对 `%` 转义为 `%%` 并加双引号）。
- 设置 `identity_file:` 时，模块会在主机匹配块之后生成默认匹配块并启用 `IdentitiesOnly yes`。已在 `hosts:` 中单独声明 `identity_file:` 的别名会被排除，避免 OpenSSH 累积多个私钥。

### `identity_secret:`

- 指向同一目标用户的 `age` 敏感项（等价于 `file identity_file, content: secret(identity_secret), mode: 0o600`）。
- 启用 `identity_secret:` 时，`identity_file:` **必须同时提供**，且路径必须是 `~/.ssh/` 下的直接子文件（文件名仅含字母、数字、`_`、`.`、`-`，且首字符为字母、数字或 `_`，不能位于子目录）。
- `identity_file:` 不能使用以下 OpenSSH 保留文件名：`authorized_keys`、`authorized_keys2`、`config`、`environment`、`known_hosts`、`known_hosts.old`、`rc`。

### `hosts:`

`hosts:` 使用 `merge: :by_key`，支持来自多个 `feature` 的主机别名自动合并，主机入口可覆盖特定别名。

- **别名（键）** 可写为 Symbol 或 String，按小写解析，须匹配 `[A-Za-z0-9_][A-Za-z0-9_.-]*`。大小写变体与同名 String/Symbol 键视为重复。
- **主机项（值）** 可用 `nil` 取消同键的继承项，其余值须为 Hash。以下子键可用 Symbol 或 String。

| 子键 | 必填 | 类型与约束 | 对应的 OpenSSH 指令 |
| --- | --- | --- | --- |
| `hostname:` | 是 | 匹配 `[A-Za-z0-9:][A-Za-z0-9._:-]*` 的字面值 | `HostName` |
| `user:` | 否 | 合法用户名（首字符字母/数字/`_`，其余可含 `.`、`-`） | `User` |
| `port:` | 否 | 整数 `1..65535` | `Port` |
| `identity_file:` | 否 | 与顶层 `identity_file:` 相同的路径规则 | `IdentityFile` + 自动添加 `IdentitiesOnly yes` |
| `certificate_file:` | 否 | 与顶层 `identity_file:` 相同的路径规则 | `CertificateFile` |

> [!NOTE]
> 证书文件既可通过 `certificate_file:` 显式指定，也可以直接遵循 OpenSSH 默认的 `<IdentityFile>-cert.pub` 命名约定。远程主机密钥校验仍沿用本机 OpenSSH 的 `known_hosts` 策略。

### `authorized_keys:`

`authorized_keys:` 区分三种传入值：

| 传入值 | 行为 |
| --- | --- |
| 省略（`nil`） | 尚未由 dotm 接管时，保留目标机上的 `~/.ssh/authorized_keys` 原状。此前已接管的文件会在下一次 `apply` 时成为受管文件删除候选，进入删除确认流程。 |
| `[]` | 接管 `~/.ssh/authorized_keys` 并写入空文件（权限 `0600`），禁止通过该文件进行公钥登录。 |
| 单条公钥或非空数组 | 接管完整的 `~/.ssh/authorized_keys`（权限 `0600`），按首次出现去重后逐行写入。文件只包含公钥。 |

公钥在发起端构建阶段经过格式检查，优先调用本机 `ssh-keygen -l -f -` 校验。缺少该工具时，自动改用纯 Ruby 校验，当次构建标记为 `reusable: false`。

- 须为单行（禁止 `\r`、`\n`、`\x00`），格式为 `<算法> <Base64 公钥> [可选注释]`。Base64 必须为规范编码，公钥类型须由所用校验器支持。
- 不接受证书。
- 如需在 `authorized_keys` 中使用 `command="..."`、`from="..."` 等授权选项，请改用 Ruby DSL 的 `file "~/.ssh/authorized_keys", ...` 声明直接管理。

---

## 受管资源与生成效果

### 按需接管规则

| 条件 | 声明的资源 |
| --- | --- |
| `package:` 为默认值或显式设为 `"openssh"` | `packages "openssh"` |
| 声明出站配置、私钥或授权公钥文件 | `directory "~/.ssh", mode: 0o700` |
| 声明默认身份、保留至少一个主机别名，或传入至少一行 `extra_config:` | `file "~/.ssh/config", mode: 0o600`（整文件管理） |
| 传了 `identity_secret:` | `file identity_file, content: secret(identity_secret), mode: 0o600` |
| `authorized_keys:` 非 `nil`（含 `[]`） | `file "~/.ssh/authorized_keys", mode: 0o600`（整文件管理） |

> [!NOTE]
> 仅写 `use_module "ssh"` 而不传参数时，只会声明安装 `openssh`，不会创建或修改 `~/.ssh` 目录及任何文件。

### `~/.ssh/config` 生成示例

对于上文快速示例中的配置，`ssh` 会按别名排序生成如下 `~/.ssh/config`：

```ssh-config
# Managed by dotm (builtin/ssh)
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

---

## 常见用法场景

### 1. 用 `age` 加密分发默认私钥

先把目标用户的 age 公钥声明在主机入口中，再用 `dotm secret set` 录入私钥，随后在 `ssh` 中引用该敏感项名称：

```ruby
# hosts/laptop.rb
age_key user: "alice"
default_user "alice"

use_module "ssh",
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

私钥在配置包中始终保持密文。`dotm plan` 在目标端内存中解密并比对内容差异，输出与日志隐藏明文。目标端缺少可用的解密私钥或权限时，预览返回不完整。明文只在 `dotm apply` 写入目标路径（此处为 `~/.ssh/id_deploy`，权限 `0600`）时落盘。详见 [敏感配置与密钥管理](../../secrets.md)。

### 2. 多个 Feature 协作贡献主机别名

由于 `hosts:` 使用 `merge: :by_key`，不同 feature 可以各自补充主机别名，主机入口可覆盖或取消继承的别名。

```ruby
# features/dev.rb
use_module "ssh",
           hosts: {
             git: { hostname: "git.example.org", user: "git" }
           }

# features/ops.rb
use_module "ssh",
           hosts: {
             bastion: { hostname: "bastion.example.org", user: "ops", port: 2222 }
           }

# hosts/workstation.rb
default_user "alice"
use_feature "dev"
use_feature "ops"
use_module "ssh",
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

use_module "ssh",
           authorized_keys: [File.read("keys/ssh/alice.pub").strip]

use_module "sshd", ports: [22, 2222]
```

### 4. 为多个用户分别配置 SSH

在同一个主机入口中，通过 `for_user` 为不同账号分别调用 `ssh`（模块实例按“主机 + 目标用户”隔离）：

```ruby
# hosts/build.rb
default_user "alice"
account "deploy"

use_module "ssh",
           authorized_keys: [File.read("keys/ssh/alice.pub").strip]

for_user "deploy" do
  use_module "ssh",
             authorized_keys: [File.read("keys/ssh/deploy.pub").strip]
end
```

---

## 注意事项与常见报错

- **缺少目标用户**：在未设置 `default_user` 且不在 `for_user` 块内调用 `ssh` 会在构建阶段报错；系统级 SSH 服务请使用 [`sshd`](./sshd.md)。
- **首次覆盖已有配置**：如果目标用户原先已有手工维护的 `~/.ssh/config` 或 `~/.ssh/authorized_keys`，首次接管时会先按 [首次覆盖备份规则](../../how-it-works.md) 生成 `.bak` 备份。

## 撤回与恢复

1. 删除出站别名，或用同键 `nil` 取消继承的别名。要撤回入站公钥，修改 `authorized_keys:` 列表。传 `[]` 可让 dotm 继续管理空授权文件。
2. 要结束文件管理，移除所有出站配置参数以撤回 `~/.ssh/config`，省略或清除 `authorized_keys:` 以撤回授权文件，移除 `identity_secret:` 以撤回受管私钥。仍想使用这把私钥时，可保留 `identity_file:` 和磁盘上的文件。撤回整个模块时也按此流程处理。先预览删除候选，再应用并决定保留或删除。`~/.ssh` 目录会保留。
3. 要恢复接管前的内容，在结束对应文件的管理后，从原目录的实际 `.bak` 或编号备份恢复 `config` 和 `authorized_keys`。用该账号的 age 私钥和 `dotm decrypt <备份> -i <age 私钥路径> -o <新文件>` 恢复加密的私钥备份，再放回原路径。将文件归还目标账号，权限设为 `0600`。
4. 用 `ssh -G <别名>` 核对恢复后的出站配置。撤回正在使用的密钥或授权前，保留现有会话或控制台，并通过新会话确认仍能登录。[备份与撤回规则](../../how-it-works.md)

---

## 相关页面

- [内置配置单元总览](../index.md)
- [`sshd`（系统 OpenSSH 服务端）](./sshd.md)
- [敏感配置与密钥管理](../../secrets.md)
- [OpenSSH 内置模块规范](https://github.com/xingjianxu/dotm/blob/master/docs/spec/ssh.md)
