# `network/nftables` 防火墙与 IPv4 NAT

## 定位与作用域

系统级模块，每台 Arch 主机一个实例。普通主机使用 `:host` 管理入站过滤。网关使用 `:gateway` 管理 IPv4 地址转换及转发过滤，可同时启用主机入站过滤。多个 feature 可分别声明规则，主机按名称裁决。模块使用 dotm 专用 nftables 表和 systemd 服务。

~~~ruby
use_module "network/nftables", role: :host,
  allow_input: {
    ssh: { protocol: :tcp, ports: 22, source: "192.0.2.0/24" }
  }
~~~

网关的转发 sysctl 见 [`system/base`](../system/base.md)。通用约束见[内置配置单元设计与实现原则](../builtin.md)。

## 参数与逃生舱

<!-- #region params -->
| 参数 | 类型 | 默认值 | 说明 |
| --- | --- | --- | --- |
| `role:` | Symbol | **必填** | `:host` 启用双栈入站过滤。`:gateway` 提供 IPv4 NAT 及转发策略。 |
| `package:` | String / nil | `"nftables"` | Arch 官方包。传 `nil` 跳过安装，目标机须提供 `/usr/bin/nft` 及支持 `destroy table` 的内核。 |
| `input_policy:` | Symbol | `:unmanaged` | `[:gateway]` `:drop` 启用主机入站白名单。`:unmanaged` 由已有输入策略处理。 |
| `forward_policy:` | Symbol | `:drop` | `[:gateway]` `:drop` 限制 IPv4 转发到已声明 NAT 流量。`:unmanaged` 由已有防火墙处理转发。 |
| `allow_input:` | Hash | `{}` | **`by_key`** 双栈入站放行规则。网关须启用 `input_policy: :drop`。 |
| `source_nat:` | Hash | `{}` | **`by_key`** `[:gateway]` 按名称声明 IPv4 出网转换。 |
| `port_forward:` | Hash | `{}` | **`by_key`** `[:gateway]` 按名称声明 IPv4 入站端口转发。 |
| `local_redirect:` | Hash | `{}` | **`by_key`** `[:gateway]` 将发往网关指定 IPv4 地址的流量改写到该地址的另一端口。 |
| `extra_config:` | String / `Array<String>` / nil | `nil` | 追加到主配置末尾的注释、空行和受控扩展规则。 |

### 入站放行 `allow_input:`

| 参数 | 类型 | 默认值 | 说明 |
| --- | --- | --- | --- |
| `protocol:` | Symbol | **必填** | `:tcp`、`:udp` 或 `:tcp_udp`。 |
| `ports:` | Integer / `Array<Integer>` | **必填** | 单个或非空列表，范围为 1–65535，排序去重。 |
| `interface:` | String / nil | `nil` | 限定入接口。 |
| `source:` | String / nil | `nil` | 限定 IPv4 或 IPv6 字面地址与可选 CIDR。 |

### 出网转换 `source_nat:`

| 参数 | 类型 | 默认值 | 说明 |
| --- | --- | --- | --- |
| `in_interface:` | String | **必填** | LAN 入接口。 |
| `out_interface:` | String | **必填** | 出接口，须与入接口不同。 |
| `source:` | String | **必填** | 源 IPv4 CIDR。 |
| `snat_to:` | String / nil | `nil` | `nil` 使用出接口地址做 masquerade。填入可路由的 IPv4 地址时使用 SNAT。 |

### 端口转发 `port_forward:`

| 参数 | 类型 | 默认值 | 说明 |
| --- | --- | --- | --- |
| `in_interface:` | String | **必填** | 外部入接口。 |
| `protocol:` | Symbol | **必填** | `:tcp`、`:udp` 或 `:tcp_udp`。 |
| `port:` | Integer | **必填** | 外部目的端口，范围为 1–65535。 |
| `destination:` | String / nil | `nil` | 限定本机的某个 IPv4 目的地址。缺省匹配经入接口到达本机任意 IPv4 地址的连接。 |
| `to_address:` | String | **必填** | 内部目标的 IPv4 字面地址。 |
| `to_port:` | Integer / nil | `nil` | 内部目标端口。缺省保留外部端口。 |

命名映射以同键整体覆盖一条规则，以同键 `nil` 撤回继承规则。键名区分合并时的类型和拼写，同名的 String/Symbol 或大小写变体报错。接口名使用 1–15 个 ASCII 字母、数字、`_`、`-` 或 `.`，排除 `.` 和 `..`。网关专属参数在主机角色下显式传入即报错，包括 `nil`。同一对入/出接口上的出网源 CIDR 不得重叠。同一入接口、协议和外部端口的转发须使用互不重叠的目的地址匹配，缺省目的地址与该组内任何地址重叠。

### 本地端口重定向 `local_redirect:`

| 参数 | 类型 | 默认值 | 说明 |
| --- | --- | --- | --- |
| `in_interface:` | String | **必填** | 接收被改写流量的 LAN 入接口。 |
| `destination:` | String | **必填** | 网关上的 IPv4 字面地址，目标服务也在该地址监听。 |
| `protocol:` | Symbol | **必填** | `:tcp`、`:udp` 或 `:tcp_udp`。 |
| `port:` | Integer | **必填** | 原目的端口，范围为 1–65535。 |
| `to_port:` | Integer | **必填** | 同一地址的新目的端口，范围为 1–65535，须与 `port:` 不同。 |
| `local_output:` | Boolean | `false` | 同时改写由网关本机发出并匹配目的地址、协议及原端口的流量。 |
| `health_timeout:` | Integer / nil | `nil` | 配置健康授权的过期时间，范围为 1–86400 秒。省略时规则持续生效，设置后每次加载规则均从未授权状态开始。 |

规则名称以 ASCII 小写字母开头，包含至多 32 个小写字母、数字或下划线。具有相同目的地址、协议和原端口的规则须使用不同入接口，且至多一条启用 `local_output:`。与 `port_forward:` 重叠的 LAN 入站匹配会在构建时被拒绝。手写 nftables 和其他防火墙中的 DNAT 规则也须避开同一匹配。

健康检查以 root 执行 `/etc/dotm-nftables/local-redirect-health enable NAME` 来授权，使用 `renew NAME` 仅续期现有授权，使用 `status NAME` 查询或 `disable NAME` 撤销。脚本从生成的规则清单获取地址和期限，仅接受配置了 `health_timeout:` 的规则名。续期用一个 nftables 事务替换已有超时集合元素，授权已过期时事务会取消。到期由内核负责，停止续期后新的流量恢复按原目的端口处理。退出码 `0` 表示完成，`renew` 和 `status` 在授权或表已不存在时返回 `1`，无效调用和 nft 错误返回 `2`。撤销已不存在的集合或授权视为完成。

`enable`、`renew` 和 `status` 可在 `NAME` 后附加探测使用的 `ADDRESS PORT`。使用这个形式时，地址须等于规则的 IPv4 目的地址，端口须等于 `to_port:`，规则须使用 `protocol: :tcp_udp`。任一不匹配即返回 `2`，原有授权状态不变。自动探测应传入这个地址及端口，以免启用同名但已改用其他监听端点的规则。

### 扩展规则

每行填写一条完整的 `add rule <族> <表> <扩展链> <规则表达式>`，空行和 `#` 注释也可用。输入过滤启用时可用 `inet dotm_filter input_extra`，转发过滤启用时可用 `inet dotm_filter forward_extra`，网关可用 `ip dotm_nat prerouting_extra` 和 `ip dotm_nat postrouting_extra`。扩展链在相应的结构化规则之后执行。每条规则及其中的引号字符串都必须在同一行结束，禁止反斜杠、分号和花括号，适合追加简单匹配、计数、限速和单条 NAT 规则。网关自定义 NAT 流量如需通过受管转发链，应同时声明相应的转发扩展规则。
<!-- #endregion params -->

## 受管资源与生效机制

### 受管资源

<!-- #region resources -->
| 资源 | 属主与权限 | 触发条件 | 说明 |
| --- | --- | --- | --- |
| `nftables` 软件包 | 由 pacman 管理 | `package:` 非空 | 提供 `nft`。 |
| `/etc/dotm-nftables.nft` | root:root，0644 | 模块启用 | 完整、自包含的事务，使用保留表 `inet dotm_filter` 和 `ip dotm_nat`。 |
| `dotm-nftables.service` | 系统管理器，root:root，0644 | 模块启用 | 持久化的 oneshot 服务，排序在 `network-pre.target` 之前。 |
| `/etc/dotm-nftables/local-redirect.nft` | root:root，0644 | `local_redirect:` 有生效规则 | 本地重定向事务，仅管理保留表 `ip dotm_local_redirect`。 |
| `/etc/dotm-nftables/local-redirect-health` | root:root，0700 | 至少一条规则配置 `health_timeout:` | 用于续期和撤销指定规则的健康授权。 |
| `dotm-nftables-local-redirect.service` | 系统管理器，root:root，0644 | `local_redirect:` 显式声明 | 有生效规则时启用并装载本地重定向表，规则全部撤回时停用此服务。 |
<!-- #endregion resources -->

### 校验与生效

<!-- #region validation -->
- 发起端校验规则结构、字面量、地址族及 NAT 匹配冲突。按规则名和端口稳定渲染，求值无需发起端安装 nft 或访问外部资源，保持构建缓存可复用。
- 目标端落盘前由 root 执行 `/usr/bin/nft -c -f %s` 检查完整配置。非法扩展规则阻断替换和重载，保留当前文件及在线规则。
- 服务启动和重载在一个 nft 事务中替换模块的表。规则文件或服务定义内容变化会触发服务重载，重载失败按 dotm 的动作状态重试。重复应用相同资源不触发重载。
- 本地重定向独立装载。重载 `dotm-nftables-local-redirect.service` 时清空该表的健康授权，重载 `dotm-nftables.service` 时保留授权。启动、撤销及超时只影响新连接跟踪流，已记录的 TCP 或 UDP 转换按内核的正常生命周期保留。验证切换时须使用新的连接或 UDP 源端口。
- 本地重定向匹配网关的本地目的地址，对 TCP 或 UDP 按声明改写端口。LAN 入站启用 `input_policy: :drop` 时，须放行健康期间改写后的端口及降级期间使用的原端口。
- 入站白名单允许回环、已建立及关联连接、ICMP 和 ICMPv6，并丢弃其他未放行的入站流量。需要 DHCP 客户端、管理连接或其他监听端口时，为相应接口和端口声明放行规则。
- 网关转发白名单只过滤 IPv4。放行已建立及关联流量、匹配出网规则的新连接，以及匹配原始连接和改写后的目标的 DNAT 流量。模块在受管转发模式下用 conntrack 标签位 127 标记自己执行的 DNAT，主机上的其他规则管理器须为 dotm 保留该位。其他 IPv4 新连接默认丢弃。调用方负责 IP 地址、路由和 `net.ipv4.ip_forward`。
- 模块加载、重载和停止只操作保留表。其他基础链仍会影响数据包结果，现有的 drop 策略也能拦截本模块允许的流量。
- Arch LiveCD 安装时在隔离的网络命名空间使用 `nft -c` 校验暂存规则，通过后写入配置并持久化启用。重载动作记为跳过，nftables 服务按正常启动次序加载规则。健康开关使用超时集合和 `destroy element`，需要目标端内核及 nft 支持。

<!-- #endregion validation -->

## 安全边界、备份与撤回

<!-- #region withdrawal -->
首次覆盖相同路径的现有普通文件时，dotm 按通用规则保留覆盖前的备份。先核对保留表名以及现有服务是否会全局清表，并备份当前规则集和原有管理方式。

1. 单项撤回时删除该条规则，或以相同键设为 `nil` 取消继承。移除最后一条本地重定向时，先应用显式空映射 `local_redirect: {}` 或将所有继承键设为 `nil`，并保留删除候选。确认服务已停用且重定向表已经卸载后，再省略该参数并清理候选文件。应用后用新连接验证。已建立连接可能继续使用原连接跟踪映射。
2. 整模块撤回前，从有备用管理路径的目标机停止并禁用已启用的 `dotm-nftables.service` 和 `dotm-nftables-local-redirect.service`，核对保留表已撤回。随后移除模块调用，预览并确认删除受管文件。若不再需要 IPv4 转发，按主机迁移方案另行恢复 sysctl 的持久化及当前值。
3. 恢复接管前的配置时，按预览和备份记录恢复原文件、原服务启用状态及先前由其他服务加载的规则。先用 `nft -c -f` 检查待恢复的规则文件，再按原方案载入。
4. 首次接管或迁移前确认管理接口、实际 SSH 端口及源地址，保留控制台入口和当前会话。应用后，从管理端重建独立 SSH 连接并测试预期放行及阻断路径，再结束原会话。
<!-- #endregion withdrawal -->
