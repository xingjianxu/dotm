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

## 实际系统操作与产出文件

该模块（`scope :system`）按需写入 systemd-journald 的 drop-in 配置，并在变更时重启 `systemd-journald.service`（持久化模式下同时刷盘日志）；所有参数均为默认值 `nil` 时不产生任何操作。

### 实际配置操作

- **软件包管理**：无。
- **目录与文件写入**：不显式声明目录或符号链接。仅当存在有效配置项（`storage`、`system_max_use_mb`、`runtime_max_use_mb`、`max_retention_sec` 或 `extra_config` 中的有效赋值）时，以 `root:root`、`0644` 写入 `/etc/systemd/journald.conf.d/60-dotm-journald.conf`（首行为 `# Managed by dotm (builtin/systemd/journald)`，含 `[Journal]` 段）。仅含注释或空行的 `extra_config` 不会触发创建。
- **服务与系统命令 / 动作**：与 drop-in 文件成对声明 `action "restart-journald"`（`watch: "/etc/systemd/journald.conf.d/60-dotm-journald.conf"`，`on_install: :skip`）：
  - `storage: :persistent` 时运行 `/usr/bin/systemctl restart systemd-journald.service` 后接 `/usr/bin/journalctl --flush`；
  - 其他情况仅运行 `/usr/bin/systemctl restart systemd-journald.service`。
- **校验动作**：无落盘前 `validate:` 命令（仅在发起端严格校验字段名与取值范围）。

### 产出文件与目录

| 路径 | 类型与权限 | 生成条件 | 用途与内容来源 |
| --- | --- | --- | --- |
| `/etc/systemd/journald.conf.d/60-dotm-journald.conf` | 文件，`root:root`，`0644` | 存在至少一个有效配置项 | journald drop-in 配置（`Storage=`、`SystemMaxUse=`、`RuntimeMaxUse=`、`MaxRetentionSec=` 及受控 `extra_config`） |

运行时副作用：当 `storage: :persistent` 且动作执行 `journalctl --flush` 时，systemd 会将内存中的运行期日志刷写至持久化目录 `/var/log/journal/`。首次覆盖已有 drop-in 时 dotm 会留存 `.bak` 备份。
