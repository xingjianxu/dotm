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

## 实际系统操作与产出文件

该模块（`scope :system`）按需启用或禁用 `systemd-timesyncd.service`，写入 NTP drop-in 配置，并在变更时安全地尝试重启服务；所有参数均为默认值 `nil` 时不产生任何操作。

### 实际配置操作

- **软件包管理**：无。
- **目录与文件写入**：不显式声明目录或符号链接。当配置了 `ntp_servers`、`fallback_ntp_servers` 或任何 `extra_config` 行（包括仅含注释/空行的 `extra_config`）时，以 `root:root`、`0644` 写入 `/etc/systemd/timesyncd.conf.d/60-dotm-timesyncd.conf`（首行为 `# Managed by dotm (builtin/systemd/timesyncd)`，含 `[Time]` 段，NTP 列表前自动先输出 `NTP=` / `FallbackNTP=` 清空行）。
- **服务与系统命令 / 动作**：
  - `enabled: true`：`systemd.enable "systemd-timesyncd.service"`，并设置冲突保护 `refuse_if_active: ["chronyd.service", "ntpd.service", "openntpd.service"]`；
  - `enabled: false`：`systemd.disable "systemd-timesyncd.service"`；
  - 当生成了 drop-in 且 `enabled != false` 时，声明 `action "restart-timesyncd"`（`watch: "/etc/systemd/timesyncd.conf.d/60-dotm-timesyncd.conf"`，`on_install: :skip`），通过 `/bin/sh -ec` 检查服务当前 `ActiveState`（未运行时直接退出 0），确认 `chronyd`/`ntpd`/`openntpd` 均非活动/启动/重载态后执行 `/usr/bin/systemctl --job-mode=lenient try-restart -- systemd-timesyncd.service`。
- **校验动作**：无落盘前 `validate:` 命令（仅在发起端严格校验字段与值格式）。

### 产出文件与目录

| 路径 | 类型与权限 | 生成条件 | 用途与内容来源 |
| --- | --- | --- | --- |
| `/etc/systemd/timesyncd.conf.d/60-dotm-timesyncd.conf` | 文件，`root:root`，`0644` | `ntp_servers`、`fallback_ntp_servers` 或 `extra_config` 非空 | timesyncd drop-in 配置（`[Time]` 段及清空/设置后的 NTP 服务器列表） |

运行时副作用：`systemd.enable` / `disable` 会在 `/etc/systemd/system/` 下创建或移除 `systemd-timesyncd.service` 的启用符号链接（如 `sysinit.target.wants/`）；首次覆盖已有 drop-in 时 dotm 会留存 `.bak` 备份。
