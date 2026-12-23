# `dev/git` {#builtin-dev-git}

为每个目标用户安装 Git，并按需管理全局提交身份、编辑器、初始分支、命令别名和 HTTPS 凭据。

<BuiltinMeta
  kind="Module"
  scope="user"
  call='use_module "dev/git", ...'
  path="builtin/modules/dev/git/module.rb"
  pkg="git"
  pkg-source="official"
  validate="git config --file %s --no-includes --name-only --list"
  targets="~/.gitconfig · ~/.git-credentials"
/>

> [!NOTE]
> 用 `use_module "dev/git"` 启用内置模块。工作区同名模块用 `use_module "@/dev/git"` 引用。

## 快速示例

::: code-group

```ruby [hosts/workstation.rb]
default_user "alice"

use_module "dev/git",
           name: "Alice",
           email: "alice@example.org",
           editor: "nvim",
           default_branch: "main",
           aliases: { st: "status --short" },
           extra_config: ["[fetch]", "  prune = true"]
```

```ini [生成的 ~/.gitconfig]
# Managed by dotm (builtin/dev/git)
[user]
	name = "Alice"
	email = "alice@example.org"

[core]
	editor = "nvim"

[init]
	defaultBranch = "main"

[alias]
	st = "status --short"

[fetch]
  prune = true
```

:::

## 参数参考

<!--@include: ../../../../spec/dev/git.md#params-->

## 受管资源与生效机制

### 受管资源

<!--@include: ../../../../spec/dev/git.md#resources-->

### 校验与生效

<!--@include: ../../../../spec/dev/git.md#validation-->

Git 用户配置的读取顺序见 [Git 配置文档](https://git-scm.com/docs/git-config.html#FILES)。

## 常见场景与协作

### 回收已部署主机上的 Git 身份改动

以受管用户身份更新已声明的邮箱，再回到发起端的工作区预览回写。确认预览后去掉 `--dry-run` 执行回写。通过 SSH 操作 `lab` 时，给 `dotm sync pull` 加上 `--host lab`。

```bash
git config --global user.email alice@work.example.org
dotm sync pull --dry-run '~/.gitconfig'
```

### 在多台主机共享别名

在共用 feature 中声明 `aliases: { st: "status", lg: "log --oneline" }`。某台主机可以再用 `aliases: { st: "status --short", lg: nil }` 调整该用户的别名。

### 按站点部署 HTTPS 凭据

初始化工作区 age 密钥后，在管理机录入 token。此例部署到 `workstation` 的用户 `alice`。

```bash
dotm secret edit secrets/git.example.token.age
```

```ruby
use_module "dev/git",
           credential_helpers: { default: :cache, "git.example.org" => :store },
           credentials: {
             "git.example.org" => { username: "alice", token_secret: "@/secrets/git.example.token.age" }
           }
```

其他站点使用内存缓存，`git.example.org` 使用部署到 Alice 家目录的凭据文件。已有多个条目时，将每个仍需使用的站点及其选定账户迁入声明。

### 按仓库目录选用工作身份

用 `extra_config:` 添加 `[includeIf "gitdir:~/work/"]` 和 `path = ~/.gitconfig-work`，再用独立的文件声明管理工作身份。从工作目录中的仓库运行 `git config --show-origin --get user.email` 核对读取结果。

## 安全边界、迁移与撤回

> [!WARNING]
> 首次应用前检查现有的 `~/.gitconfig`，特别是条件 Include、签名设置和凭据助手。启用凭据文件管理前，也要核对已有的 `~/.git-credentials`。迁入仍需使用的配置和凭据后再应用。

### 备份、撤回与恢复

<!--@include: ../../../../spec/dev/git.md#withdrawal-->

## 相关页面

- [内置配置单元总览](../../index.md)
- [Ruby DSL 中配置单元的作用域和组合](../../../ruby-api.md)
- [配置组合示例](../../../examples.md)
- [Git 模块权威规范](https://github.com/xingjianxu/dotm/blob/master/docs/spec/dev/git.md)

## 实际系统操作与产出文件

该模块（`scope :user`）用于安装 `git` 软件包，并按需为目标账号写入 `~/.gitconfig` 与 HTTPS 凭据文件 `~/.git-credentials`；不传任何可选参数时仅安装包，不创建配置文件。

### 实际配置操作

- **软件包管理**：`package:` 非 `nil`（默认 `"git"`）时声明 `packages "git"`；传入 `package: nil` 时省略。
- **目录与文件写入**：不显式创建目录或符号链接，仅按需以 `0600` 写入以下两个文件。当 `credential_helpers` 使用 `:store` 且同时声明了 `credentials` 时，会自动生成 `helper = store --file ~/.git-credentials`；仅声明 `credentials` 不会自动添加 `credential_helpers`。若 `extra_config` 仅含空行或注释且没有其他配置段，则不会写入 `~/.gitconfig`。
- **服务与系统命令 / 动作**：无服务管理、无环境变量声明、无 `action`。
- **校验动作**：写入 `~/.gitconfig` 前执行 `/usr/bin/git config --file %s --no-includes --name-only --list` 校验语法；`~/.git-credentials` 无 `validate:` 命令。

### 产出文件与目录

| 路径 | 类型与权限 | 生成条件 | 用途与内容来源 |
| --- | --- | --- | --- |
| `~/.gitconfig` | 文件，`0600`（目标用户） | 声明了 `name`/`email`/`editor`/`default_branch`、有效 `aliases`、有效 `credential_helpers`，或 `extra_config` 含非注释指令 | 首行为 `# Managed by dotm (builtin/dev/git)`，依次输出 `[user]`、`[core]`、`[init]`、`[alias]`、`[credential]` 及 `extra_config` 原文 |
| `~/.git-credentials` | 文件，`0600`（目标用户） | 合并后 `credentials` 非空 | 按主机名排序逐行写入 `https://<url-encoded-user>:<secret>@<host>`（无注释头） |

模块自身无其他运行时副作用文件；首次覆盖已有文件时，dotm 会生成 `.bak` 备份（`~/.git-credentials` 使用加密备份）。
