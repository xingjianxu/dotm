# `systemd/timesyncd` 内置模块

## 定位与作用域

`systemd/timesyncd` 管理 Arch 基线 `systemd-timesyncd.service` 的授时来源与启停。固有作用域为 `scope :system`，来自主机与 feature 的调用汇总为每台主机的一个系统实例。省略所有参数时不产生资源。模块使用基线自带的服务，不声明软件包。

```ruby
use_module "systemd/timesyncd", ntp_servers: ["ntp.example.org", "192.0.2.10"], enabled: true
```

[系统资源规范](../system-resources.md#systemd) · [上游 timesyncd.conf 手册](https://www.freedesktop.org/software/systemd/man/latest/timesyncd.conf.html)

## 参数与逃生舱

<!-- #region params -->

| 参数 | 类型 | 默认值 | 说明 |
| --- | --- | --- | --- |
| `ntp_servers:` | `String` 或非空 `Array<String>` | `nil` | 系统 NTP 服务器。接受 ASCII 主机名、IPv4 或 IPv6 字面量，按首次出现的顺序去重。 |
| `fallback_ntp_servers:` | `String` 或非空 `Array<String>` | `nil` | 无系统或链路 NTP 来源时使用的备用服务器。格式和顺序规则同 `ntp_servers:`。 |
| `enabled:` | `true` / `false` / `nil` | `nil` | `true` 启用并启动服务，`false` 停止并禁用服务，`nil` 交由管理员维持启用与运行状态。 |
| `extra_config:` | `nil` / `String` / `Array<String>` | `nil` | 在 `[Time]` 中追加独立的键值行、注释或空行。 |

### 列表与片段

两个列表独立管理。设置列表时先写空赋值清除此前片段和主配置中的同名列表，再写所选值。`nil` 省略该键的两条赋值，可在主机层取消继承值。ASCII 主机名总长最多 253 字节，每个标签最多 63 字节。IP 地址使用裸字面量。拒绝端口、地址掩码、IPv6 区域标识符和含空白的服务器名。系统服务仍按上游规则合并链路来源，后续片段也能继续修改列表。

片段优先级遵循上游 systemd 的本地范围约定和 #110 的例外。本模块采用 `60-` 前缀，文件名仍参与跨目录字典序排序。

### 逃生舱边界

`extra_config:` 按整个参数裁决，保留最终值中的行顺序。`nil` 清除低层参数。只接受单行 `Key=Value`、注释和空行。构建拒绝 section 切换、赋值续行、控制字符及 `NTP`、`FallbackNTP` 的大小写变体和空赋值。可用 `PollIntervalMinSec=16` 等 `[Time]` 指令调整所需行为。

<!-- #endregion params -->

## 受管资源与生效机制

### 受管资源

<!-- #region resources -->

| 资源 | 属主与权限 | 触发条件 | 说明 |
| --- | --- | --- | --- |
| `/etc/systemd/timesyncd.conf.d/60-dotm-timesyncd.conf` | `root:root`，`0644` | 任一列表或额外配置产生内容 | 管理独立的 `[Time]` 片段。 |
| `systemd-timesyncd.service` | 系统管理器 | `enabled:` 为 `true` 或 `false` | 通过 systemd 启停声明协调服务状态。启用前检查其他授时服务。 |
| `restart-timesyncd` | 系统动作 | 已声明片段且 `enabled:` 为 `true` 或 `nil` | 内容变更后检查冲突并对已运行或正在启动的服务执行 `systemctl --job-mode=lenient try-restart`。 |

<!-- #endregion resources -->

### 校验与生效

<!-- #region validation -->

- **构建**。发起端校验参数、地址、列表和额外配置的行结构。校验不访问网络或目标端，构建缓存可复用。systemd-timesyncd 没有单文件离线语法检查入口，片段由服务按其语义读取。额外指令的值遵从上游文档，检查生效结果可用 `timedatectl show-timesync` 和服务日志。
- **启用保护**。`enabled: true` 要求包能力 `systemd_unit_refuse_if_active`。预览、应用预检及启用和启动前查看 `chronyd.service`、`ntpd.service` 和 `openntpd.service`。发现任一处于 `active`、`activating`、`reloading` 或 `refreshing` 时拒绝操作并报告冲突。已启用但停止的 timesyncd 仍需通过检查才会启动。dotm 保留其他服务的运行和启用状态。
- **重新读取配置**。有内容变更或待重试动作时，先查 timesyncd 是否已经运行或正在启动，再检查其他授时服务。通过后执行 `try-restart`。启动和重启均使用 `--job-mode=lenient`，由 systemd 核对排入任务时的活跃冲突。正在运行的服务可能短暂中断授时。若配置动作因冲突失败，已写入片段保留，移除冲突后重新 apply 可重试。配置变更本身不会启动已停止的服务。幂等应用不重复执行该动作。
- **停用**。`enabled: false` 禁用并停止 timesyncd，已声明的片段仍可独立管理。
- Arch LiveCD 安装时写入持久化配置和声明的启用状态，timesyncd 的重启动作记为跳过。启用的服务在新系统启动时读取 drop-in。

<!-- #endregion validation -->

## 安全边界、备份与撤回

<!-- #region withdrawal -->

首次覆盖同路径的既有文件时使用受管文件备份机制。上游主配置与其他片段独立保留。

1. **撤回单项**。去掉对应参数，或用 `nil` 取消继承值。只要仍有其他参数生成同一片段，就继续管理该文件。省略 `enabled:` 保留当前启用与运行状态。
2. **撤回整个模块**。移除调用后，预览列出受管片段的删除候选。确认删除后，若服务仍运行，由管理员在确认其它授时服务的状态后重启，使其重新加载剩余配置。若要停用服务，先应用 `enabled: false`，再撤回模块。
3. **恢复接管前配置**。撤回后从首次覆盖的备份恢复片段，核对属主和权限。保留或恢复迁移前的启用状态，并按需重新启动应使用的授时服务。
4. **实机核对**。迁移前确认其它授时服务、链路 NTP 来源和后续片段。切换后用 `systemctl is-active`、`timedatectl timesync-status` 和日志核对当前服务器与同步状态。若远程管理依赖时间敏感凭据，保留可用的管理会话，直到目标重新同步。

<!-- #endregion withdrawal -->
