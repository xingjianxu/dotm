# `builtin/ssh`

`builtin/ssh` 是面向单个账号的用户级 OpenSSH 配置模块，用来统一管理 Arch 的 `openssh` 软件包、用户出站连接配置（`~/.ssh/config`）、通过 `age` 加密分发的默认私钥，以及账号入站授权公钥（`~/.ssh/authorized_keys`）。

## 模块概览

| 项目 | 说明 |
| --- | --- |
| 单元类型 | 内置 Module |
| 调用方式 | `use_module "builtin/ssh", ...`（本地无同名 `modules/ssh` 时也可简写为 `use_module "ssh", ...`） |
| 固有作用域 | `scope :user`（需存在目标用户，例如已声明 `default_user` 或位于 `for_user` 块内；系统上下文调用会报错） |
| 逻辑路径 | `builtin/modules/ssh/module.rb` |
| 软件包 | 总是声明 `packages "openssh"` |
| 受管资源 | 按需管理 `~/.ssh`（`0700`）、`~/.ssh/config`（`0600`）、私钥文件（`0600`）、`~/.ssh/authorized_keys`（`0600`） |

---

## 快速示例

```ruby
# hosts/workstation.rb
default_user "alice"

use_module "builtin/ssh",
           identity_file: "~/.ssh/id_ed25519",
           hosts: {
             build: { hostname: "build.example.org", user: "ci", port: 2222 },
             git: { hostname: "git.example.org", user: "git", identity_file: "~/.ssh/id_git" }
           },
           authorized_keys: [
             File.read("keys/ssh/alice.pub").strip
           ]
```

> [!TIP]
> 如果需要配置整机的 `sshd` 服务端（`/etc/ssh/sshd_config` 与 `sshd.service`），请配合使用 [`builtin/sshd`](./sshd.md)。

---

## 参数参考

| 参数 | 类型 | 默认值 | 合并策略 | 说明 |
| --- | --- | --- | --- | --- |
| `identity_file:` | `String \| nil` | `nil` | 标准合并 | 未单独指定身份的主机所使用的默认私钥路径，支持绝对路径或 `~/` 路径。 |
| `identity_secret:` | `String \| nil` | `nil` | 标准合并 | 用户级 `age` 敏感项名称；设置后会将密文解密后的原始字节以 `0600` 写入 `identity_file:`。 |
| `hosts:` | `Hash` | `{}` | `merge: :by_key` | 以字面 SSH 别名为键的主机配置映射，多个调用方会按别名自动合并。 |
| `authorized_keys:` | `Array<String> \| nil` | `nil` | 标准合并 | 目标用户的入站 OpenSSH 公钥行数组。省略时不管理 `~/.ssh/authorized_keys`；传 `[]` 会接管并清空文件。 |

### `identity_file:`

- 必须是字面绝对路径（`/` 开头）或以 `~/` 开头的路径。
- 不允许包含 `${` 环境变量替换、控制字符、双引号 `"` 或反斜杠 `\`。
- 允许路径包含空格和 `%`（生成 `~/.ssh/config` 时会自动对 `%` 转义为 `%%` 并加双引号）。
- 设置 `identity_file:` 时，模块会自动在配置末尾追加默认匹配块，并启用 `IdentitiesOnly yes`；对已在 `hosts:` 中单独声明 `identity_file:` 的别名会自动排除，避免 OpenSSH 累积多个私钥。

### `identity_secret:`

- 指向同一目标用户的 `age` 敏感项（等价于 `file identity_file, content: secret(identity_secret), mode: 0o600`）。
- 启用 `identity_secret:` 时，`identity_file:` **必须同时提供**，且路径必须是 `~/.ssh/` 下的直接子文件（文件名仅含字母、数字、`_`、`.`、`-`，且首字符为字母、数字或 `_`，不能位于子目录）。
- `identity_file:` 不能使用以下 OpenSSH 保留文件名：`authorized_keys`、`authorized_keys2`、`config`、`environment`、`known_hosts`、`known_hosts.old`、`rc`。

### `hosts:`

`hosts:` 使用 `merge: :by_key`，支持来自多个 `feature` 的主机别名自动合并，主机入口可覆盖特定别名。

- **别名（键）**：可写为 Symbol 或 String，按小写解析，须匹配 `[A-Za-z0-9_][A-Za-z0-9_.-]*`；大小写变体（如 `"Git"` 与 `"git"`）视为重复并报错。
- **主机项（值）**：必须为 Hash，仅接受以下键（Symbol 或 String 均可）：

| 子键 | 必填 | 类型与约束 | 对应的 OpenSSH 指令 |
| --- | --- | --- | --- |
| `hostname:` | 是 | 单值主机名或 IP（不含空白字符） | `HostName` |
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
| 省略（`nil`） | **不接管** `~/.ssh/authorized_keys`，保留目标机原状。 |
| `[]` | 接管 `~/.ssh/authorized_keys` 并写入空文件（权限 `0600`），禁止通过该文件进行公钥登录。 |
| 非空数组 | 接管完整的 `~/.ssh/authorized_keys`（权限 `0600`），按出现顺序去重后逐行写入。 |

每条公钥在发起端构建阶段都会经过格式检查并调用本机 `ssh-keygen -l -f -` 校验：
- 须为单行（禁止 `\r`、`\n`、`\x00`），格式为 `<算法> <Base64 公钥> [可选注释]`（算法以 `ssh-`、`ecdsa-` 或 `sk-` 开头）。
- 不接受证书格式（`*-cert-v01@openssh.com`）。
- 如需在 `authorized_keys` 中使用 `command="..."`、`from="..."` 等授权选项，请改用 Ruby DSL 的 `file "~/.ssh/authorized_keys", ...` 声明直接管理。

---

## 受管资源与生成效果

### 按需接管规则

| 条件 | 声明的资源 |
| --- | --- |
| 始终（即使不传任何参数） | `packages "openssh"` |
| 传了 `identity_file:`、`identity_secret:`、非空 `hosts:` 或非 `nil` 的 `authorized_keys:` 中任意一项 | `directory "~/.ssh", mode: 0o700` |
| 传了 `identity_file:` 或非空 `hosts:` | `file "~/.ssh/config", mode: 0o600`（整文件管理） |
| 传了 `identity_secret:` | `file identity_file, content: secret(identity_secret), mode: 0o600` |
| 传了 `authorized_keys:`（含 `[]`） | `file "~/.ssh/authorized_keys", mode: 0o600`（整文件管理） |

> [!NOTE]
> 仅写 `use_module "builtin/ssh"` 而不传参数时，只会声明安装 `openssh`，不会创建或修改 `~/.ssh` 目录及任何文件。

### `~/.ssh/config` 生成示例

对于上文快速示例中的配置，`builtin/ssh` 会按别名排序生成如下 `~/.ssh/config`：

```ssh-config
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
```

---

## 常见用法场景

### 1. 用 `age` 加密分发默认私钥

先把目标用户的 age 公钥声明在主机入口中，再用 `dotm secret set` 录入私钥，随后在 `builtin/ssh` 中引用该敏感项名称：

```ruby
# hosts/laptop.rb
age_key user: "alice"
default_user "alice"

use_module "builtin/ssh",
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

私钥在配置包中保持密文，`dotm plan` 会隐去明文内容，仅在目标机写入 `~/.ssh/id_deploy`（`0600`）时解密。详见 [敏感配置与密钥管理](../../secrets.md)。

### 2. 多个 Feature 协作贡献主机别名

由于 `hosts:` 使用 `merge: :by_key`，不同 feature 可以各自补充自己需要的主机别名，主机入口还能按需覆盖其中一个别名的配置：

```ruby
# features/dev.rb
use_module "builtin/ssh",
           hosts: {
             git: { hostname: "git.example.org", user: "git" }
           }

# features/ops.rb
use_module "builtin/ssh",
           hosts: {
             bastion: { hostname: "bastion.example.org", user: "ops", port: 2222 }
           }

# hosts/workstation.rb
default_user "alice"
use_feature "dev"
use_feature "ops"
use_module "builtin/ssh",
           identity_file: "~/.ssh/id_ed25519",
           hosts: {
             bastion: { hostname: "bastion-eu.example.org", user: "ops", port: 2222 }
           }
```

### 3. 仅为服务器账号配置入站公钥

不需要出站 `~/.ssh/config` 时，可以只传 `authorized_keys:`，配合 [`builtin/sshd`](./sshd.md) 使用：

```ruby
# hosts/build.rb
default_user "alice"

use_module "builtin/ssh",
           authorized_keys: [File.read("keys/ssh/alice.pub").strip]

use_module "builtin/sshd", ports: [22, 2222]
```

### 4. 为多个用户分别配置 SSH

在同一个主机入口中，通过 `for_user` 为不同账号分别调用 `builtin/ssh`（模块实例按“主机 + 目标用户”隔离）：

```ruby
# hosts/build.rb
default_user "alice"
account "deploy"

use_module "builtin/ssh",
           authorized_keys: [File.read("keys/ssh/alice.pub").strip]

for_user "deploy" do
  use_module "builtin/ssh",
             authorized_keys: [File.read("keys/ssh/deploy.pub").strip]
end
```

---

## 注意事项与常见报错

- **缺少目标用户**：在未设置 `default_user` 且不在 `for_user` 块内调用 `builtin/ssh` 会在构建阶段报错；系统级 SSH 服务请使用 [`builtin/sshd`](./sshd.md)。
- **首次覆盖已有配置**：如果目标用户原先已有手工维护的 `~/.ssh/config` 或 `~/.ssh/authorized_keys`，首次接管时会先按 [首次覆盖备份规则](../../how-it-works.md) 生成 `.bak` 备份。
- **发起端需要 `ssh-keygen`**：传入非空 `authorized_keys:` 时，发起端在构建阶段会调用 `ssh-keygen` 校验公钥，请确保管理机已安装 OpenSSH 客户端工具。
- **撤回受管文件**：将 `authorized_keys:` 从声明中移除，或不再启用 `builtin/ssh` 后，此前由 dotm 托管的文件会在下一次 `apply` 时按 [受管文件撤回规则](../../how-it-works.md) 进入删除确认流程。

---

## 相关页面

- [内置配置单元总览](../index.md)
- [`builtin/sshd`（系统 OpenSSH 服务端）](./sshd.md)
- [敏感配置与密钥管理](../../secrets.md)
- [OpenSSH 内置模块规范](https://github.com/xingjianxu/dotm/blob/master/docs/spec/ssh.md)
