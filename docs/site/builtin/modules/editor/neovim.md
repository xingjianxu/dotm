# `editor/neovim` {#builtin-editor-neovim}

为 Arch 主机安装 Neovim，并默认提供系统级 `vi` 和 `vim` 命令。交互式终端和脚本都可以通过 `PATH` 调用。

<BuiltinMeta
  kind="Module"
  scope="system"
  call='use_module "editor/neovim"'
  path="builtin/modules/editor/neovim/module.rb"
  pkg="neovim"
  pkg-source="official"
  validate="检查链接目标为可执行的普通文件"
  targets="/usr/local/bin/vi · /usr/local/bin/vim"
/>

> [!NOTE]
> 工作区同名模块用 `use_module "@/editor/neovim"` 引用。

## 快速示例

::: code-group

```ruby [配置声明]
# hosts/workstation.rb
use_module "editor/neovim"
```

```text [应用结果]
/usr/local/bin/vi  -> /usr/bin/nvim
/usr/local/bin/vim -> /usr/bin/nvim
```

:::

## 参数参考

<!--@include: ../../../../spec/editor/neovim.md#params-->

## 受管资源与生效机制

### 受管资源

<!--@include: ../../../../spec/editor/neovim.md#resources-->

### 校验与生效

<!--@include: ../../../../spec/editor/neovim.md#validation-->

[预览和应用](../../../usage.md) · [符号链接声明](../../../ruby-api.md#symlink)

## 常见场景与协作

### 保留现有 Vim 命令

```ruby
use_module "editor/neovim", vim_alias: false
```

### 使用目标机已有的 Neovim

```ruby
use_module "editor/neovim", package: nil
```

## 安全边界、迁移与撤回

> [!WARNING]
> 应用前用 `command -v vi` 和 `command -v vim` 确认命令来源。若脚本依赖现有编辑器，可关闭对应别名或在脚本里指定原编辑器的绝对路径。

### 备份、撤回与恢复

<!--@include: ../../../../spec/editor/neovim.md#withdrawal-->

## 相关页面

[内置配置单元](../../index.md) · [Ruby API](../../../ruby-api.md) · [组合示例](../../../examples.md) · [权威规范](https://github.com/xingjianxu/dotm/blob/master/docs/spec/editor/neovim.md)
