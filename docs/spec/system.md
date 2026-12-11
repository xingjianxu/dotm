# 系统基础配置内置模块

原核心规范已迁至 [软件包、账号与 systemd](system-resources.md)。
<a id="accounts"></a>[账号与 linger](system-resources.md#accounts) ·
<a id="packages"></a>[软件包管理](system-resources.md#packages) ·
<a id="systemd"></a>[systemd](system-resources.md#systemd) ·
<a id="actions"></a>[变更动作与重试](system-resources.md#actions)

## 定位与作用域

`system` 管理 Arch 主机的系统主机名、内核参数和本地时区。固有作用域为 `scope :system`，同一主机的调用合并到一个实例。三个设置均可独立声明。目标端使用 Arch 基线的 systemd、coreutils 和 tzdata。

```ruby
use_module "builtin/system", hostname: "arch-lab",
  sysctl: { "vm.swappiness" => 10 }, timezone: "Asia/Shanghai"
```

逻辑主机名、预设和绑定见 [主机选择](cli.md#hosts)。

## 参数与逃生舱

<!-- #region params -->
| 参数 | 类型 | 默认值 | 说明 |
| --- | --- | --- | --- |
| `hostname:` | `String \| nil` | `nil` | 小写 ASCII DNS 名称，总长最多 64 字节，每段最多 63 字节。 |
| `sysctl:` | `Hash` | `{}` | **by_key**。键用 String 或 Symbol，值用 Integer、布尔值、单行 String 或 `nil`。主机可用原键类型和拼写传 `nil` 撤回继承项。 |
| `timezone:` | `String \| nil` | `nil` | 目标机 zoneinfo 标识，如 `Asia/Shanghai`、`Etc/UTC`。 |
| `extra_config:` | `String \| Array<String> \| nil` | `nil` | 采用普通参数覆盖规则，按行追加到 sysctl drop-in。接受空行、注释和独立的字面赋值。`-key = value` 允许该参数在目标机写入失败时继续。 |

### sysctl 键和值

点号和斜杠分隔遵从 systemd 规则。例如 `net.ipv4.conf.eth0/200.forwarding` 与 `net/ipv4/conf/eth0.200/forwarding` 指向同一内核参数。模块拒绝等价写法、大小写变体和 String/Symbol 重名。逃生舱的赋值键也参与冲突检查，范围限于字面名称和赋值。使用 `hostname:` 管理 `kernel.hostname`。布尔值输出为 `1` 或 `0`，字符串保留内部空白。含控制字符的内容会在构建时被拒绝，允许行内制表符。

结构化赋值按路径排序。IPv4 转发键 `net.ipv4.ip_forward` 和 `net.ipv4.conf.all.forwarding` 指向同一内核设置，二选一并通过 `sysctl:` 声明。该键先于其他结构化项，因为内核修改转发状态时可能重置相关参数。逃生舱保留行顺序，分号注释转为 `#` 注释。
<!-- #endregion params -->

## 受管资源与生效机制

### 受管资源

<!-- #region resources -->
| 资源 | 属主与权限 | 触发条件 | 说明 |
| --- | --- | --- | --- |
| `/etc/hostname` | `root:root`，`0644` | `hostname:` | systemd 启动时读取的静态主机名。 |
| `/etc/sysctl.d/60-dotm-system.conf` | `root:root`，`0644` | 至少有一条 sysctl 赋值 | 采用已确认的 `60-` 命名例外，符合 [systemd 的本地配置排序建议](https://www.freedesktop.org/software/systemd/man/latest/sysctl.d.html)。排序更晚的文件可覆盖同键。 |
| `/etc/localtime` | 链接属主 `root:root` | `timezone:` | 链接指向 `/usr/share/zoneinfo/<timezone>`。 |
<!-- #endregion resources -->

### 校验与生效

<!-- #region validation -->
- 构建期校验主机名、sysctl 文本及键冲突和时区名称。时区链接发布前，在目标机检查暂存链接指向带有 `TZif` 文件头的普通文件。缺少对应时区数据时，原链接或文件保持原状。
- 主机名文件内容变化后，`hostnamectl --transient hostname ""` 让 systemd 从静态配置刷新运行中的主机名。若使用 `systemd.hostname=` 内核命令行参数，应同时核对重启后的名称。
- sysctl drop-in 内容变化后，以 `systemd-sysctl --strict` 按模块声明的键限制加载范围。指向 sysctl 目录的键会在加载前被拒绝。声明 IPv4 转发时也加载另一同义路径的规则。运行时与启动时均遵从 sysctl.d 文件顺序。内核在运行时检查参数和值，失败的动作可重试。检查失败时已写入的配置及其他成功写入的内核值可能保留。
- 预览只读取实机状态。首次接管相同内容或仅权限变化时沿用 dotm 的动作规则。若只发生运行时漂移，可手动重新加载对应配置。
<!-- #endregion validation -->

## 安全边界、备份与撤回

<!-- #region withdrawal -->
首次替换未受管的普通文件时，dotm 按需要保存同目录的 `.bak` 备份，必要时追加编号。接管前用 `readlink /etc/localtime` 记录已有链接的目标，并用 `sysctl` 记录计划调整的内核值。

1. 撤回一项时，省略该设置或传入 `nil` 撤回继承的单键。删除项后，如需同步运行时，显式加载其他配置来源的值或恢复之前记录的值。
2. 撤回整个模块时，移除调用并预览。最后一条声明消失时，按 dotm 的删除候选流程决定保留或删除对应路径。
3. 确认解绑路径后可从实际报告的 `.bak` 恢复普通文件，用接管前记录的链接目标恢复时区。重新加载主机名和所需的内核参数。
4. 用 `hostnamectl status`、`sysctl` 和 `readlink /etc/localtime` 核对结果。远程调整影响网络的内核参数时，保留一条可用的控制台连接。
<!-- #endregion withdrawal -->
