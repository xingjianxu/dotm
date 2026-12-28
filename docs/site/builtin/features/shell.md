# `shell` {#builtin-shell}

为目标用户安装 Fish 和常用命令行工具，在新的 Fish 会话中使用 fzf 快捷键和 zoxide 目录跳转。默认将账户的登录 shell 设为 Fish。

<BuiltinMeta
  kind="Feature"
  scope="user"
  call='use_feature "builtin/shell", ...'
  path="builtin/features/shell/feature.rb"
  pkg="fish、ripgrep、fd、fzf、bat、eza、zoxide"
  pkg-source="official"
  :modules="['shell/fish', 'shell/tools']"
  validate="fish --no-config --no-execute %s"
  targets="~/.config/fish/conf.d/50-dotm.fish · ~/.config/fish/functions/*.fish · ~/.config/fish/completions/*.fish"
/>

## 快速示例

::: code-group

```ruby [hosts/workstation.rb]
default_user "alice"
use_feature "builtin/shell",
  fish: { env: { EDITOR: "nvim" }, greeting: "" }
```

```console [在 alice 的新登录会话中验证]
$ status is-login; and echo $EDITOR
nvim
$ functions --query z; and echo 'zoxide 已加载'
zoxide 已加载
```

:::

## 参数参考

<!--@include: ../../../spec/shell.md#params-->

完整的转发接口见 [Fish 模块参数](../modules/shell/fish.md#参数参考)与[终端附加工具参数](../modules/shell/tools.md#参数参考)。

## 受管资源与生效机制

### 受管资源

<!--@include: ../../../spec/shell.md#resources-->

### 校验与生效

<!--@include: ../../../spec/shell.md#validation-->

[账户与登录 shell](../../ruby-api.md#login-shell) · [Fish 模块](../modules/shell/fish.md)

## 常见场景与协作

### 调整个人命令的搜索顺序

默认情况下，如果 `~/.local/bin` 存在，新的 Fish 会话会优先查找其中的命令。要把 `~/bin` 放在它前面，可按顺序列出两个目录。

```ruby
default_user "alice"
use_feature "builtin/shell", fish: { path_prepend: ["~/bin", "~/.local/bin"] }
```

应用后在新 Fish 会话运行 `printf '%s\n' $PATH` 查看顺序，用 `type -a rg` 检查同名命令。

### 保留当前的登录 shell

```ruby
default_user "alice"
use_feature "builtin/shell", login_shell: nil
```

应用后从已有终端运行 `fish`，即可使用配置好的交互环境。

也可以在主机入口为同一用户声明 `use_module "shell/fish", as_login_shell: false`，覆盖共享 feature 的登录 shell 设置。

### 只选用搜索工具

```ruby
default_user "alice"
use_feature "builtin/shell", package: %w[ripgrep fd fzf]
```

在新的 Fish 会话运行 `rg` 或按 `Ctrl+R`，分别搜索文件内容和输入历史。

### 为一台主机关闭 fzf 快捷键

```ruby
default_user "alice"
use_feature "builtin/shell"
use_module "shell/fish", integrations: { fzf: false }
```

应用后仍可单独运行 `fzf`。如只需改一组快捷键，可在用户的 `config.fish` 中绑定。

## 安全边界、迁移与撤回

> [!WARNING]
> 在远程主机切换登录 shell 前，保留一条可用的管理员会话。应用后用新会话核对登录，尤其是依赖 Bash 语法的 SSH 命令。

如需保留原有命令搜索顺序，在原调用的 `fish:` 中设置 `path_prepend: nil`。如果多个 feature 显式指定了不同的路径，在主机入口用 `use_module "shell/fish", path_prepend: ...` 选定最终值。

关闭 Fish 的前置不会移除从父进程继承的路径。可在新会话中运行 `printf "%s\n" $PATH` 检查实际顺序。

### 迁移系统工具

沿用默认 Shell 包清单的主机可通过 [`system/base`](../modules/system/base.md) 或 [`builtin/base`](./base.md) 安装迁入的系统工具。原来显式选择部分工具时，可按下面的例子拆分声明，保留原来的选择。

```ruby
use_feature "builtin/shell", package: "ripgrep"
packages "bind", "wget"
```

### 备份、撤回与恢复

<!--@include: ../../../spec/shell.md#withdrawal-->

## 相关页面

- [内置配置单元总览](../index.md)
- [Fish 模块](../modules/shell/fish.md)
- [配置组合示例](../../examples.md)
- [Shell feature 权威规范](https://github.com/xingjianxu/dotm/blob/master/docs/spec/shell.md)
