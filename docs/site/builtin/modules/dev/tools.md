# `dev/tools` {#builtin-dev-tools}

安装用于构建、脚本检查和项目自动化的开发工具。可与 Rust、JavaScript、Git 和 GitHub CLI 的模块独立使用。

<BuiltinMeta
  kind="Module"
  scope="system"
  call='use_module "dev/tools"'
  path="builtin/modules/dev/tools/module.rb"
  pkg="cmake、ninja、just、jq、shellcheck、shfmt、uv"
  pkg-source="official"
  targets="无"
/>

## 快速示例

::: code-group

```ruby [默认清单]
use_module "dev/tools"
```

```ruby [选择两个工具]
use_module "dev/tools", package: %w[cmake ninja]
```

```ruby [跳过本组安装]
use_module "dev/tools", package: nil
```

:::

## 参数参考

<!--@include: ../../../../spec/dev/tools.md#params-->

## 受管资源与生效机制

### 受管资源

<!--@include: ../../../../spec/dev/tools.md#resources-->

### 校验与生效

<!--@include: ../../../../spec/dev/tools.md#validation-->

[预览与应用](../../../usage.md) · [软件包声明](../../../ruby-api.md#packages-与-aur-packages)

## 常见场景与协作

### 开发账号共用官方工具

多个用户可通过各自的开发环境引用同一工具组。若他们提供的 `package:` 集合不同，在主机入口追加一条 `use_module "dev/tools", package: %w[jq shellcheck]` 即可统一裁决。

### 给工作站添加构建工具

仅需 CMake 和 Ninja 时，在主机直接请求 `package: %w[cmake ninja]`。Rust 或 Git 可各自由对应模块选装。

## 安全边界、迁移与撤回

> [!WARNING]
> 首次安装前检查命令的来源与搜索路径。若目标机已有手工安装的同名程序，预览后先处理冲突。

### 备份、撤回与恢复

<!--@include: ../../../../spec/dev/tools.md#withdrawal-->

## 相关页面

[内置配置单元](../../index.md) · [开发环境 feature](../../features/dev.md) · [组合示例](../../../examples.md) · [权威规范](https://github.com/xingjianxu/dotm/blob/master/docs/spec/dev/tools.md)
