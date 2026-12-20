# `network/pppoe` 内置模块

## 定位与作用域

`scope :system`。每台 Arch 主机的有效声明合并为一个实例，管理一条 PPPoE 宽带线路。模块复用 Arch `ppp` 包的 PPPoE 插件和 systemd 模板服务，使用独立的拨号配置。可选择如何使用运营商 DNS，为已有 LAN 接口分配 IPv6 委派前缀，并在 PPP 出口调整 IPv4 转发流量的 TCP MSS。

~~~ruby
use_module "network/pppoe",
  interface: "enp1s0",
  username: "example@isp",
  password_secret: "@/secrets/broadband.password.age"
~~~

[内置配置单元设计与实现原则](../builtin.md) · [Arch ppp 软件包](https://archlinux.org/packages/core/x86_64/ppp/) · [pppd 手册](https://man.archlinux.org/man/pppd.8.en) · [dhcpcd.conf 手册](https://man.archlinux.org/man/dhcpcd.conf.5.en) · [nft 手册](https://man.archlinux.org/man/nft.8.en) · [Issue #260](https://github.com/xingjianxu/dotm/issues/260) · [Issue #266](https://github.com/xingjianxu/dotm/issues/266)

## 参数与逃生舱

<!-- #region params -->

| 参数 | 类型 | 默认值 | 说明 |
| --- | --- | --- | --- |
| `package:` | String / nil | `"ppp"` | Arch 官方包。传 `nil` 跳过整组包声明，目标机须自行提供 PPP 拨号、系统服务和校验所用的工具。启用 IPv6 时还需 `dhcpcd`，启用 MSS 调整时还需 `nft`。 |
| `interface:` | String | **必填** | 承载 PPPoE 的已有以太网或 VLAN 接口，如 `"enp1s0"` 或 `"enp1s0.35"`。 |
| `ifname:` | String | `"ppp0"` | PPP 虚拟接口名，不可与承载接口或已有接口重名。 |
| `username:` | String / nil | 与 `username_secret:` 二选一 | 运营商提供的账号，写入 `user` 指令。 |
| `username_secret:` | String / nil | 与 `username:` 二选一 | 账号的 以 `@/` 为前缀的工作区 `.age` 路径。 |
| `password_secret:` | String | **必填** | 密码的 以 `@/` 为前缀的工作区 `.age` 路径，写入 `password` 指令。 |
| `enabled:` | Boolean | `true` | 开机自动拨号并在普通应用时确保服务运行。设为 `false` 后停止服务并关闭自启，保留配置供手动启动。 |
| `restart_on_change:` | Boolean | `false` | 拨号配置变化时主动重拨。默认由服务下次启动时读取配置。 |
| `mtu:` / `mru:` | Integer | `1492` | PPP 发包上限和接收协商上限，范围 `128..1500`。启用 IPv6 时须至少为 1280。使用 1500 还需承载链路及运营商支持。 |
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
| `use_peer_dns:` | Symbol / String / Boolean | `:none` | `:system` 将对端 DNS 交给系统解析器，绝对文件路径供下游服务单独读取，`:none` 忽略对端 DNS。兼容 `true`（`:system`）和 `false`（`:none`）。 |
| `clamp_mss:` | Boolean | `false` | 启用后，按路由的 MTU 调整从 `ifname:` 转发出去的 IPv4 TCP 初始 SYN 的 MSS。 |
| `ipv6:` | Boolean | `true` | 启用 IPv6CP 和链路的 IPv6 地址获取。设为 `false` 后停止专用 IPv6 客户端，pppd 下次启动时关闭 IPv6CP。 |
| `prefix_delegation:` | Hash / nil | `nil` | 声明后请求 DHCPv6-PD，并给一个 LAN 接口分配 `/64`。要求 `ipv6: true`。 |
| `extra_config:` | String / `Array<String>` / nil | `nil` | 采用普通参数覆盖规则。单行或多行文本按声明顺序追加到拨号配置末尾，具体范围见下文。 |

账号和密码使用 UTF-8，长度为 1–255 字节，禁止控制字符。敏感项在目标端去除尾随 CR/LF 后检查并转义。密码和按敏感项录入的账号在工作区保存为密文，声明引用密文路径。`holdoff:`、`maxfail:`、两项 LCP 探测整数和 `route_metric:` 的范围均为 `0..2147483647`。非零的 `lcp_echo_failure:` 要求正的探测间隔。将两项均设为 0 可关闭探测。正间隔配合 `lcp_echo_failure: 0` 时仍会探测，无响应不会触发断线。

接口名为 1–15 个 ASCII 字节，仅含字母、数字、点、下划线或连字符，排除 `.`、`..` 和 `lo`。服务名和接入集中器名均为 1–255 字节且没有控制字符的 UTF-8 文本，由模块转义为字面值。设备类型、接口管理归属及实际协商报文长度需在目标机核对。

`:auto` 使用 pppd 原生协商。显式指定协议时只允许所选协议，仍按 PPPoE 客户端方式向对端认证。非 ASCII 账号或密码能否通过认证取决于运营商接入端和所用协议，请在实际线路上核验。

### 运营商 DNS

- `:system` 使用 pppd 的 `usepeerdns` 选项和 Arch 原生 PPP 钩子。钩子优先调用 `resolvconf` 注册和撤销本线路的 DNS。持久重拨时，只注册本次 IPCP 下发的地址。没有 `resolvconf` 时，拨号钩子从本次 DNS 的临时副本更新 `/etc/resolv.conf`，断线钩子恢复 Arch 创建的备份。启用前确认现有解析器支持这种接入。
- 传入专用文件路径（如 `"/run/pppoe-dns.conf"`）时，模块根据本次 IPCP 协商结果原子发布文件，每行写一个 `nameserver <IPv4 地址>`。首次发布和替换均使用同目录重命名，供 dnsmasq 等监听目录中的移动事件。首次发布时若目标已出现，保留现有文件并停止本次发布。断线或对端未下发地址时清理本模块发布的文件。受 pppd 的 `set` 选项词长度限制，路径最长 1003 字节。每段 1–255 字节，仅接受 ASCII 字母、数字、点、下划线和连字符，排除 `.` 和 `..`。保留路径包括设备和内核接口目录、`/etc/resolv.conf`、`/etc/ppp` 及本模块的 DNS 配置和状态路径。父目录必须已存在并由 root 控制，路径不得经过符号链接、组或其他用户可写目录。选择尚未被占用的路径，在消费端显式配置读取该文件。
- `:none` 忽略对端 DNS。文件模式和忽略模式隔离本线路的 Arch 原生 DNS 钩子，保留系统现有 DNS 设置。NetworkManager 等网络管理器的解析器策略由管理员配置。

### IPv4 转发 MSS

`clamp_mss: true` 在 IPv4 `forward` 钩子的 `mangle` 优先级，匹配经 `ifname:` 发出的 TCP 初始 SYN（SYN 置位且 ACK 未置位），使用 `tcp option maxseg size set rt mtu` 调整 MSS。本机发起的连接、SYN-ACK、其他出接口和 IPv6 流量均不匹配。MSS 服务独立于拨号服务的 `enabled:` 参数。IPv4 转发、过滤和 NAT 沿用网关原有设置。

### DHCPv6-PD

| 参数 | 类型 | 默认值 | 说明 |
| --- | --- | --- | --- |
| `interface:` | String | **必填** | 已存在的 LAN 网卡或网桥。须与承载接口和 PPP 接口不同，并启用 IPv6。 |
| `prefix_length:` | Integer / nil | `nil` | 可选的委派长度提示，范围 `8..64`。运营商可以分配其他长度。 |
| `subnet_id:` | Integer | `0` | 从委派前缀中选择的 `/64` 序号，范围 `0..4294967295`，须能放入请求长度及实际委派长度留下的位数。若实际委派 `/64`，序号只能为 0。 |

`prefix_delegation:` 按普通参数规则整项覆盖。主机可以用 `prefix_delegation: nil` 取消继承的委派配置。网关使用选中 `/64` 中后缀为 `::1` 的地址。LAN 的 RA 由现有 RA 服务发送。使用 dnsmasq 时，为该接口声明 `ipv6: { prefix: :interface, mode: :ra_only }`，使终端按获得的前缀进行 SLAAC。管理员另行配置 IPv6 转发和防火墙。

### 扩展指令

每个有效行接受单条指令。可写空行、`#` 注释、`noipdefault`、`noccp`、`novj`、`nopcomp` 和 `noaccomp`。对 `lcp`、`ipcp` 和 `ipv6cp`，可用 `-restart`、`-max-configure`、`-max-terminate` 和 `-max-failure` 后缀设置协商时限或次数，值为 `1..2147483647` 的十进制整数，单位与语义沿用 pppd。`ipv6cp-` 指令要求启用 IPv6。可用 `extra_config: ["lcp-restart 3", "ipcp-max-configure 20", "noipdefault", "noccp"]` 调整协商行为。接口、凭据、路由、IPv6 客户端及服务生命周期使用上表的参数。模块拒绝重复指令、续行，以及加载插件、读取其他配置、执行脚本或输出敏感调试信息的指令。

<!-- #endregion params -->

## 受管资源与生效机制

### 受管资源

<!-- #region resources -->

| 资源 | 属主与权限 | 触发条件 | 说明 |
| --- | --- | --- | --- |
| `ppp`、`iproute2`、`util-linux` 软件包 | pacman 管理 | `package: "ppp"` | 提供 pppd、PPPoE 插件、原生服务和隔离校验所需工具。启用 IPv6 时同时安装 `dhcpcd`。 |
| `nftables` 软件包 | pacman 管理 | `package: "ppp"` 且 `clamp_mss: true` | 提供规则检查和加载工具。 |
| `/etc/ppp/peers/dotm_pppoe` | `root:root 0600` | 引用模块 | 独立拨号配置，包含目标端解密后的凭据。 |
| `ppp@dotm_pppoe.service` | Arch 软件包模板 | 引用模块 | 使用原生模板实例，以 `call dotm_pppoe` 运行 pppd。 |
| `/etc/systemd/system/ppp@dotm_pppoe.service.d/50-dotm-pppoe.conf` | `root:root 0644` | 引用模块 | 等待承载接口并将其置为启用，限制启动等待，设置 `Type=exec`，按 DNS 模式配置本实例的钩子和退出清理。 |
| `/etc/ppp/dotm-dns.sh` | `root:root 0755` | DNS 系统或文件模式 | 每次拨号清空专用 DNS 输入，并衔接包钩子或发布专用文件。 |
| `dotm-pppoe-dns-input.service` | 系统管理器 | DNS 系统或文件模式 | 拨号服务启动前创建私有输入，拨号服务停止且无其他依赖时释放。 |
| `/run/dotm-pppoe-dns-private` | `root:root 0700` | DNS 输入服务运行 | systemd 创建的运行目录，仅把其中的输入文件绑定到拨号实例所见的 `/etc/ppp/resolv.conf`。 |
| `/var/lib/dotm-pppoe-dns` | `root:root 0700` | DNS 文件模式的拨号服务启动 | systemd 创建的发布状态目录。 |
| `use_peer_dns:` 指定的文件 | `root:root 0644` | DNS 文件模式且对端下发地址 | 由拨号钩子原子发布，供下游服务读取。 |
| `/etc/ppp/dotm-ipv6.conf` | `root:root 0644` | `ipv6: true` | 专用 dhcpcd 配置，将 IPv6 管理限制在 PPP 接口和指定 LAN。 |
| `/etc/ppp/dotm-ipv6-check.sh` | `root:root 0644` | `ipv6: true` | 启动专用客户端前，检查全局或相关接口的发行版 dhcpcd 单元。 |
| `/etc/ppp/ipv6-up.d/50-dotm-pppoe.sh` 和 `/etc/ppp/ipv6-down.d/50-dotm-pppoe.sh` | `root:root 0755` | `ipv6: true` | 通过 Arch 原生钩子随本线路的 IPv6CP 启停专用客户端。 |
| `/etc/systemd/system/dotm-pppoe-ipv6.service` | `root:root 0644` | `ipv6: true` | 运行专用 IPv6 客户端。钩子触发，随线路撤回。 |
| `/run/dotm-pppoe-ipv6`、`/var/lib/dotm-pppoe-ipv6` | `root:root 0750` | 专用客户端运行 | systemd 创建的专用运行目录与租约、DUID 状态目录。 |
| `/etc/ppp/dotm-mss.nft` | `root:root 0644` | `clamp_mss: true` | 独立的 `ip dotm_pppoe_mss` 表。 |
| `/etc/systemd/system/dotm-pppoe-mss.service` | `root:root 0644` | `clamp_mss: true` | 加载和重载 MSS 规则，服务停止时移除专用表。 |

<!-- #endregion resources -->

### 校验与生效

<!-- #region validation -->

- 发起端检查参数类型、范围、名称、认证方式和扩展指令，生成确定性配置。发起端无需安装 pppd 或 dhcpcd，正常构建可复用缓存。
- 目标端用 `pppd dryrun` 检查待写入的拨号配置。校验在隔离网络和挂载命名空间内进行，以同名临时以太网设备代替承载接口，并隔离系统日志套接字。目标内核须支持 PPPoE。应用报告隐藏含凭据的诊断。DNS 脚本用 `sh -n` 检查。专用 dhcpcd 配置用 `dhcpcd --variables` 检查，校验不发起 DHCP 请求。校验报错时保留相应的原文件，本轮不为该文件生成备份。
- 普通应用默认启用并启动服务。实例 drop-in 将原生的 `Type=notify` 改为 `Type=exec`，使启动任务无需等待 PPP 协商完成，由 pppd 自行处理运营商未就绪和重拨。启动任务最长等待 60 秒。服务处于 `active` 时仍应核对 PPP 链路及地址。已运行服务和 pppd 在同一进程内的自动重拨继续使用进程启动时读取的配置。`enabled: true` 和 `restart_on_change: true` 同时生效时，拨号文件、实例 drop-in、DNS 或 IPv6 受管文件的内容变化触发重拨。仅切换该开关或修正文件权限不触发动作。服务已在本轮启动并读取新版配置时跳过重复重拨。Arch LiveCD 安装校验暂存文件及持久化启用状态，跳过在线拨号、重拨和 DNS 清理动作。
- IPv6CP 成功后，专用 dhcpcd 处理上游 RA 和 DHCPv6 地址。有委派配置时，它还处理前缀分配、续租和撤回。运营商未下发 IPv6 地址或足够的前缀时，IPv4 仍可使用。用 `systemctl status dotm-pppoe-ipv6.service`、`journalctl -u dotm-pppoe-ipv6.service` 及 `ip -6 address` 和 `ip -6 route` 核对客户端与地址状态。
- 普通应用遇到 `ipv6: false` 时，显式关闭 `dotm-pppoe-ipv6.service` 的自启并停止专用客户端，即使保留相关删除候选或未启用主动重拨。若保留 IPv6 上行钩子，钩子仍会检查当前拨号文件中的 `+ipv6` 指令，确认 IPv6 已启用后才启动客户端。已运行的 pppd 在服务下次启动时读取 `noipv6`。
- 专用客户端只处理 IPv6，保留现有 IPv4 地址与 DNS 管理。NetworkManager 可以继续管理其他网卡，也可配置承载链路和 LAN 的 IPv4。专用客户端启动时检查 `dhcpcd.service` 及 PPP、LAN 对应的 `dhcpcd@.service` 实例，若已有活跃单元则停止启动。使用自定义单元或手动运行其他 IPv6 客户端时，由管理员核对接口管理范围。同一 LAN 仅保留计划使用的 RA 服务。
- IPv4 默认路由由 pppd 随链路增加或撤回。应用前核对当前路由，选择明确的 route metric。
- DNS 系统和文件模式沿用包的拨号启动命令。私有输入由拨号实例依赖的单次服务在启动前创建。实例用强制的 `BindPaths=` 隔离单个 `/etc/ppp/resolv.conf` 写入路径。准备或绑定失败时，拨号进程无法启动。每次拨号前清空输入。主机上的同名文件保留原内容，路径须为普通文件或尚不存在。若尚不存在，准备服务创建空挂载点。系统模式继续执行 Arch DNS 钩子。没有 `resolvconf` 时，Arch 上行 DNS 钩子在临时挂载命名空间中读取可移动的副本，以兼容它的重命名操作，其他上行钩子继续通过包的入口执行一次。文件模式遮蔽 Arch DNS 钩子，并原子发布本次 DNS。忽略模式也隔离这两个钩子，无需准备服务、DNS 输入文件或运行目录。应用时，根据当前拨号文件撤回此前发布的专用文件。重启服务后，pppd 按新设置协商。用当前解析器的状态、`/etc/resolv.conf` 或声明的专用文件验证 DNS，断线后再次核对对应结果。
- MSS 规则落盘前用 `nft -c -f` 校验。应用时启动并启用 `dotm-pppoe-mss.service`，规则或服务配置变化时重载。关闭 `clamp_mss:` 后停止服务并撤回专用表。若在同次应用中确认删除规则文件或服务单元，清理动作移除残留的专用表和指向该单元的自启链接。Arch LiveCD 安装时在隔离的网络命名空间校验规则，持久化相关服务启用状态，跳过在线重载和清理动作。用 `nft list table ip dotm_pppoe_mss` 核对规则，并从 LAN 发起 TCP 连接，在 PPP 出口抓取 SYN 验证 MSS。
- 用 `systemctl status ppp@dotm_pppoe.service`、`ip link show dev ppp0`、`ip -4 route` 和实际连通性验证拨号。密码明文保存在受权限保护的拨号文件，由 pppd 从文件读取。实例 drop-in 仅保留运行所需设置，不再为防泄密屏蔽日志输出或禁用 core 转储。

<!-- #endregion validation -->

## 安全边界、备份与撤回

<!-- #region withdrawal -->

首次覆盖已有未受管拨号文件时，dotm 在同目录创建隐藏的加密备份，如 `.dotm_pppoe.bak`，并在应用结果给出实际路径。接管前记录既有服务启用与运行状态、底层网卡、解析器配置及其符号链接。检查 `/etc/ppp/options`、第三方 PPP 钩子和原有 MSS 规则是否影响本线路。切换为文件或忽略模式时，先让原线路正常断开，核对原 DNS 管理器的注册已撤销或解析器备份已恢复。

1. 撤回单项时，设置 `use_peer_dns: :none` 并重新拨号，验证此前的 DNS 注册或专用文件已撤回。设置 `clamp_mss: false` 并应用后，核对 MSS 服务已停止、专用表已移除。设置 `prefix_delegation: nil` 可撤回 LAN 委派，关闭 IPv6 时还须设置 `ipv6: false`。从独立管理链路应用，按需重启拨号服务，确认 LAN 不再续租且旧地址和路由已撤回。LAN 终端可能继续保留此前收到的地址直到相应通告寿命届满。
2. 撤回整模块时，先保留声明并用 `enabled: false, clamp_mss: false` 应用，或从控制台停止并禁用拨号服务及已启用的 MSS 服务。确认拨号服务和 `dotm-pppoe-ipv6.service` 已停止、DNS 和 MSS 规则已撤回，再移除最后一次模块引用。预览并确认删除受管文件和实例 drop-in，随后核对默认路由及 DNS。若以后仍使用此线路，可保留 IPv6 客户端状态目录以复用 DUID。软件包和持久状态目录由管理员按迁移方案处理。
3. 恢复接管前配置时，用 `dotm decrypt <备份路径> -o <新文件>` 在受保护的位置恢复拨号文件。核对后以 `root:root 0600` 安装到原路径。恢复原有 drop-in、启动方式和解析器配置，重新加载 systemd，再按接管前记录恢复服务状态。
4. 经本机远程管理时，首次接管、路由优先级调整、采用对端 DNS、立即重拨和撤回均应保留控制台或独立链路。验证实际 IPv4 和 IPv6 地址、路由、DNS、客户端通告及从管理端发起的新 SSH 连接。

<!-- #endregion withdrawal -->

[目标端备份规则](../target.md#backups) · [age 敏感配置与密钥](../secrets.md#secrets) · [dnsmasq 路由通告](dnsmasq.md) · [IPv4 转发过滤与 NAT](nftables.md) · [主机 sysctl](../system/base.md)
