# `network/pppoe` 内置模块

## 定位与作用域

`scope :system`。每台 Arch 主机的有效声明合并为一个实例，管理一条 PPPoE 宽带线路。模块复用 Arch `ppp` 软件包原生的 PPPoE 插件、`ppp@.service` 模板服务（原生 `Type=notify`）与原生 DNS 钩子，维护独立拨号配置和最小承载接口就绪 drop-in，并支持显式启用 DHCPv6-PD。

~~~ruby
use_module "network/pppoe",
  interface: "enp1s0",
  username: "example@isp",
  password_secret: "@/secrets/broadband.password.age"
~~~

[内置配置单元设计与实现原则](../builtin.md) · [Arch ppp 软件包](https://archlinux.org/packages/core/x86_64/ppp/) · [pppd 手册](https://man.archlinux.org/man/pppd.8.en) · [dhcpcd 配置手册](https://man.archlinux.org/man/dhcpcd.conf.5.en) · [Issue #260](https://github.com/xingjianxu/dotm/issues/260) · [Issue #266](https://github.com/xingjianxu/dotm/issues/266) · [Issue #345](https://github.com/xingjianxu/dotm/issues/345) · [Issue #351](https://github.com/xingjianxu/dotm/issues/351) · [Issue #359](https://github.com/xingjianxu/dotm/issues/359) · [Issue #490](https://github.com/xingjianxu/dotm/issues/490)

## 参数与逃生舱

<!-- #region params -->

| 参数 | 类型 | 默认值 | 说明 |
| --- | --- | --- | --- |
| `package:` | String / nil | `"ppp"` | Arch 官方包。默认同时安装 `ppp`、`iproute2` 和 `util-linux`。传 `nil` 跳过整组包声明，目标机须自行提供 PPP 拨号、系统服务和校验所用的工具。 |
| `name:` | String | `"pppoe"` | 原生拨号配置名与 `ppp@<name>.service` 实例名，对应 `/etc/ppp/peers/<name>` 与 `ipparam <name>`。 |
| `interface:` | String | **必填** | 承载 PPPoE 的已有以太网或 VLAN 接口，如 `"enp1s0"` 或 `"enp1s0.35"`。同时导出模块输出 `:interface`。 |
| `ifname:` | String | `"ppp0"` | PPP 虚拟接口名，不可与承载接口或已有接口重名。同时导出模块输出 `:ifname`。 |
| `username:` | String / nil | 与 `username_secret:` 二选一 | 运营商提供的账号，写入 `user` 指令。 |
| `username_secret:` | String / nil | 与 `username:` 二选一 | 账号的密文路径，支持相对 `.age` 路径或 `@/` 工作区路径。 |
| `password_secret:` | String | **必填** | 密码的密文路径，支持相对 `.age` 路径或 `@/` 工作区路径。解密后写入 `password` 指令。 |
| `enabled:` | Boolean | `true` | 开机自动拨号并在普通应用时确保服务运行。设为 `false` 后停止服务并关闭自启，保留配置供手动启动。 |
| `restart_on_change:` | Boolean | `false` | 拨号文件或实例 drop-in 内容变化时通过 `systemd.enable(..., try_restart_on:)` 自动执行 `systemctl try-restart` 重拨。默认由服务下次启动时读取配置。 |
| `mtu:` / `mru:` | Integer | `1492` | PPP 发包上限和接收协商上限，范围 `128..1500`。启用 IPv6 时须至少为 1280。使用 1500 还需承载链路及运营商支持。`mtu:` 同时导出模块输出 `:mtu`。 |
| `auth:` | Symbol | `:auto` | 由接入端协商，或显式选用 `:pap`、`:chap`、`:mschap`、`:mschap_v2`。此处控制本机向接入端认证的协议。 |
| `persist:` | Boolean | `true` | 连接失败或断开后由 pppd 重拨。 |
| `holdoff:` | Integer | `10` | pppd 重拨等待时间，单位为秒。 |
| `maxfail:` | Integer | `0` | pppd 连续拨号失败退出的阈值，`0` 表示不限次数。 |
| `lcp_echo_interval:` | Integer | `30` | LCP Echo 探测间隔，单位为秒。 |
| `lcp_echo_failure:` | Integer | `4` | 连续未收到响应后判定掉线的次数。 |
| `lcp_echo_adaptive:` | Boolean | `true` | 已收到对端流量时减少 LCP Echo 探测。 |
| `service_name:` | String / nil | `nil` | 按运营商要求填写 PPPoE 服务名。省略时允许通配服务。 |
| `ac_name:` | String / nil | `nil` | 按运营商要求指定接入集中器名称。 |
| `padi_timeout:` | Integer | `5` | PPPoE 发现的初始超时，范围 `1..60` 秒。 |
| `padi_attempts:` | Integer | `3` | PPPoE 发现的尝试次数，范围 `1..5`。 |
| `default_route:` | Boolean | `true` | 拨号后申请 IPv4 默认路由。 |
| `route_metric:` | Integer | `600` | PPP 默认路由的优先级，值越小越优先。已有路由保留，默认不抢占同优先级路由。仅在 `default_route: true` 时生效。 |
| `use_peer_dns:` | Symbol / Boolean | `:none` | `:system`（兼容 `true`）写入 `usepeerdns`，直接沿用 Arch `ppp` 原生钩子将对端 DNS 交给系统解析器；`:file` 同时写入 `usepeerdns` 与 `noresolvconf`，通过两个最小原生钩子将对端 IPv4 DNS 原子写入 `/run/dotm-<name>-dns.conf`（默认 `/run/dotm-pppoe-dns.conf`），并导出模块输出 `:dns_resolv_file` 供 `network/dnsmasq` 的 `resolv_file: module_output("network/pppoe", :dns_resolv_file)` 读取；`:none`（兼容 `false`）写入 `noresolvconf`，忽略对端 DNS。 |
| `ipv6:` | Boolean | `true` | 启用或关闭拨号文件中的 IPv6CP 开关（`+ipv6` 或 `noipv6`）。 |
| `dhcpv6_pd:` | Hash / nil | `nil` | 为指定 LAN 申请和分配委派前缀。须启用 `ipv6:`，字段及生命周期见下文。 |
| `extra_config:` | String / `Array<String>` / nil | `nil` | 采用普通参数覆盖规则。单行或多行文本按声明顺序追加到拨号配置末尾，具体范围见下文。 |

账号和密码使用 UTF-8，长度为 1–255 字节，禁止控制字符。敏感项在目标端去除尾随 CR/LF 后检查并转义。密码和按敏感项录入的账号在工作区保存为密文，声明引用密文路径。`holdoff:`、`maxfail:`、两项 LCP 探测整数和 `route_metric:` 的范围均为 `0..2147483647`。非零的 `lcp_echo_failure:` 要求正的探测间隔。将两项均设为 0 可关闭探测。正间隔配合 `lcp_echo_failure: 0` 时仍会探测，无响应不会触发断线。

拨号连接名 `name:` 为 1–64 个 ASCII 字节，须以字母或数字开头且仅含字母、数字、下划线或点；不允许连字符 `-`（Arch `ppp@.service` 使用 `%I` 调用 `pppd call`，连字符会被 systemd 反转义为 `/`）。接口名为 1–15 个 ASCII 字节，仅含字母、数字、点、下划线或连字符，排除 `.`、`..` 和 `lo`。服务名和接入集中器名均为 1–255 字节且没有控制字符的 UTF-8 文本，由模块转义为字面值。设备类型、接口管理归属及实际协商报文长度需在目标机核对。

`:auto` 使用 pppd 原生协商。显式指定协议时只允许所选协议，仍按 PPPoE 客户端方式向对端认证。非 ASCII 账号或密码能否通过认证取决于运营商接入端和所用协议，请在实际线路上核验。

### 运营商 DNS

- `:system`（或 `true`）在拨号文件写入 `usepeerdns`，直接沿用 Arch `ppp` 软件包自带的 `/etc/ppp/ip-up.d/00-dns.sh` 与 `/etc/ppp/ip-down.d/00-dns.sh`。钩子优先调用 `resolvconf` 注册和撤销本线路的 DNS；没有 `resolvconf` 时由包钩子读写 `/etc/resolv.conf` 并在断线时恢复备份。启用前确认现有解析器策略与该行为兼容。
- `:file` 在拨号文件同时写入 `usepeerdns` 与 `noresolvconf`，让 pppd 请求对端 DNS 并导出 `DNS1` / `DNS2` 环境变量，但不生成 `/etc/ppp/resolv.conf`，因此不触发 Arch 原生 `00-dns.sh` 修改 `/etc/resolv.conf` 或 `resolvconf`。模块复用 Arch `ppp` 原生 `ip-up.d/` 与 `ip-down.d/` 扩展入口，安装两个按 `ipparam`（`$6 = <name>`，默认 `pppoe`）过滤的最小钩子 `/etc/ppp/ip-{up,down}.d/50-dotm-<name>-dns.sh`：拨号成功时以 `0644` 原子写入 `/run/dotm-<name>-dns.conf`（默认 `/run/dotm-pppoe-dns.conf`，resolv.conf 格式，仅含 `nameserver` 行，供 `network/dnsmasq` 的 `resolv_file:` 监视），对端未提供 DNS 或断线时删除该文件。此模式仅覆盖 IPv4 DNS，IPv6 DNS 须另行通过 DHCPv6 或 RA 获取。
- `:none`（或 `false`）在拨号文件写入 `noresolvconf` 且不启用 `usepeerdns`，忽略对端 DNS，保留系统现有解析器设置。NetworkManager 或 dnsmasq 等解析器策略由管理员单独配置。

### DHCPv6 前缀委派

| 字段 | 类型 | 默认值 | 说明 |
| --- | --- | --- | --- |
| `downstream:` | Hash | **必填** | LAN 接口名到 /64 子网索引的非空映射。键使用接口名字面量，值使用 0–4294967295 的整数。LAN 接口须与承载接口、PPP 虚拟接口分别不同，索引不得重复。 |
| `package:` | String / nil | `"dhcpcd"` | Arch 官方包。传 `nil` 跳过 PD 客户端包声明，目标机须提供兼容的 dhcpcd。 |

例如 `dhcpv6_pd: { downstream: { "eno3" => 0 } }` 将一个 /64 交给 `eno3`，网关取子网内的 `::1`。索引相对于实际获得的上游委派前缀计算。上游给 /60 时可用 0–15，上游给 /64 时可用 0。若收到的前缀无法容纳某项索引，客户端记录原因并跳过该分配。主机覆写时整体替换 `dhcpv6_pd:`，传 `nil` 关闭委派。拨号的 IPv6CP 由 `ipv6:` 独立控制。

在 LAN 接口上用 `network/dnsmasq` 的 `prefix: :interface, mode: :ra_only` 通告合格的接口前缀。若接口还有其他合格的 IPv6 地址，同一个池也会通告这些地址对应的前缀。IPv6 转发与 PPP WAN 的 `accept_ra = 2` 由主机使用 `system/base` 声明。WAN 地址和默认路由由内核正常处理运营商 RA。公网主动进入 LAN 的转发由主机显式配置防火墙，例如 `network/nftables` 的 `ipv6_forward_policy: :drop` 与按目标和端口声明的 `ipv6_forward:`。网关可同时通过 `mss_clamp:` 管理 PPP 出口转发的 TCP MSS。

### 扩展指令

每个有效行接受单条指令。可写空行、`#` 注释、`noipdefault`、`noccp`、`novj`、`nopcomp` 和 `noaccomp`。对 `lcp`、`ipcp` 和 `ipv6cp`，可用 `-restart`、`-max-configure`、`-max-terminate` 和 `-max-failure` 后缀设置协商时限或次数，值为 `1..2147483647` 的十进制整数，单位与语义沿用 pppd。`ipv6cp-` 指令要求 `ipv6: true`。可用 `extra_config: ["lcp-restart 3", "ipcp-max-configure 20", "noipdefault", "noccp"]` 调整协商行为。接口、凭据、路由及服务生命周期使用上表的参数。模块拒绝重复指令、续行，以及加载插件、读取其他配置、执行脚本或输出敏感调试信息的指令。

<!-- #endregion params -->

## 受管资源与生效机制

### 受管资源

<!-- #region resources -->

| 资源 | 属主与权限 | 触发条件 | 说明 |
| --- | --- | --- | --- |
| `ppp`、`iproute2`、`util-linux` 软件包 | pacman 管理 | `package: "ppp"` | 提供 pppd、PPPoE 插件、原生模板服务、拉起承载接口命令和隔离校验所需工具。 |
| `dhcpcd` 软件包 | pacman 管理 | PD 已声明且 `dhcpv6_pd.package:` 非 `nil` | 提供 IPv6 PD-only 客户端。 |
| `/etc/ppp/peers/<name>` | `root:root 0600` | 引用模块 | 独立拨号配置（默认 `/etc/ppp/peers/pppoe`），包含目标端解密后的凭据。 |
| `ppp@<name>.service` | Arch 软件包模板 | 引用模块 | 沿用原生模板实例与原生 `Type=notify`，以 `call <name>` 运行 pppd；`enabled: true` 且 `restart_on_change: true` 时通过 `try_restart_on:` 监听拨号文件与 drop-in 变更。 |
| `/etc/systemd/system/ppp@<name>.service.d/50-dotm-pppoe.conf` | `root:root 0644` | 引用模块 | 最小承载接口就绪 drop-in：通过 `BindsTo=` / `After=` 绑定承载网卡 `.device` 单元，并在 `ExecStartPre=` 执行 `/usr/bin/ip link set dev <interface> up`。 |
| `/etc/ppp/ip-up.d/50-dotm-<name>-dns.sh` | `root:root 0755` | `use_peer_dns: :file` | 最小原生 `ip-up.d` 钩子：仅匹配 `$6 = <name>`，将 `DNS1` / `DNS2` 以 `0644` 原子写入 `/run/dotm-<name>-dns.conf`（默认 `/run/dotm-pppoe-dns.conf`）。 |
| `/etc/ppp/ip-down.d/50-dotm-<name>-dns.sh` | `root:root 0755` | `use_peer_dns: :file` | 最小原生 `ip-down.d` 钩子：仅匹配 `$6 = <name>`，断线时删除 `/run/dotm-<name>-dns.conf`（默认 `/run/dotm-pppoe-dns.conf`）。 |
| `/etc/ppp/dotm-<name>-pd.conf` | `root:root 0644` | PD 已声明 | 专用 dhcpcd 配置，限定 PPP 上游及声明的 LAN 接口和子网索引。 |
| `/etc/ppp/dotm-<name>-pd.sh` | `root:root 0644` | PD 已声明 | 核对拨号实例、PPP 链路本地地址及冲突服务，并协调 PD 启停。 |
| `/etc/ppp/dotm-<name>-pd-expire.sh` | `root:root 0755` | PD 已声明 | 仅处理该 PPP 接口的 dhcpcd 租约到期事件，令专用客户端完成剩余路由的撤回。 |
| `/etc/ppp/ipv6-{up,down}.d/50-dotm-<name>-pd.sh` | `root:root 0755` | PD 已声明 | 复用 Arch ppp 的 IPv6CP 原生回调，仅匹配当前线路和 PPP 接口。 |
| `dotm-pppoe-<name>-pd.service` | systemd 系统单元 | PD 已声明 | Arch dhcpcd 原生单接口服务与整机服务无法表达按线路启停、仅管理指定下游的 PD 实例，因此用专用单元运行原生客户端，独立保存该线路的运行文件、DUID 和租约。 |
| `/etc/systemd/system/ppp@<name>.service.wants/dotm-pppoe-<name>-pd.service` | `root:root` 符号链接 | PD 已声明 | 将 PD 加入拨号单元的依赖，供 IPv6CP 钩子和已在线线路的应用动作判断 PD 是否启用。 |
| `/run/dotm-pppoe-<name>-pd/`、`/var/lib/dotm-pppoe-<name>-pd/` | systemd 创建，`0750` | PD 进程启动 | 隔离运行文件和持久租约。 |

<!-- #endregion resources -->

### 校验与生效

<!-- #region validation -->

- 发起端检查参数类型、范围、名称、认证方式和扩展指令，生成确定性配置。发起端无需安装 pppd，正常构建可复用缓存。
- 目标端落盘前用 `pppd dryrun` 检查待写入的拨号配置。校验在隔离网络和挂载命名空间内进行，以同名临时以太网设备代替承载接口，并隔离系统日志套接字。目标内核须支持 PPPoE。校验报错时保留原文件，本轮不生成备份；应用报告隐藏含凭据的诊断。
- 实例 drop-in 仅保留承载接口就绪所需的 `BindsTo=`、`After=` 与 `ExecStartPre=/usr/bin/ip link set dev <interface> up`，完整沿用 Arch `ppp@.service` 原生的 `Type=notify` 与 `ExecStart`（不覆写 `Type=`、超时或挂载隔离字段）。密码明文保存在受权限保护的拨号文件，由 pppd 直接读取。
- `enabled: true`（默认）在普通应用时启用并启动 `ppp@<name>.service`（默认 `ppp@pppoe.service`）。若同时设置 `restart_on_change: true`，模块通过 `systemd.enable(..., try_restart_on: ["/etc/ppp/peers/<name>", "/etc/systemd/system/ppp@<name>.service.d/50-dotm-pppoe.conf"])` 在拨号文件或 drop-in 内容变更后执行 `systemctl try-restart`（仅修改权限或属主不触发）；否则已运行服务在下次启动时读取新配置。`enabled: false` 停止并禁用该服务。Arch LiveCD 安装校验暂存拨号文件并持久化服务启用状态，跳过在线启停与 `try_restart_on:` 重拨。
- 运营商 DNS 由拨号文件中的 `usepeerdns` 或 `noresolvconf` 配合 Arch `ppp` 原生钩子处理；`use_peer_dns: :file` 额外安装的两个钩子在落盘前通过 `/usr/bin/sh -n %s` 校验语法，运行期原子更新 `/run/dotm-<name>-dns.conf` 而不触发 `try_restart_on:`。IPv6CP 由 `+ipv6` 或 `noipv6` 控制；IPv4 默认路由由 pppd 随链路增加或撤回。应用前核对当前路由，选择明确的 `route_metric:`。
- 发布 PD 配置前，用 dhcpcd 的 `--variables` 解析暂存文件中 PPP 和各下游接口的配置，出现解析诊断时阻断写入。控制脚本和钩子通过 `sh -n` 校验。Arch LiveCD 安装时保留开机启动关系，跳过在线协调动作。
- 启用 PD 时，在 IPv6CP 建立并出现 PPP 链路本地地址后申请 IA_PD。启用时已建立的拨号会话也可开始申请。dhcpcd 负责 Solicit、Request、续租、重新绑定和到期，模块按线路隔离租约与客户端进程，交给内核管理 WAN RA，交给 pppd 管理 WAN IPv4。PD 实例不运行 dhcpcd 的系统 DNS 钩子。启用前核对 PPP 承载口与虚拟接口的管理归属。若整机 dhcpcd 服务或本线路所用接口已有 dhcpcd 实例在运行，PD 启动检查会报错。NetworkManager 可继续管理 LAN 链路及 IPv4，LAN 需保有链路本地地址。让 PD 客户端独占各委派子网的 `::1` 地址与 PD 路由。迁移时先在原管理器撤回同一地址或冲突路由，dhcpcd 会用租约的生命周期接管完全相同的地址。
- dhcpcd 在 PPP 接口沿用自身的 Linux 初始化，将 `addr_gen_mode` 设为 `none`。pppd 仍提供该点对点接口的链路本地地址，内核的 WAN RA 仍可用该标识生成全局地址。迁移自定 WAN SLAAC 地址生成模式的配置时，须按实际接口核对 WAN 地址。下游仅参与委派，保留原有链路本地地址生成模式。
- 上游答复无可用前缀、没有匹配索引或无法续租时，用 `journalctl -u dotm-pppoe-<name>-pd.service` 核对原因。客户端在无可用前缀时继续尝试，原 IPv4 和 WAN IPv6 可以正常运行。
- PD 客户端把上游前缀的首选及有效期写入 LAN IPv6 地址。续租更新有效期，换号时弃用旧前缀。旧前缀有效期结束、运营商显式撤销或 IPv6CP 断开时，移除相应地址和路由。如果 dhcpcd 报告租约失效，专用回调重启该 PD 进程，让客户端退出时清理为委派地址段设置的覆盖拒绝路由，再重新请求。PPPoE 会话持续运行。dnsmasq 的接口池跟随地址变化，旧前缀弃用时以首选期为 0 通告。客户端根据自己的协议计时器停止使用并移除旧地址。用 `ip -6 address show dev <lan>`、`ip -6 route show dev <lan>`、LAN 客户端的地址及默认路由验证。相同声明的重复应用应保持拨号和 PD 进程。
- 用 `systemctl status ppp@<name>.service`、`ip link show dev ppp0`、`ip -4 route`、`ip -6 address`、`/run/dotm-<name>-dns.conf`（启用 `:file` 时）和实际连通性验证拨号。

<!-- #endregion validation -->

## 安全边界、备份与撤回

<!-- #region withdrawal -->

首次覆盖已有未受管拨号文件时，dotm 在同目录创建隐藏的加密备份，如 `.pppoe.bak`（对应 `.<name>.bak`），并在应用结果给出实际路径。接管前记录既有服务启用与运行状态、底层网卡、解析器配置及其符号链接，并检查 `/etc/ppp/options` 和第三方 PPP 钩子是否影响本线路。修改 `name:` 前先停止并禁用旧的 `ppp@<旧名>.service` 实例，避免新旧两个 `pppd` 实例争用同一承载接口。从 `use_peer_dns: :system` 切换为 `:none` 或 `:file` 时，先让原线路正常断开，核对原 DNS 管理器的注册已撤销或 `/etc/resolv.conf` 备份已恢复，且不存在残留的 `/etc/ppp/resolv.conf`（防止包自带 `00-dns.sh` 误触发）。

1. 撤回 PD 时，令 `dhcpv6_pd: nil` 并应用，确认 PD 单元停止且 LAN 上的委派地址和路由撤回。禁用移除 PD 的启用链接，保留待决定的旧配置文件时，IPv6CP 钩子也不会再次启动客户端。持久状态和软件包由管理员按迁移需要处理。停用 LAN 通告时同步撤回 dnsmasq 对应的池。撤回 DNS 或 IPv6CP 时，设置 `use_peer_dns: :none` 或 `ipv6: false` 并按需重拨（启用 `restart_on_change: true` 或手动重启 `ppp@<name>.service`），验证对端 DNS 注册已撤销或 IPv6CP 已关闭。从 `use_peer_dns: :file` 切换为其他模式时，两个钩子文件按普通受管文件撤回；若重拨前钩子已移除，遗留的 `/run/dotm-<name>-dns.conf` 需手动删除或待重启后由 `/run` 自动清理，同时调整 `network/dnsmasq` 的 `resolv_file:`。
2. 撤回整模块时，先保留声明并用 `enabled: false` 应用，或从控制台停止并禁用 `ppp@<name>.service`。确认拨号服务已停止、链路和默认路由已撤回，再移除最后一次模块引用。预览并确认删除 `/etc/ppp/peers/<name>`、`/etc/systemd/system/ppp@<name>.service.d/50-dotm-pppoe.conf` 与已启用的 DNS 和 PD 资源，随后核对默认路由及解析器配置。软件包由管理员按迁移方案处理。
3. 恢复接管前配置时，用 `dotm secret decrypt <备份路径> -o <新文件>` 在受保护的位置恢复拨号文件。核对后以 `root:root 0600` 安装到原路径。恢复原有 drop-in、启动方式和解析器配置，执行 `systemctl daemon-reload`，再按接管前记录恢复服务状态。
4. 经本机远程管理时，首次接管、路由优先级调整、采用对端 DNS、立即重拨和撤回均应保留控制台或独立链路。验证实际 IPv4/IPv6 地址、路由、DNS 及从管理端发起的新 SSH 连接。

<!-- #endregion withdrawal -->

[目标端备份规则](../target.md#backups) · [age 敏感配置与密钥](../secrets.md#secrets) · [dnsmasq 路由通告](dnsmasq.md) · [网关防火墙与 MSS 规则](nftables.md) · [主机 sysctl](../system/base.md)
