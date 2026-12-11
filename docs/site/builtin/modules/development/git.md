# `development/git` {#builtin-development-git}

为每个目标用户安装 Git，并按需管理全局提交身份、编辑器、初始分支和命令别名。

<BuiltinMeta
  kind="Module"
  scope="user"
  call='use_module "development/git", ...'
  path="builtin/modules/development/git/module.rb"
  pkg="git"
  pkg-source="official"
  validate="git config --file %s --no-includes --name-only --list"
  targets="~/.gitconfig"
/>

> [!NOTE]
> 用 `use_module "development/git"` 启用内置模块。工作区同名模块用 `use_module "@/development/git"` 引用。

## 快速示例

::: code-group

```ruby [hosts/workstation.rb]
default_user "alice"

use_module "development/git",
           name: "Alice",
           email: "alice@example.org",
           editor: "nvim",
           default_branch: "main",
           aliases: { st: "status --short" },
           extra_config: ["[fetch]", "  prune = true"]
```

```ini [生成的 ~/.gitconfig]
# Managed by dotm (builtin/development/git)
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

<!--@include: ../../../../spec/development/git.md#params-->

## 受管资源与生效机制

### 受管资源

<!--@include: ../../../../spec/development/git.md#resources-->

### 校验与生效

<!--@include: ../../../../spec/development/git.md#validation-->

Git 用户配置的读取顺序见 [Git 配置文档](https://git-scm.com/docs/git-config.html#FILES)。

## 常见场景与协作

### 在多台主机共享别名

在共用 feature 中声明 `aliases: { st: "status", lg: "log --oneline" }`。某台主机可以再用 `aliases: { st: "status --short", lg: nil }` 调整该用户的别名。

### 按仓库目录选用工作身份

用 `extra_config:` 添加 `[includeIf "gitdir:~/work/"]` 和 `path = ~/.gitconfig-work`，再用独立的文件声明管理工作身份。从工作目录中的仓库运行 `git config --show-origin --get user.email` 核对读取结果。

## 安全边界、迁移与撤回

> [!WARNING]
> 首次应用前检查现有的 `~/.gitconfig`，特别是条件 Include、签名设置和凭据助手。迁入仍需使用的配置后再应用。

### 备份、撤回与恢复

<!--@include: ../../../../spec/development/git.md#withdrawal-->

## 相关页面

- [内置配置单元总览](../../index.md)
- [Ruby DSL 中配置单元的作用域和组合](../../../ruby-api.md)
- [配置组合示例](../../../examples.md)
- [Git 模块权威规范](https://github.com/xingjianxu/dotm/blob/master/docs/spec/development/git.md)
