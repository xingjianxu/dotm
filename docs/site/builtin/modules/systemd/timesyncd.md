# `systemd/timesyncd` {#builtin-systemd-timesyncd}

`timesyncd` 管理 Arch 主机的 NTP 服务器，并在启用 systemd-timesyncd 时检查现有授时服务。

<BuiltinMeta
  kind="Module"
  scope="system"
  call='use_module "systemd/timesyncd", ...'
  path="builtin/modules/systemd/timesyncd/module.rb"
  pkg="Arch systemd 基线"
  pkg-source="none"
  targets="/etc/systemd/timesyncd.conf.d/60-dotm-timesyncd.conf、systemd-timesyncd.service"
/>

> [!NOTE]
> 用 `use_module "systemd/timesyncd"` 启用内置模块。用 `use_module "@/systemd/timesyncd"` 引用工作区里的同名模块。

## 快速示例

::: code-group

```ruby [hosts/lab.rb]
use_module "systemd/timesyncd",
  ntp_servers: ["ntp.example.org", "192.0.2.10"],
  fallback_ntp_servers: "backup-clock.example.org",
  enabled: true
```

```ini [/etc/systemd/timesyncd.conf.d/60-dotm-timesyncd.conf]
# Managed by dotm (builtin/systemd/timesyncd)
[Time]
NTP=
NTP=ntp.example.org 192.0.2.10
FallbackNTP=
FallbackNTP=backup-clock.example.org
```

:::

## 参数参考

<!--@include: ../../../../spec/systemd/timesyncd.md#params-->

## 受管资源与生效机制

### 受管资源

<!--@include: ../../../../spec/systemd/timesyncd.md#resources-->

### 校验与生效

<!--@include: ../../../../spec/systemd/timesyncd.md#validation-->

[安装动作与重试](../../../ruby-api.md#action)

部署前用 `dotm plan` 检查服务保护、文件差异和待执行动作。[预览与应用](../../../usage.md)

## 常见场景与协作

### 由管理员维持服务状态

用 `use_module "systemd/timesyncd", ntp_servers: "ntp.example.org"` 只管理授时源。已停止的服务保持停止。需要 dotm 同时保证服务运行时，再传入 `enabled: true`。

### 从现有 NTP 守护进程迁移

先用 `dotm plan` 核对活跃冲突。由管理员协调现有授时服务的停用窗口后重新预览并应用，再通过 `timedatectl timesync-status` 核对新的授时源。

## 安全边界、迁移与撤回

> [!WARNING]
> 切换生产主机的授时服务前，核对新服务器可达性和时间偏差，保留现有管理会话。

### 备份、撤回与恢复

<!--@include: ../../../../spec/systemd/timesyncd.md#withdrawal-->

## 相关页面

- [内置配置单元](../../index.md)
- [Ruby DSL 中的 systemd](../../../ruby-api.md#systemd-与变更动作)
- [使用示例](../../../examples.md)
- [权威规范](https://github.com/xingjianxu/dotm/blob/master/docs/spec/systemd/timesyncd.md)
