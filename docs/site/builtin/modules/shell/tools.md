# `shell/tools` {#builtin-shell-tools}

安装用于文本搜索、文件浏览、模糊筛选和目录跳转的终端工具。该模块提供所选软件包对应的 Fish 集成建议，用户配置仍由 Fish 模块管理。

<BuiltinMeta
  kind="Module"
  scope="system"
  call='use_module "shell/tools"'
  path="builtin/modules/shell/tools/module.rb"
  pkg="ripgrep、fd、fzf、bat、eza、zoxide"
  pkg-source="official"
  targets="无"
/>

## 快速示例

::: code-group

```ruby [默认清单]
use_module "shell/tools"
```

```ruby [选择两个工具]
use_module "shell/tools", package: %w[ripgrep fd]
```

```ruby [跳过本组安装]
use_module "shell/tools", package: nil
```

:::

## 参数参考

<!--@include: ../../../../spec/shell/tools.md#params-->

## 受管资源与生效机制

### 受管资源

<!--@include: ../../../../spec/shell/tools.md#resources-->

### 校验与生效

<!--@include: ../../../../spec/shell/tools.md#validation-->

[预览与应用](../../../usage.md) · [软件包声明](../../../ruby-api.md#packages-与-aur-packages)

## 常见场景与协作

### 只安装搜索工具

用 `package: %w[ripgrep fd]` 请求两个搜索包。新版 Shell feature 从最终清单取得集成建议，默认不会为这台主机加入 fzf 或 zoxide 特有的初始化脚本。

### 使用目标机已有的 zoxide

在主机用 `use_module "shell/tools", package: nil` 跳过附加包。再通过 `use_module "shell/fish", integrations: { zoxide: true }` 为选中的用户启用集成。Fish 启动时检查命令是否可用。

## 安全边界、迁移与撤回

> [!WARNING]
> 首次安装前检查命令的来源与搜索路径。若目标机已有手工安装的同名程序，预览后先处理冲突。

### 备份、撤回与恢复

<!--@include: ../../../../spec/shell/tools.md#withdrawal-->

## 相关页面

[内置配置单元](../../index.md) · [Shell 环境 feature](../../features/shell.md) · [组合示例](../../../examples.md) · [权威规范](https://github.com/xingjianxu/dotm/blob/master/docs/spec/shell/tools.md)
