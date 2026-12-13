# `systemd/journald` {#builtin-systemd-journald}

`journald` 为 Arch 主机选择系统日志的存储位置，并可限制日志占用空间和保留时间。

<BuiltinMeta
  kind="Module"
  scope="system"
  call='use_module "systemd/journald", ...'
  path="builtin/modules/systemd/journald/module.rb"
  pkg="Arch 系统基线"
  pkg-source="none"
  targets="/etc/systemd/journald.conf.d/60-dotm-journald.conf · systemd-journald.service"
/>

> [!NOTE]
> 用 `use_module "systemd/journald"` 启用内置模块。用 `use_module "@/systemd/journald"` 引用工作区里的同名模块。

## 快速示例

::: code-group

```ruby [hosts/lab.rb]
use_module "systemd/journald",
  storage: :persistent, system_max_use_mib: 256,
  max_retention_sec: 604_800, extra_config: "Compress=yes"
```

```ini [/etc/systemd/journald.conf.d/60-dotm-journald.conf]
# Managed by dotm (builtin/systemd/journald)
[Journal]
Storage=persistent
SystemMaxUse=256M
MaxRetentionSec=604800
Compress=yes
```

:::

## 参数参考

<!--@include: ../../../../spec/systemd/journald.md#params-->

## 受管资源与生效机制

### 受管资源

<!--@include: ../../../../spec/systemd/journald.md#resources-->

### 校验与生效

<!--@include: ../../../../spec/systemd/journald.md#validation-->

[安装动作与重试](../../../ruby-api.md#action)

部署前用 `dotm plan` 检查文件差异和待执行动作。[预览与应用](../../../usage.md)

## 常见场景与协作

### 为需要排障的主机保留跨重启日志

用 `storage: :persistent` 启用持久化，再按磁盘预算指定 `system_max_use_mib:`。例如 `max_retention_sec: 604_800` 对应七天的保留期。

### 为临时主机限制运行时日志占用

用 `storage: :volatile, runtime_max_use_mib: 64` 保留本次启动的日志并限制运行时存储占用。若需要跨重启追溯，安排独立的日志留存。

## 安全边界、迁移与撤回

> [!WARNING]
> 更改日志存储位置或缩短保留期前，先检查已有策略并保存需要留存的日志。

### 备份、撤回与恢复

<!--@include: ../../../../spec/systemd/journald.md#withdrawal-->

## 相关页面

- [内置配置单元](../../index.md)
- [Ruby DSL 参考](../../../ruby-api.md)
- [使用示例](../../../examples.md)
- [权威规范](https://github.com/xingjianxu/dotm/blob/master/docs/spec/systemd/journald.md)
