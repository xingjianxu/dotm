# `network/dnsmasq` 内置模块

## 定位与作用域

`scope :system`。同一主机的声明汇总成一份 `/etc/dnsmasq.conf`，复用 Arch 软件包的 `dnsmasq.service`。`:dns` 提供 DNS 转发、缓存和本地记录。`:router` 还为直连网段提供 DHCPv4、IPv6 路由通告（RA）及按需启用的 DHCPv6。

~~~ruby
use_module "network/dnsmasq", hosts: { "printer.home.arpa" => "192.168.40.10" }
~~~

[内置配置单元设计与实现原则](../builtin.md) · [dnsmasq 上游手册](https://thekelleys.org.uk/dnsmasq/docs/dnsmasq-man.html) · [Issue #143](https://github.com/xingjianxu/dotm/issues/143) · [Issue #273](https://github.com/xingjianxu/dotm/issues/273)

## 参数与逃生舱

<!-- #region params -->

| 参数 | 类型 | 默认值 | 说明 |
| --- | --- | --- | --- |
| `role:` | Symbol | `:dns` | `:dns` 提供 DNS 服务，`:router` 同时按地址池提供 DHCP 或 RA。 |
| `package:` | String / nil | `"dnsmasq"` | Arch 官方包。传 `nil` 跳过包安装，目标机须已有兼容的 `/usr/bin/dnsmasq` 和 `dnsmasq.service`。 |
| `interfaces:` | String / `Array<String>` / nil | `nil`（回环） | `[:dns]` 单个接口名或非空列表。默认只接受回环查询。显式指定接口时也保留回环。 |
| `upstreams:` | String / `Array<String>` / nil | `nil` | 传 IPv4、IPv6 字面地址或非空地址列表时，生成 `no-resolv` 并使用指定上游。与 `resolv_file:` 二选一，两项均省略时读取目标机的 `/etc/resolv.conf`。 |
| `resolv_file:` | String / nil | `nil` | 指定存放动态上游的 resolv.conf 格式文件。使用至少含一层目录的绝对路径，例如 PPPoE 模块导出的 `module_output("network/pppoe", :dns_resolv_file)`（默认 `"/run/dotm-pppoe-dns.conf"`）。路径分量使用 ASCII 字母、数字、下划线、点或连字符，排除 `.` 和 `..`。 |
| `cache_size:` | Integer / nil | `40960` | DNS 缓存中的记录数，范围 `0..5000000`。使用 `0` 禁用缓存，显式传 `nil` 时不写入 `cache-size` 并沿用 dnsmasq 默认值。 |
| `forward_zones:` | Hash | `{}` | **`by_key`** 按域名后缀字符串合并。每个后缀指向一个上游 IP 或非空列表。该域与子域的查询转给匹配的上游，更具体的后缀优先。 |
| `hosts:` | Hash | `{}` | **`by_key`** 按主机名字符串合并。每个名称指向一个 IP 或非空列表，可同时返回 A 和 AAAA 记录。 |
| `pools:` | Hash | `{}` | **`by_key`** `[:router]` 按逻辑名称合并地址池。路由器最终至少保留一个池。 |
| `dhcp_authoritative:` | Boolean | `false` | `[:router]` 让 dnsmasq 作为本网段的权威 DHCP 服务器。确认这些网络上的 DHCP 都由此实例提供后再启用。 |
| `domain:` | String / nil | `nil` | `[:router]` DHCP 使用的 DNS 域，例如 `"lan"`。dnsmasq 将该后缀加到获得租约的非限定主机名。 |
| `domain_search:` | String / `Array<String>` / nil | `nil` | `[:router]` DHCPv4 option 119 的搜索域，按声明顺序下发。 |
| `extra_config:` | String / `Array<String>` / nil | `nil` | 在生成配置末尾追加扩展行。允许的指令见下文。 |

同名池、主机记录或分域上游由主机按同键整体替换，用同键 `nil` 撤回继承项。跨层使用原键的类型和拼写，大小写变体及同名 String/Symbol 键会报错。域名和主机名使用 ASCII 字符，每个标签最长 63 字节，全名最长 253 字节。角色专属参数在另一角色下显式传入即报错，包括 `nil`。

### 地址池

| 参数 | 类型 | 默认值 | 说明 |
| --- | --- | --- | --- |
| `interface:` | String / Symbol / nil | `nil` | 具名接口如 `"br0"`。省略、`nil` 和 Symbol `:"*"` 等价，均表示通配接口。 |
| `ipv4:` | Hash | 省略 | 在该池提供 DHCPv4。每个池至少提供 `ipv4:`、`ipv6:` 之一。 |
| `ipv6:` | Hash | 省略 | 在该池提供 IPv6 路由通告，可同时提供无状态或有状态 DHCPv6。 |

池名只用于跨 feature 合并与主机裁决。例如，名为 `:office` 的池可使用 `interface: "br0"`。具名接口使用 1–15 个 ASCII 字母、数字、下划线、点或连字符，排除 `.` 和 `..`。池的接口名还须避开 dnsmasq 已占用的标签 `known`、`known-othernet`、`bootp`、`dhcpv6`、`cpewan-id`。具名池只向所选接口提供该池的服务。固定子网池还须与请求到达的网络匹配；省略接口时，每个直连网段仍只获得与本网段匹配的地址。在多网口路由器上，所有池均具名时，DNS 接受所选接口及回环查询。出现通配池时，DNS 使用 `local-service=net`，向服务器的直连子网提供解析，这也包括 WAN 上的直连邻居。

### DHCPv4

| 参数 | 类型 | 默认值 | 说明 |
| --- | --- | --- | --- |
| `subnet:` | String | **必填** | IPv4 网络地址和前缀长度，如 `"192.168.40.0/24"`。目标机须已在相应网段配置接口地址。 |
| `start:` | String | **必填** | 动态租约起始 IPv4 地址，须位于本子网。 |
| `end:` | String | **必填** | 动态租约末尾 IPv4 地址，须位于本子网且不小于起始地址。 |
| `lease_time:` | String / Symbol / nil | `nil` | 租期，例如 `"24h"`。时长由十进制整数与 `s`、`m`、`h`、`d` 或 `w` 构成，折合 120 到 2147483647 秒。用 `:infinite` 指定无限租期。省略时使用 dnsmasq 默认值。 |
| `gateway:` | String / nil | `nil` | 通过 DHCPv4 option 3 下发的同子网网关 IPv4 地址。 |
| `dns_servers:` | String / `Array<String>` / nil | `nil` | 通过 DHCPv4 option 6 下发的 IPv4 DNS 地址。列表按声明顺序下发。 |
| `reservations:` | Hash | `{}` | 以客户端以太网 MAC 地址为键。值可为固定 IPv4 地址，例如 `"192.168.40.10"`，或为带主机名的 `{ address: "192.168.40.10", hostname: "printer" }`。 |

网关和 DNS 选项跟随客户端实际获得地址的池，同一接口上的多个子网可各自配置。省略这两项时使用 dnsmasq 的默认 DHCP 行为。

保留地址可以位于动态范围以外，各项须使用不同的保留 IP 和主机名。主机名使用单个 DNS 标签，避开 `ignore`、`infinite`、纯数字和形如 `24h` 的租期。对前缀长度不大于 30 的子网，动态地址、保留地址和网关均排除网络地址和广播地址。可能作用于同一接口的池不得声明重叠的动态范围，也不得在重叠子网中为同一 MAC 声明两个保留地址。

### IPv6 前缀与通告

| 参数 | 类型 | 默认值 | 说明 |
| --- | --- | --- | --- |
| `prefix:` | String / Symbol | **必填** | 固定 IPv6 网络前缀，如 `"fd40:1::/64"`；或 `:interface`，用 dnsmasq 的 `constructor` 从接口上的合格地址构造 /64。 |
| `mode:` | Symbol | **必填** | `:ra_only` 仅发送 RA；`:stateless` 由客户端用 SLAAC 生成地址，DHCPv6 提供其他配置信息；`:stateful` 同时发送 RA 并分配 DHCPv6 租约。 |
| `start:` | String | 有状态必填 | `:stateful` 的起始地址。固定前缀使用对应前缀内的完整 IPv6 地址，`:interface` 使用低 64 位偏移，如 `"::100"`。全零偏移为子网路由器任播地址，不能分配给客户端。 |
| `end:` | String | 有状态必填 | `:stateful` 的结束地址，与 `start:` 使用同一形式。其余两种模式均省略这两个字段。 |

具名池使用固定 /64 时，所有生效的池都必须显式指定同一个接口。dnsmasq 按链路前缀选择 RA，模块借助服务的单接口监听保证通告范围。任一其他池省略接口、指定 `nil`、`:"*"` 或另一个接口时，构建报错。此规则涵盖仅提供 IPv4 的其他池，以及三种 IPv6 模式。检查在主机合并参数和撤回条目后执行。

固定前缀须配置在服务接口上，站点重新编号时须更新声明。固定前缀池本身省略接口即可按链路匹配该 /64。需要按接口跟随前缀时，使用 `prefix: :interface`，由网络管理器为每条二层链路配置独立的 /64；dnsmasq 根据合格的接口地址构造范围，并随地址变更弃用旧范围。接口地址、前缀委派及转发由网关的网络配置提供。

两个 IPv6 池可能作用于同一接口时，构建阶段会检查地址范围是否重叠。若其中一个使用 `:interface`，运行时构造出的 /64 也可能与固定前缀相同，因此按地址低 64 位的偏移区间比较。例如固定池中的 `fd40:1::100` 到 `fd40:1::1ff` 与动态池中的 `::180` 到 `::200` 重叠，构建报错。仅 RA 或无状态模式按整个 /64 参与检查。

### 扩展指令

接受空行、`#` 注释，以及 `log-queries`（可带 `=extra` 或 `=proto`）、`log-dhcp`、`local-ttl=秒数`、`neg-ttl=秒数`，例如 `extra_config: ["log-dhcp", "local-ttl=60"]`。TTL 的值由目标端 dnsmasq 进行原生校验。配置导入、可执行脚本、监听接口、地址池和上游等受管选项均不接受扩展覆盖。

<!-- #endregion params -->

## 受管资源与生效机制

### 受管资源

<!-- #region resources -->

| 资源 | 属主与权限 | 触发条件 | 说明 |
| --- | --- | --- | --- |
| `dnsmasq` 软件包 | pacman 管理 | `package: "dnsmasq"` | 提供 DNS、DHCP、RA 程序和原生 systemd 服务。 |
| `/etc/dnsmasq.conf` | `root:root 0644` | 启用模块 | 完整接管原生主配置，固定写入 `bind-dynamic`，统一限定 DNS 监听和地址池范围。 |
| `dnsmasq.service` | 发行版软件包管理 | 启用模块 | 由 dotm 启用原生服务。通过 `restart_on: ["/etc/dnsmasq.conf"]` 在主配置内容变化时重启服务。 |

<!-- #endregion resources -->

### 校验与生效

<!-- #region validation -->

- 两种角色均以 `:dnsmasq` 登记固定 DNS 端口 `53`。离线检查按整台主机判重，监听地址或协议不同也会冲突。DHCP 与 RA 的实际网络环境仍需另行核对。
- 发起端检查角色、地址与地址族、地址池范围、键冲突及扩展指令。声明生成确定性配置，发起端无需安装 dnsmasq，构建可复用缓存。
- 全新 Arch 目标有两种首装路径。可先单独应用 `packages "dnsmasq"`，再加入模块并预览接管。也可直接应用模块。首次 `apply` 安装软件包后，pacman 会创建预览时尚不存在的 `/etc/dnsmasq.conf`，dotm 报 `an unplanned ordinary file would require a backup` 并停止，保留包自带配置。此时重新执行 `plan` 核对备份路径和差异，再执行 `apply`，即可备份并接管该文件。
- 目标端写入前执行 `/usr/bin/dnsmasq --test -C %s`，其中 `%s` 是同目录暂存文件。语法错误会阻断发布、首次覆盖备份及本次配置重启，原文件继续使用。预览不会执行此命令。
- 原生校验只检查语法。应用前核对接口地址及现有 DNS、DHCP 和 RA 服务，避免抢占端口或在同一链路重复分配地址。实际启动、客户端租约和通告须在目标网段核验。
- `resolv_file:` 的父目录须在服务启动前存在。文件可由 PPPoE 等服务稍后发布。上游首次发布前仍可使用本地 DNS 和 DHCP。dnsmasq 监视文件的发布和替换，变更后用新域名查询核对上游，旧的 DNS 缓存仍按 TTL 过期。
- 相同配置再次成功应用时，服务保持运行，无需重启。服务启动或重启失败时查看 `journalctl -u dnsmasq.service`，修正后重新应用。
- Arch LiveCD 安装时使用 `dnsmasq --test` 校验暂存配置并持久化启用。重启动作记为跳过，服务开机加载。

<!-- #endregion validation -->

## 安全边界、备份与撤回

<!-- #region withdrawal -->

首次覆盖已有文件前，dotm 按预览提示原位备份，如 `/etc/dnsmasq.conf.bak`。接管前核对旧配置的 `conf-file`、`conf-dir`、现有地址池和静态租约，并分别用 `systemctl is-active dnsmasq.service` 和 `systemctl is-enabled dnsmasq.service` 记录原运行状态及开机启用状态。模块接管整份配置，旧配置包含的文件须先评估并迁移其必要设置。DHCP 租约数据库由 dnsmasq 管理，例如 `/var/lib/misc/dnsmasq.leases`。

1. 撤回单项时，移除对应声明，或在主机用同键 `nil` 撤回继承的记录、分域或整池。撤回 `resolv_file:` 前，确认恢复的上游适用当前系统解析配置。预览并应用后，用新查询或新租约核验。已发出的租约可能继续有效至释放或到期。
2. 撤回整模块时，移除最后一次引用，预览并应用，在文件撤回提示中选择保留主配置。软件包仍保留。按接管前记录安排服务的启停。
3. 恢复接管前配置时，按实际备份路径先校验原件，再恢复到 `/etc/dnsmasq.conf`。执行 `dnsmasq --test -C /etc/dnsmasq.conf`。按先前记录分别恢复服务的两项状态。开机原为 `enabled` 或 `disabled` 时，分别执行 `systemctl enable dnsmasq.service` 或 `systemctl disable dnsmasq.service`。接管前正在运行时执行 `systemctl restart dnsmasq.service` 读取原配置，原先停止时执行 `systemctl stop dnsmasq.service`。
4. 从每个受影响的网段核对实际 DNS 应答、租约、IPv6 通告及客户端默认路由。经本机网关远程维护时保留控制台或独立管理链路，确认替代 DNS、DHCP 与路由可用后再切换客户端。

<!-- #endregion withdrawal -->
