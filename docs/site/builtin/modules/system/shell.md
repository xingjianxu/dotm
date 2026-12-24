# `system/shell` {#builtin-system-shell}

为 Arch 主机安装常用的网络、硬件与系统监测工具。

<BuiltinMeta
  kind="Module"
  scope="system"
  call='use_module "system/shell"'
  path="builtin/modules/system/shell/module.rb"
  pkg="bind、btop、inetutils、iperf3、nmap、usbutils、wget"
  pkg-source="official"
  targets="无"
/>

## 快速示例

::: code-group

```ruby [配置声明]
use_module "system/shell"
```

```text [安装后可用的命令]
telnet nslookup lsusb btop nmap wget iperf3
```

:::

## 参数参考

<!--@include: ../../../../spec/system/shell.md#params-->

## 受管资源与生效机制

### 受管资源

<!--@include: ../../../../spec/system/shell.md#resources-->

### 校验与生效

<!--@include: ../../../../spec/system/shell.md#validation-->

[预览和应用](../../../usage.md)

## 常见场景与协作

### 只安装 DNS 查询和下载工具

```ruby
use_module "system/shell", package: %w[bind wget]
```

### 由其他配置负责安装

```ruby
use_module "system/shell", package: nil
```

## 安全边界、迁移与撤回

> [!WARNING]
> Telnet 会明文传输数据，请避免用它发送凭据。

### 备份、撤回与恢复

<!--@include: ../../../../spec/system/shell.md#withdrawal-->

## 相关页面

[内置配置单元](../../index.md) · [Ruby API](../../../ruby-api.md) · [组合示例](../../../examples.md) · [权威规范](https://github.com/xingjianxu/dotm/blob/master/docs/spec/system/shell.md)
