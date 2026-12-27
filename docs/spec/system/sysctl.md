# 内核参数

## 定位与作用域

`system/sysctl` 通过 Arch 的 systemd-sysctl 管理显式声明的内核参数。固有作用域为 `scope :system`，每台主机的调用合并为一个实例。新版网络的路由设置和 `system/base` 的兼容参数都进入这个实例。沿用已有配置与动作的名称以支持迁移。

```ruby
use_module "system/sysctl", sysctl: { "vm.swappiness" => 10 }
```

[网络意图的 Arch 映射](../top-level-dsl.md#network) · [主机基础设置](base.md) · [模块裁决](../declarations.md#modules)

## 参数与逃生舱

<!-- #region params -->

| 参数 | 类型 | 默认值 | 说明 |
| --- | --- | --- | --- |
| `sysctl:` | `Hash` | `{}` | **by_key**。内核参数名接受 String 或 Symbol，值接受整数、布尔值、单行字符串或 `nil`。主机可用等价键覆盖或撤回一个值。 |
| `extra_config:` | `String \| Array<String> \| nil` | `nil` | 按整体裁决，接受字面赋值、注释及空行。使用 `-key = value` 可忽略该键的内核写入失败。 |

点号和斜杠遵循 systemd 的分隔规则。`net.ipv4.conf.eth0/200.forwarding` 与 `net/ipv4/conf/eth0.200/forwarding` 指向同一个参数。同次调用出现等价键时报错。不同调用的等价键按一项裁决。Linux 的实际路径区分大小写，未经主机裁决的大小写歧义会报错。使用 `system/base` 的 `hostname:` 管理 `kernel.hostname`。

`net.ipv4.ip_forward` 和 `net.ipv4.conf.all.forwarding` 视为同一个键。产物统一写为 `net.ipv4.ip_forward`，先于其他结构化项，以便在转发可能重置相关设置后重新设定参数。`false`、`true` 分别写为 `0`、`1`。字符串保留内部空白。

`extra_config:` 追加在结构化项之后，保留行序，分号注释转为 `#` 注释。拒绝通配符、控制字符、重复键和 IPv4 转发键。IPv4 转发值须经 `sysctl:` 声明。设置全局 `send_redirects` 为 `0` 后，应按需要通过接口专属键关闭各设备的重定向。Linux 使用全局值与设备值的逻辑或。

<!-- #endregion params -->

## 受管资源与生效机制

### 受管资源

<!-- #region resources -->

| 资源 | 属主与权限 | 触发条件 | 说明 |
| --- | --- | --- | --- |
| `/etc/sysctl.d/60-dotm-system.conf` | `root:root`，`0644` | 至少一条有效赋值 | 结构化参数按固定顺序写入，每个键只写一次。 |
| `apply-system-sysctl` | 系统动作 | 配置正文变更 | 限定 systemd-sysctl 的加载范围，只处理声明中的前缀。Arch LiveCD 安装跳过动作，开机后由 systemd 加载。 |

既有 `60-` 前缀沿用 systemd 对本地配置文件的排序建议。安装所需程序由 Arch 系统基线提供。该模块不声明软件包或服务。

<!-- #endregion resources -->

### 校验与生效

<!-- #region validation -->

- 发起端校验键、值、注释与别名冲突。每次合并使用固定顺序，构建结果可复用。
- `systemd-sysctl --strict` 将参数应用到运行的内核。加载前拒绝指向 `/proc/sys` 目录的参数。内核对键和取值的检查需要实际写入，因此使用变更动作校验，配置文件可能已落盘，之前成功写入的参数可能已生效。
- 实时应用和开机加载都遵循 sysctl.d 的文件排序。使用 `sysctl` 核对所需参数后再重复预览。文件内容未变化时不会再次安排动作。失败的动作按 dotm 动作规则记录和重试。
- 未标记主机按原规程由 `system/base` 应用默认内核值。同一未标记主机应选择一个管理入口，避免两个模块接管同一路径。

<!-- #endregion validation -->

## 安全边界、备份与撤回

<!-- #region withdrawal -->

首次改写配置文件时保存原件。应用前在目标机记录涉及的当前内核值。

1. 省略单个设置可停止声明该值。值来自其它调用时，主机显式传入同义键 `nil` 可撤回这一项。
2. 移除模块调用后预览。仍有网络意图或基础配置写入该路径时，继续管理剩余参数。最后一个赋值移除后，按删除候选决定是否撤回整个文件。
3. 可在交互式应用中恢复原件。移除文件或配置项后，内核中的实时值需另行按保留记录或其它配置来源恢复。
4. 用 `sysctl` 核对实时值和重启结果。远程调整转发或网络参数前保留控制台访问。

<!-- #endregion withdrawal -->

[配置生效、备份与撤回](../target.md#withdrawal) · [systemd sysctl.d 说明](https://www.freedesktop.org/software/systemd/man/latest/sysctl.d.html)
