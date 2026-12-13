# `systemd/journald` 内置模块

## 定位与作用域

`systemd/journald` 管理 Arch 主机默认日志命名空间的存储位置、容量上限和保留期。固有作用域为 `scope :system`，同一主机的调用合并为一个实例。目标端使用 Arch 系统基线中的 systemd，无需由模块安装软件包。

```ruby
use_module "systemd/journald", storage: :persistent, system_max_use_mib: 256
```

日志策略来源和原生语义见 [journald.conf(5)](https://www.freedesktop.org/software/systemd/man/latest/journald.conf.html)。

## 参数与逃生舱

<!-- #region params -->
| 参数 | 类型 | 默认值 | 说明 |
| --- | --- | --- | --- |
| `storage:` | `Symbol \| nil` | `nil` | `:auto` 在已有 `/var/log/journal` 时使用持久存储，否则使用运行时存储。`:persistent` 优先写入 `/var/log/journal`，不可用时回退到 `/run/log/journal`。`:volatile` 使用 `/run/log/journal`。 |
| `system_max_use_mib:` | `Integer \| nil` | `nil` | 持久日志总用量上限，单位 MiB，范围为 1 到 17,592,186,044,415。 |
| `runtime_max_use_mib:` | `Integer \| nil` | `nil` | 运行时日志总用量上限，单位 MiB，范围同 `system_max_use_mib:`。 |
| `max_retention_sec:` | `Integer \| nil` | `nil` | 日志保留期，单位秒，范围为 0 到 18,446,744,073,709。`0` 关闭按保留期删除。 |
| `extra_config:` | `String \| Array<String> \| nil` | `nil` | 采用普通参数覆盖规则，追加到 `[Journal]` 段末尾，并保留各行顺序。 |

省略参数时继承有效的上层声明。向主机调用传入 `nil` 可撤回对应的继承值，使该键回到目标机其余配置来源或 systemd 默认值。

### 受控附加项

`extra_config:` 接受空行、以 `#` 或 `;` 开头的注释和下列单行赋值。模块会规范化赋值两侧的空白及整数的十进制写法。

| 指令 | 接受的值 |
| --- | --- |
| `Compress` | `yes`、`no` |
| `SplitMode` | `uid`、`none` |
| `RateLimitIntervalSec` | 十进制整秒，范围同 `max_retention_sec:`。 |
| `RateLimitBurst` | 十进制整数，范围为 0 到 4,294,967,295。 |

指令名须与表中拼写一致。重复指令、节标题、续行、未知指令和控制字符在构建时被拒绝。行内允许制表符，每行须小于 1 MiB。四个受管键 `Storage`、`SystemMaxUse`、`RuntimeMaxUse`、`MaxRetentionSec` 均禁止在逃生舱中赋值，大小写变体也会被拒绝。
<!-- #endregion params -->

## 受管资源与生效机制

### 受管资源

<!-- #region resources -->
| 资源 | 属主与权限 | 触发条件 | 说明 |
| --- | --- | --- | --- |
| `/etc/systemd/journald.conf.d/60-dotm-journald.conf` | `root:root`，`0644` | 至少有一条有效赋值 | 采用已确认的 `60-` 本地片段排序例外。排序更晚的片段可覆盖同键。 |
| `restart-journald` | 以 `root` 执行 | 受管文件内容变化或动作重试 | 重启 `systemd-journald.service`，显式持久化时随后执行 `journalctl --flush`。 |
<!-- #endregion resources -->

### 校验与生效

<!-- #region validation -->
- 发起端检查枚举、整数范围和受控附加项，再生成固定 `[Journal]` 段。校验只使用 Ruby 与 Core DSL，构建可复用。已知各容量和时长的上限分别由 systemd 的 64 位字节数与微秒数表示范围决定。
- journald 没有独立的单文件离线语法校验命令。模块通过受控生成格式在构建期拒绝错误输入。`systemd-analyze cat-config systemd/journald.conf` 可查看配置来源和排序。
- 目标机沿用 systemd 的 journald 启动配置。动作使用一次 `systemctl restart systemd-journald.service` 保留连接到 journald 的服务日志流。显式声明 `storage: :persistent` 时，重启成功后再用 `journalctl --flush` 将运行时日志转入可用的持久存储。重启或 flush 失败时，dotm 报告动作失败并保留重试记录。
- 预览只读取实机状态。相同内容重复应用时不会重启，待重试的动作除外。容量和保留设置由 journald 执行，清理以归档日志文件为单位，并受剩余磁盘空间及其他 journald 配置影响。
- Arch LiveCD 安装时写入持久化配置，journald 的重启动作记为跳过。新系统启动时读取 drop-in。

<!-- #endregion validation -->

## 安全边界、备份与撤回

<!-- #region withdrawal -->
接管前运行 `systemd-analyze cat-config systemd/journald.conf`，记录当前片段及日志存储位置。首次替换同路径未受管配置时，dotm 按需生成同目录的 `.bak` 备份，必要时追加编号。切换存储或缩短保留期之前，应另行保存需要长期留存的日志。

1. 撤回单项时，省略对应参数或传入 `nil` 取消继承值。若仍有其他赋值，dotm 会更新片段并执行动作。撤回最后一条赋值时，按整模块撤回操作。
2. 撤回整模块时，移除调用并预览。对删除候选选择删除可移除受管片段，选择保留会把现有片段留作本地配置。解绑后，按实际需要手动重启 journald 以加载剩余的配置。
3. 恢复接管前的本地配置时，确认路径已解绑，按 dotm 报告的备份路径恢复原文件，再运行 `systemctl restart systemd-journald.service`。若恢复后的策略应写入持久存储且该存储可用，再运行 `journalctl --flush`。
4. 用 `systemctl is-active systemd-journald.service` 核对服务活动状态，并用 `logger` 发送新日志，再通过 `journalctl --directory` 检查预期存储目录。配置备份用于恢复策略，日志归档应独立保存。
<!-- #endregion withdrawal -->
