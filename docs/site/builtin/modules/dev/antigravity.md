# `dev/antigravity` {#builtin-dev-antigravity}

在 Arch 主机上安装 Google Antigravity CLI。用户通过 `agy` 登录 Google 并管理自己的 CLI 设置。

<BuiltinMeta
  kind="Module"
  scope="system"
  call='use_module "dev/antigravity"'
  path="builtin/modules/dev/antigravity/module.rb"
  pkg="antigravity-cli"
  pkg-source="aur"
  targets="antigravity-cli（提供 /usr/bin/agy）"
/>

> [!NOTE]
> 用 `use_module "dev/antigravity"` 启用内置模块。工作区同名模块用 `use_module "@/dev/antigravity"` 引用。

## 快速示例

::: code-group

```ruby [默认安装]
# hosts/workstation.rb
use_module "dev/antigravity"
```

```ruby [已有 agy]
# hosts/workstation.rb
use_module "dev/antigravity", package: nil
```

:::

## 参数参考

<!--@include: ../../../../spec/dev/antigravity.md#params-->

## 受管资源与生效机制

### 受管资源

<!--@include: ../../../../spec/dev/antigravity.md#resources-->

### 校验与生效

<!--@include: ../../../../spec/dev/antigravity.md#validation-->

[AUR 安装前置与权限](../../../ruby-api.md#packages-与-aur-packages)

## 常见场景与协作

### 在本机或通过 SSH 登录

以使用 Antigravity 的账号运行 `agy`，按提示在浏览器中完成 Google 登录。通过 SSH 使用时，在本机浏览器打开目标终端显示的链接，再把授权码输入目标终端。个人 Google 账号也可用 `agy acp --login` 发起交互式登录。 [Google 登录文档](https://antigravity.google/docs/install/?tab=cli) · [终端登录命令](https://antigravity.google/docs/cli/acp/)

### 共用 feature 时跳过单台主机的安装

如果多个 feature 都启用了该模块，可在已有 `agy` 的主机入口调用 `use_module "dev/antigravity", package: nil`，覆盖该主机的包选择。 [多个 feature 共用 module](../../../ruby-api.md#通过-feature-配置-module)

## 安全边界、迁移与撤回

> [!WARNING]
> 已通过 Google 安装器部署 `agy` 时，先用 `command -v agy` 核对实际使用的二进制路径，再选择保留现有安装或切换到 AUR 包。

### 备份、撤回与恢复

<!--@include: ../../../../spec/dev/antigravity.md#withdrawal-->

## 相关页面

- [内置配置单元](../../index.md)
- [软件包补装](../../../ruby-api.md#packages-与-aur-packages)
- [配置示例](../../../examples.md)
- [权威规范](https://github.com/xingjianxu/dotm/blob/master/docs/spec/dev/antigravity.md)
