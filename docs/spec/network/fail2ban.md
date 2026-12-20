# 内置 Fail2Ban 模块

## 定位与作用域

`network/fail2ban` 在 Arch Linux 上安装并运行 Fail2Ban。首版支持标准 `sshd.service` 的日志和 nftables TCP 多端口封禁。模块声明 `scope :system`，每台主机汇总成一个实例。可以和 [OpenSSH 服务端模块](sshd.md) 配合使用。

```ruby
use_module "network/fail2ban", sshd: { enabled: true, ignore_ips: "192.0.2.10" }
```

## 参数与逃生舱

<!-- #region params -->

| 参数 | 类型 | 默认值 | 说明 |
| --- | --- | --- | --- |
| `package:` | `"fail2ban"` 或 `nil` | `"fail2ban"` | 从 Arch 官方仓库安装 Fail2Ban，启用 SSH jail 时加装 `nftables`。传入 `nil` 省略包声明，目标机须已具备相应程序和服务单元。 |
| `sshd:` | Hash | `{}` | **`by_key`**。同一主机的引用按以下子键汇总。主机用原键的同一拼写和类型覆盖下层值，传 `nil` 取消继承并恢复该键的默认值。 |
| `extra_config:` | String、`Array<String>` 或 `nil` | `nil` | 按整个参数裁决。SSH jail 启用时追加到 `[sshd]`，接受空行、整行注释和下面列出的指令。 |

### `sshd:` 子键

| 参数 | 类型 | 默认值 | 说明 |
| --- | --- | --- | --- |
| `enabled:` | Boolean 或 `nil` | `nil` | `true` 启用 SSH jail，`false` 写入禁用声明，`nil` 将 jail 交给目标机现有配置。 |
| `ports:` | Integer、非空 `Array<Integer>` 或 `nil` | `nil` | `nil` 从整机端口表 `port(:sshd, default: 22)` 读取端口（可与 `network/sshd`、`ports.rb` 或主机 `port :sshd` 联动；无声明时默认 `22`）。显式指定时接受 `1..65535` 的端口，去重并按数字排序，不激活 `:sshd` 端口占用。 |
| `ignore_ips:` | String、非空 `Array<String>` 或 `nil` | `nil` | 接受 IPv4、IPv6 及 CIDR 字面量，规范化并保留首次出现顺序。始终豁免 `127.0.0.0/8` 和 `::1`，Fail2Ban 也会豁免目标机自身地址。 |
| `max_retry:` | Integer | `5` | 触发封禁所需的匹配次数，范围 `1..2147483647`。 |
| `findtime_sec:` | Integer | `600` | 统计日志匹配的窗口秒数，范围 `1..2147483647`。 |
| `bantime_sec:` | Integer | `600` | 初始封禁秒数，范围 `1..2147483647`。 |

`extra_config:` 允许 `bantime.increment = true` 或 `false`，以及 `bantime.maxtime` 的正整数秒数，范围与 `bantime_sec:` 相同。赋值不能重复，模块受管的日志源、过滤器、动作和其他指令由 Ruby 参数控制。先汇总并校验参数，再按 `enabled:` 决定输出。关闭 jail 时可保留配置值供再次启用。

<!-- #endregion params -->

## 受管资源与生效机制

### 受管资源

<!-- #region resources -->

| 资源 | 属主与权限 | 触发条件 | 说明 |
| --- | --- | --- | --- |
| `fail2ban`、`nftables` | 由包管理器提供 | `package:` 非 `nil`，其中 `nftables` 仅在启用 SSH jail 时声明 | 安装官方包。 |
| `fail2ban.service` | 系统服务 | 引用模块 | 确保自启及运行。 |
| `/etc/fail2ban/jail.d/50-dotm-sshd.local` | `root:root`，`0644` | 显式启用或停用 SSH jail | 写入 `[sshd]`。启用时使用上游 SSH 过滤器、`sshd.service` 的 journal 和 nftables TCP 多端口动作。 |

<!-- #endregion resources -->

### 校验与生效

<!-- #region validation -->

- 发起端验证参数类型、合并冲突、IP 和 CIDR 字面量以及受控文本；省略 `ports:` 且启用 jail 时解析 `port(:sshd, default: 22)`。构建保持 `reusable: true`。
- 目标端落盘前用内联脚本将候选 jail 代入私有的配置树副本，启用时检查 `/usr/bin/nft` 可执行，再用 `fail2ban-client -t` 验证有效配置。校验失败保留原文件，且不生成备份。验证器只输出固定诊断，以免泄漏目标机其他 jail 的配置内容。
- 模块不生成 systemd drop-in，也不在目标机落盘运行时辅助脚本，完全沿用软件包原生的 `fail2ban.service`。
- `reload-fail2ban` 仅监听 `/etc/fail2ban/jail.d/50-dotm-sshd.local`。dotm 应用配置变更时，内联脚本先验证实机配置、等待服务命令 socket 就绪，再调用 `fail2ban-client reload --restart --if-exists sshd` 更新 SSH jail。带 `--restart` 的定向重载让 nftables 按新端口重建已有的封禁规则，其他 jail 继续运行。
- 省略 `ports:` 时仅通过 dotm 整机端口表联动。若 `network/sshd` 以非 `22` 端口参数在后声明，须提前通过 `port :sshd, ...`（或 `ports.rb`）声明、调整引用顺序，或在 `fail2ban` 中显式填写 `ports:`。若目标机通过未受管的 SSH 配置或启动参数监听其他端口，须显式填写 `ports:`。
- Arch LiveCD 安装时在临时配置树执行 `fail2ban-client -t`。重载动作记为跳过，启用的服务开机加载配置。

<!-- #endregion validation -->

## 安全边界、备份与撤回

<!-- #region withdrawal -->

首次替换已有的同名受管文件时，dotm 生成 `.bak` 或顺延编号的原位备份。接管前检查 `jail.local`、`jail.d` 和本地过滤器、动作覆盖。较晚加载的 `.local` 片段可影响实际选项。将部署来源和管理地址加入豁免列表，保留 SSH 会话或控制台，并用独立连接验证。

1. 停用单个 jail 时声明 `sshd: { enabled: false }` 后应用。用 `fail2ban-client status` 和 `nft list ruleset` 确认 jail 和对应规则已退出。
2. 撤回整个模块时移除声明，并按预览确认删除 `/etc/fail2ban/jail.d/50-dotm-sshd.local`。按需校验后重载 Fail2Ban，以加载剩余的本地 jail。用完服务时显式禁用和停止，已安装的包可另行处理。
3. 要恢复接管前的配置，撤回文件后将所需备份恢复到原路径，然后执行 `sudo fail2ban-client -t` 和 `sudo systemctl reload fail2ban.service`。
4. 用 `fail2ban-client status`、`nft list ruleset` 和新 SSH 连接核对结果。若误封管理地址，从保留的会话或控制台执行 `sudo fail2ban-client set sshd unbanip <地址>`，随后更新豁免配置。

<!-- #endregion withdrawal -->
