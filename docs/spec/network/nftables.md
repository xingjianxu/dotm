# `network/nftables` 防火墙与 IPv4 NAT

## 定位与作用域

系统级模块，每台 Arch 主机一个实例。普通主机使用 `:host` 管理入站过滤。网关使用 `:gateway` 管理 IPv4 地址转换及转发过滤，可同时启用主机入站过滤。多个 feature 可分别声明规则，主机按名称裁决。规则使用 dotm 专用表，由 Arch 的 `nftables.service` 或主机现有规则管理器加载。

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
| `package:` | String / nil | `"nftables"` | Arch 官方包。传 `nil` 跳过安装，目标机须提供 `/usr/bin/nft` 和支持 `destroy table` 的内核，默认加载方式还需要兼容的 `nftables.service`。 |
| `loader:` | Symbol | `:systemd` | `:systemd` 管理完整的 `/etc/nftables.conf`，使用 Arch 原生单元加载。`:external` 生成可由现有规则管理器显式引用的片段，将基础规则的加载时机交给该管理器。 |
| `input_policy:` | Symbol | `:unmanaged` | `[:gateway]` `:drop` 启用主机入站白名单。`:unmanaged` 由已有输入策略处理。 |
| `forward_policy:` | Symbol | `:drop` | `[:gateway]` `:drop` 限制 IPv4 转发到已声明 NAT 流量。`:unmanaged` 由已有防火墙处理转发。 |
| `allow_input:` | Hash | `{}` | **`by_key`** 双栈入站放行规则。网关须启用 `input_policy: :drop`。 |
| `source_nat:` | Hash | `{}` | **`by_key`** `[:gateway]` 按名称声明接口间 IPv4 转发与源地址转换。 |
| `port_forward:` | Hash | `{}` | **`by_key`** `[:gateway]` 按名称声明 IPv4 入站端口转发。 |
| `local_redirect:` | Hash | `{}` | **`by_key`** `[:gateway]` 将发往网关指定 IPv4 地址的流量改写到该地址的另一端口。 |
| `mss_clamp:` | String / `Array<String>` / nil | `nil` | **`set`** `[:gateway]` 在转发流量进入 `priority mangle` 时，按路由 MTU 双向钳制指定接口上的 TCP MSS。 |
| `extra_config:` | String / `Array<String>` / nil | `nil` | 追加到生成的基础规则末尾的注释、空行和受控扩展规则。 |

### 入站放行 `allow_input:`

| 参数 | 类型 | 默认值 | 说明 |
| --- | --- | --- | --- |
| `protocol:` | Symbol | **必填** | `:tcp`、`:udp` 或 `:tcp_udp`。 |
| `ports:` | Integer / `Array<Integer>` | **必填** | 单个或非空列表，范围为 1–65535，排序去重。 |
| `interface:` | String / nil | `nil` | 限定入接口。 |
| `source:` | String / nil | `nil` | 限定 IPv4 或 IPv6 字面地址与可选 CIDR。 |

### 接口间转发与源地址转换 `source_nat:`

| 参数 | 类型 | 默认值 | 说明 |
| --- | --- | --- | --- |
| `in_interface:` | String | **必填** | 发起连接一侧的入接口。 |
| `out_interface:` | String | **必填** | 出接口，须与入接口不同。 |
| `source:` | String / nil | `nil` | 源 IPv4 字面地址或 CIDR。省略或传 `nil` 时匹配任意 IPv4 源地址。 |
| `destination:` | String / nil | `nil` | 目的 IPv4 字面地址或 CIDR。省略或传 `nil` 时匹配任意 IPv4 目的地址。 |
| `snat_to:` | String / nil | `nil` | `nil` 使用出接口地址做 masquerade。填入可路由的 IPv4 地址时使用 SNAT。 |

仅指定接口时，规则匹配该方向经路由选中出接口的所有 IPv4 转发流量。两个地址条件同时生效，CIDR 按网络地址规范化，`/0` 匹配任意 IPv4 地址。受管转发链放行匹配的新连接和已建立或关联的回包。允许反向发起新连接需另外声明反向规则。设置 `forward_policy: :unmanaged` 时，转发过滤交给已有防火墙，模块仍生成源地址转换规则。

同一对入、出接口上，两条规则的源地址范围和目的地址范围同时重叠时会报错。任意 IPv4 地址与该维度内的所有范围重叠。

### 端口转发 `port_forward:`

| 参数 | 类型 | 默认值 | 说明 |
| --- | --- | --- | --- |
| `in_interface:` | String | **必填** | 外部入接口。 |
| `protocol:` | Symbol | **必填** | `:tcp`、`:udp` 或 `:tcp_udp`。 |
| `port:` | Integer | **必填** | 外部目的端口，范围为 1–65535。 |
| `destination:` | String / nil | `nil` | 限定本机的某个 IPv4 目的地址。缺省匹配经入接口到达本机任意 IPv4 地址的连接。 |
| `to_address:` | String | **必填** | 内部目标的 IPv4 字面地址。 |
| `to_port:` | Integer / nil | `nil` | 内部目标端口。缺省保留外部端口。 |

命名映射以同键整体覆盖一条规则，以同键 `nil` 撤回继承规则。键名区分合并时的类型和拼写，同名的 String/Symbol 或大小写变体报错。接口名使用 1–15 个 ASCII 字母、数字、`_`、`-` 或 `.`，排除 `.` 和 `..`。网关专属参数在主机角色下显式传入即报错，包括 `nil`。同一入接口、协议和外部端口的转发须使用互不重叠的目的地址匹配，缺省目的地址与该组内任何地址重叠。

### 本地端口重定向 `local_redirect:`

| 参数 | 类型 | 默认值 | 说明 |
| --- | --- | --- | --- |
| `in_interface:` | String | **必填** | 接收被改写流量的 LAN 入接口。 |
| `destination:` | String | **必填** | 网关上的 IPv4 字面地址，目标服务也在该地址监听。 |
| `protocol:` | Symbol | **必填** | `:tcp`、`:udp` 或 `:tcp_udp`。 |
| `port:` | Integer | **必填** | 原目的端口，范围为 1–65535。 |
| `to_port:` | Integer | **必填** | 同一地址的新目的端口，范围为 1–65535，须与 `port:` 不同。 |
| `local_output:` | Boolean | `false` | 同时改写由网关本机发出并匹配目的地址、协议及原端口的流量。 |

规则名称以 ASCII 小写字母开头，包含至多 32 个小写字母、数字或下划线。具有相同目的地址、协议和原端口的规则须使用不同入接口，且至多一条启用 `local_output:`。与 `port_forward:` 重叠的 LAN 入站匹配会在构建时被拒绝。手写 nftables 和其他防火墙中的 DNAT 规则也须避开同一匹配。

本地重定向规则直接并入 `ip dotm_nat` 表内的 `local_redirect_prerouting`（及启用 `local_output: true` 时的 `local_redirect_output`）链，随主配置或外部片段一同加载生效。

### TCP MSS 钳制 `mss_clamp:`

`mss_clamp:` 仅在 `role: :gateway` 下可用（主机角色显式传入包括 `nil` 时报错），按集合合并（`merge: :set`）：接受单个字面 Linux 接口名、非空无重复接口名数组或 `nil`（不启用）。每个接口名须为 1–15 个 ASCII 字母、数字、`_`、`-` 或 `.`（排除 `.` 和 `..`）。启用后，模块在保留表 `inet dotm_filter` 内生成 `chain forward_mangle`（`type filter hook forward priority mangle; policy accept;`），按排序后的接口顺序分别写入双向规则：`iifname "<iface>" tcp flags syn / syn,rst tcp option maxseg size set rt mtu` 与 `oifname "<iface>" tcp flags syn / syn,rst tcp option maxseg size set rt mtu`。该链位于 `priority mangle`（早于过滤链的 `accept` 规则），同时覆盖 IPv4 与 IPv6 转发的 SYN/SYN-ACK 报文，且不受 `forward_policy: :unmanaged` 影响。

### 扩展规则

每行填写一条完整的 `add rule <族> <表> <扩展链> <规则表达式>`，空行和 `#` 注释也可用。输入过滤启用时可用 `inet dotm_filter input_extra`，转发过滤启用时可用 `inet dotm_filter forward_extra`，网关可用 `ip dotm_nat prerouting_extra` 和 `ip dotm_nat postrouting_extra`。扩展链在相应的结构化规则之后执行。每条规则及其中的引号字符串都必须在同一行结束，禁止反斜杠、分号和花括号，适合追加简单匹配、计数、限速和单条 NAT 规则。网关自定义 NAT 流量如需通过受管转发链，应同时声明相应的转发扩展规则。
<!-- #endregion params -->

## 受管资源与生效机制

### 受管资源

<!-- #region resources -->
| 资源 | 属主与权限 | 触发条件 | 说明 |
| --- | --- | --- | --- |
| `nftables` 软件包 | 由 pacman 管理 | `package:` 非空 | 提供 `nft` 和 Arch 原生加载单元。 |
| `/etc/nftables.conf` | root:root，0644 | `loader: :systemd` | 完整的原生主配置，使用保留表 `inet dotm_filter`（含可选 `forward_mangle` 链）和 `ip dotm_nat`（含静态 `local_redirect:` 链）。 |
| `/etc/systemd/system/nftables.service.d/50-dotm-config.conf` | 系统管理器，root:root，0644 | `loader: :systemd` | 为 Arch 原生 `Type=oneshot` 单元补充 `RemainAfterExit=yes` 与 `ExecReload`，启用运行态重载并沿用包提供的启动命令和顺序。 |
| `/etc/nftables.d/50-dotm.nft` | root:root，0644 | `loader: :external` | 自包含的规则片段，使用同一组保留表（含可选 `forward_mangle` 与静态 `local_redirect:` 链）。由现有规则管理器引用及加载。 |
<!-- #endregion resources -->

### 校验与生效

<!-- #region validation -->
- 发起端校验规则结构、字面量、地址族及 NAT 匹配冲突。按规则名和端口稳定渲染，求值无需发起端安装 nft 或访问外部资源，保持构建缓存可复用。
- 普通应用首次接管尚未安装 nftables 的主机时，可以先单独应用 `packages "nftables"`，再加入模块并预览。若直接应用模块，pacman 会安装软件包并写入原先不存在的 `/etc/nftables.conf`。默认加载方式此时报告 `an unplanned ordinary file would require a backup` 并停止，保留包自带配置。重新执行 `plan` 核对备份路径和差异，再执行 `apply` 备份并接管。
- 目标端落盘前由 root 执行 `/usr/bin/nft -c -f %s` 检查完整候选主配置或独立规则片段。非法扩展规则阻断替换和重载，保留当前文件及在线规则。
- 默认由 `nftables.service` 在开机和即时启动时读取原生主配置。该单元使用发行版提供的 `ExecStart`。本地最小 drop-in 增加 `RemainAfterExit=yes` 和 `ExecReload=/usr/bin/nft -f /etc/nftables.conf`，使包的 oneshot 单元能够运行态重载。模块通过 `systemd.enable "nftables.service", reload_on: [...]` 监听主配置与 drop-in；任一文件内容变化后，由 dotm 内建触发执行 `systemctl reload nftables.service`，在一次事务中替换保留表。重载失败按 dotm 的待重试队列恢复，重复应用相同资源不触发重载。Arch 的 `fail2ban.service` 声明了对 `nftables.service` 的 `PartOf=`，使用重载而非重启可避免连带影响，停止或重启 nftables 前须核对这种依赖。
- 外部加载方式由管理员在既有规则入口使用 `include "/etc/nftables.d/50-dotm.nft"`，运行该管理器的完整配置检查、首次加载和后续重载。应用只验证和更新片段，规则继续由当前管理器负责加载。该管理器须将片段作为保留表的唯一来源，且不得全局清表。
- 本地重定向规则直接写入 `ip dotm_nat` 表，在加载或重载规则时生效。规则变更或撤回只影响新连接跟踪流，已记录的 TCP 或 UDP 转换按内核的正常生命周期保留。验证切换时使用新的连接或 UDP 源端口。
- 启用 `mss_clamp:` 后，`inet dotm_filter` 包含 `forward_mangle` 链。入站与转发策略均为 `:unmanaged` 时，该表仅含这条链。若仅将转发策略设为 `:unmanaged`，同时保留 `input_policy: :drop`，该表还包含 `input` 和 `input_extra` 链。撤回 `mss_clamp:` 或切换回主机角色后，事务开头的 `destroy table inet dotm_filter` 会一并移除 `forward_mangle`。
- 本地重定向匹配网关的本地目的地址，对 TCP 或 UDP 按声明改写端口。LAN 入站启用 `input_policy: :drop` 时，须放行改写后的目标端口；若计划撤回重定向，也应核对原目的端口的放行规则。
- 入站白名单允许回环、已建立及关联连接、ICMP 和 ICMPv6，并丢弃其他未放行的入站流量。需要 DHCP 客户端、管理连接或其他监听端口时，为相应接口和端口声明放行规则。
- 网关转发白名单只过滤 IPv4。放行已建立及关联流量、匹配源地址转换规则的新连接，以及匹配原始连接和改写后的目标的 DNAT 流量。模块在受管转发模式下用 conntrack 标签位 127 标记自己执行的 DNAT，主机上的其他规则管理器须为 dotm 保留该位。其他 IPv4 新连接默认丢弃。调用方负责 IP 地址、路由和 `net.ipv4.ip_forward`。
- 模块加载和重载只操作保留表。停止包单元后保留表仍由内核保留。其他基础链仍会影响数据包结果，现有的 drop 策略也能拦截本模块允许的流量。
- Arch LiveCD 安装先完成目标根内的软件包事务，再预检并应用配置。包自带配置在预检时已可见，由安装过程按常规规则备份和接管。安装时在隔离的网络命名空间使用 `nft -c` 校验暂存规则，通过后写入配置并持久化启用 `nftables.service`。内建的 `reload_on:` 触发在安装阶段记为跳过，启用的单元开机后按正常顺序加载规则。
<!-- #endregion validation -->

## 安全边界、备份与撤回

<!-- #region withdrawal -->
默认加载方式接管完整主配置。预览会列出对已有文件的首次替换和预计原位备份路径，应用按通用规则保留原件。接管前核对原有 `include`、保留表名称和当前服务是否会全局清表，并备份当前规则集和原有管理方式。由其他管理器维护的主机配置适用外部加载方式。

1. 单项撤回时删除规则，或以相同键设为 `nil` 取消继承；撤回 `mss_clamp:` 时移除该参数或设为 `nil`。默认加载方式在主配置更新后由 `reload_on:` 自动重载；外部方式由现有管理器重载片段。应用后用新连接验证，已建立连接可能继续使用原连接跟踪映射。
2. 整模块撤回前，保留独立管理路径。默认方式用 `systemctl disable nftables.service` 取消本模块设置的开机启用状态，再按原有管理方案决定是否停止单元。外部方式从管理器配置中移除 dotm 片段的引用。使用 `nft 'destroy table inet dotm_filter; destroy table ip dotm_nat'` 显式撤回保留表。随后移除模块调用，预览并处理受管文件（主配置、drop-in 或外部片段）的删除候选。若不再需要 IPv4 转发，按主机迁移方案恢复 sysctl 的持久化及当前值。
3. 恢复接管前的配置时，按预览和备份记录恢复原文件、原服务启用状态及先前由其他服务加载的规则。先用 `nft -c -f` 检查待恢复的规则文件，再按原方案载入。
4. 首次接管或迁移前确认管理接口、实际 SSH 端口及源地址，保留控制台入口和当前会话。检查内核中已有的基础链，例如此前由 Arch 示例配置加载的 `inet filter`，并按其原管理方式交接或撤回。应用后，从管理端重建独立 SSH 连接并测试预期放行及阻断路径，再结束原会话。
<!-- #endregion withdrawal -->
