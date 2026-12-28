# `system/sysctl` {#builtin-system-sysctl}

在 Arch 主机上汇总内核参数，供路由意图和主机调优共用。

<BuiltinMeta
  kind="Module"
  scope="system"
  call='use_module "system/sysctl"'
  path="builtin/modules/system/sysctl/module.rb"
  pkg="无"
  pkg-source="none"
  targets="/etc/sysctl.d/60-dotm-system.conf"
/>

## 快速示例

::: code-group

```ruby [主机配置]
use_module "system/sysctl", sysctl: { "vm.swappiness" => 10 }
```

```ini [生成配置]
# Managed by dotm (builtin/system/sysctl)
vm.swappiness = 10
```

:::

## 参数参考

<!--@include: ../../../../spec/system/sysctl.md#params-->

## 受管资源与生效机制

### 受管资源

<!--@include: ../../../../spec/system/sysctl.md#resources-->

### 校验与生效

<!--@include: ../../../../spec/system/sysctl.md#validation-->

[预览与应用](../../../usage.md) · [动作与重试](../../../ruby-api.md#action)

## 常见场景与协作

### 路由器追加调优

在新版主机定义的 `networks { router }` 后追加 `use_module "system/sysctl", sysctl: { "vm.swappiness" => 10 }`。预览可同时看到网络推导和主机设置汇总后的文件。

### 覆盖共享内核参数

主机入口通过 `use_module "system/sysctl", sysctl: { "vm/swappiness" => 10 }` 覆盖 feature 的同义键 `"vm.swappiness"`。用 `nil` 撤回单键时，预览并核实剩余条目和实际内核状态。

## 安全边界、迁移与撤回

> [!WARNING]
> 调整转发前核查已有的 sysctl.d 配置，并保留可用的管理通道。

### 备份、撤回与恢复

<!--@include: ../../../../spec/system/sysctl.md#withdrawal-->

## 相关页面

[内置配置单元](../../index.md) · [主机基础配置](base.md) · [网络指南](../../../networks.md) · [组合示例](../../../examples.md) · [权威规范](https://github.com/xingjianxu/dotm/blob/master/docs/spec/system/sysctl.md)
