# `network/dae` 内置模块

## 定位与作用域

`network/dae` 声明 `scope :system`，在 Arch Linux 上为本机或下游 LAN 提供 dae 透明代理。各处引用合并为每台主机一个实例，列表与 `dns:` 映射按整体参与比较。同一参数出现不同值时，由主机入口显式裁决。[内置模块解析与合并](../declarations.md#builtin) · [Arch 软件包](https://archlinux.org/packages/extra/x86_64/dae/)

```ruby
use_module "network/dae", node_secrets: "@/secrets/dae.office-node.age"
```

## 参数与逃生舱

<!-- #region params -->

| 参数 | 类型 | 默认值 | 说明 |
| --- | --- | --- | --- |
| `package:` | `String \| nil` | `"dae"` | 安装 Arch 官方包 `dae` 和 `python`。启用 DNS 健康检查时额外安装提供 `/usr/bin/dig` 的 `bind`。传 `nil` 跳过本模块的全部包声明，目标机须自行提供相应程序和读取 `/etc/dae/config.dae` 的 `dae.service`。 |
| `node_secrets:` | `String \| Array<String> \| nil` | `nil` | 以 `@/` 为前缀的工作区 `.age` 路径。每项解密为一条 dae 节点 URI。 |
| `subscription_secrets:` | `String \| Array<String> \| nil` | `nil` | 以 `@/` 为前缀的工作区 `.age` 路径。每项解密为一个 HTTPS 订阅 URL。 |
| `wan_interface:` | `:auto \| String \| Array<String \| :auto> \| nil` | `:auto` | 绑定 WAN 接口以代理本机流量。`:auto` 可与显式接口写在同一列表中，`nil` 关闭 WAN 绑定。 |
| `lan_interface:` | `String \| Array<String> \| nil` | `nil` | 绑定一个或多个 LAN 接口以代理经由本机的下游流量。 |
| `auto_config_kernel_parameter:` | `Boolean` | `false` | 允许 dae 自动配置转发等网关内核参数。 |
| `log_level:` | `Symbol` | `:warn` | 接受 `:error`、`:warn` 或 `:info`，写入 dae 原生配置。systemd 丢弃进程的原始输出。 |
| `policy:` | `Symbol` | `:min_moving_avg` | 代理组节点选择策略。`:min_moving_avg` 取延迟移动平均值最小的节点，`:random` 随机选择，`:fixed` 使用原生 `fixed(0)` 选择组内第一个节点。 |
| `direct_domains:` | `String \| Array<String> \| nil` | `nil` | 按域名后缀匹配直连流量。 |
| `proxy_domains:` | `String \| Array<String> \| nil` | `nil` | 按域名后缀匹配代理流量。 |
| `fallback:` | `Symbol` | `:proxy` | 应用到未匹配任何规则的流量，接受 `:proxy` 或 `:direct`。 |
| `routing_rules:` | `String \| Array<String> \| nil` | `nil` | 按顺序声明完整的流量匹配规则，通过 `fallback:` 设置兜底。与 `direct_domains:`、`proxy_domains:` 互斥。 |
| `dns:` | `Hash \| nil` | `nil` | 配置 DNS 监听、上游以及请求和响应分流。省略时使用 dae 自身的 DNS 行为。 |
| `dns_health_check:` | `Hash \| nil` | `nil` | 周期检查 DNS 链路，控制一条带健康超时的 nftables 本地重定向。映射按整体参与合并。 |
| `geo_data:` | `String \| nil` | `nil` | 包含 `geoip.dat` 和 `geosite.dat` 的工作区相对目录。省略时由 dae 查找默认数据。 |
| `extra_config:` | `String \| Array<String> \| nil` | `nil` | 在原生 `global` 段末尾追加白名单项。可写多行字符串或单行字符串数组。 |

### 节点、订阅与接口

- 至少声明一个节点或订阅。两个参数都接受单个带 `@/` 前缀的工作区 `.age` 路径或非空数组，按首次出现去重。每份密文保存一条节点或订阅 URL。
- 节点接受 `socks5://`、`http://`、`https://`、`ss://`、`ssr://`、`vmess://`、`vless://`、`trojan://`、`tuic://`、`juicity://`、`hysteria2://`、`hy2://`、`anytls://`、`shadowtls://` 的常见链接格式。订阅入口仅接受 `https://`。录入一个完整 URI，备注中的 Unicode 字符及空格须用 UTF-8 百分号编码。校验拒绝尾随换行之外的原始空白、控制字符、单引号、双引号、反斜杠、无效百分号转义以及链式节点。
- 校验节点的服务器名称或 IP、端口及协议所需的 UUID 或认证字段。Shadowsocks、ShadowsocksR 和 VMess 的常见 Base64 链接还须能解出所需字段。端口范围为 `1..65535`，HTTP、HTTPS 和 Hysteria2 节点可省略端口。URI 中的 IPv6 地址用方括号包裹。
- WAN 和 LAN 至少一侧启用。接口列表接受单个名称或非空数组，按首次出现去重。名称限 1–15 个 ASCII 字母、数字、下划线、点或连字符，排除 `.`、`..` 和 `auto`。同一字面接口不能出现在两侧。WAN 可写成 `[:auto, "ppp0"]`，在启动时自动探测默认路由，同时绑定稍后出现的拨号接口。确认自动检测出的接口与 LAN 分离。

### 分流与透明代理端口

- 域名接受 ASCII 点分标签。标签以字母或数字开始和结尾，内部可含连字符。域名最长 253 字节，标签最长 63 字节。两组分别转小写、去重、排序，同名冲突会报错。后缀匹配包含域名本身及其子域。
- 省略 `routing_rules:` 时，直连规则先匹配 WAN 侧的本机 NetworkManager 和 OpenSSH 进程、源端口或目的端口为 `22` 的 TCP 流量，以及本地、私网、链路本地和多播等目的地址。然后依次匹配 `direct_domains:`、`proxy_domains:` 和 `fallback:`。父子域相交时，较早出现的直连规则优先。
- 设置 `routing_rules:` 时，按声明顺序写入至少一条原生规则，最后追加 `fallback:`。规则去向接受 `direct`、`must_direct`、`proxy` 和 `block`。完整规则接管上述直连预设，须显式将管理端口、管理进程及本地或私网流量放在代理和丢弃规则之前。
- dae 主要通过经由自身的 DNS 响应关联域名与目的 IP。使用加密 DNS、回环解析、客户端缓存或静态 `hosts` 时，查询可能绕过这个过程。若 dae 也未从其他查询或可嗅探流量获知域名，且未命中前置直连规则，流量使用 `fallback:`。[dae 分流原理](https://github.com/daeuniverse/dae/blob/v2.1.3/docs/en/how-it-works.md#traffic-splitting-principle)
- 经 dae 路由的目的端口 `53` TCP 和 UDP 流量即使命中 `direct`，仍可由 dae 的 DNS 模块处理。LAN 客户端访问网关本机的 `53` 端口也适用。回环接口上的查询绕过 dae 钩子。[dae DNS 行为](https://github.com/daeuniverse/dae/blob/v2.1.3/docs/en/configuration/dns.md#dns)
- 透明代理端口从端口表 `:dae` 读取，默认 `12345`。可在主机入口用 `port :dae, 12346` 覆写，须为 `1..65535` 内的单个整数，并参与整机端口冲突检查。配置启用 `tproxy_port_protect`，此端口仅供 dae 的透明代理使用。

### DNS 上游与原生规则

| 参数 | 类型 | 默认值 | 说明 |
| --- | --- | --- | --- |
| `dns.bind:` | `Hash \| nil` | `nil` | 显式 DNS 监听。`address:` 为 IPv4 或 IPv6 字面地址，`port:` 为 `1..65535`，`protocol:` 为 `:tcp`、`:udp` 或 `:tcp_udp`。三项均必填，端口以 `:dae_dns` 登记整机冲突检查。 |
| `dns.upstreams:` | `Hash` | `{}` | 上游名称到 URI 的映射。名称须为 ASCII 标识符，由字母或下划线开头，后接字母、数字或下划线。`asis`、`accept` 和 `reject` 保留给 dae。同名键使用 String 和 Symbol 重复声明时构建失败。 |
| `dns.request.rules:` | `String \| Array<String>` | `[]` | 按顺序选择请求去向。右侧接受上游名称、`asis` 或 `reject`。 |
| `dns.request.fallback:` | `String \| Symbol` | `:asis` | 使用已声明的上游、`:asis` 或 `:reject`。 |
| `dns.response.rules:` | `String \| Array<String>` | `[]` | 按顺序处理响应。右侧接受上游名称、`accept` 或 `reject`。 |
| `dns.response.fallback:` | `String \| Symbol` | `:accept` | 使用已声明的上游、`:accept` 或 `:reject`。 |

- 上游 URI 支持 `udp`、`tcp`、`tcp+udp`、`tls`、`quic`、`https`、`h3` 和 `http3`，接受域名、IPv4 或方括号中的 IPv6，端口可省略。后三种协议可带路径。构建时拒绝用户信息、查询参数、片段、未知字段及未知的规则去向。响应可用 `upstream(...)` 匹配已声明的上游名称。重查时可先设 `upstream(secondary) -> accept`，再把其他响应送往 `secondary`。
- DNS 和流量规则均使用单行原生格式 `匹配条件 -> 去向`，可用 `!` 和 `&&` 组合匹配器。参数可以用单引号或双引号包裹，IPv6 字面量须加引号。多行字符串和单行字符串数组都可用，空行及整行 `#` 注释会被略过。配置段、`include`、`fallback` 指令和自定义 `ext:` 路径在构建时被拒绝。

### DNS 健康检查

| 参数 | 类型 | 默认值 | 说明 |
| --- | --- | --- | --- |
| `redirect:` | String / Symbol | **必填** | `network/nftables` 中设置 `health_timeout:` 的 `local_redirect` 名称，使用 1–32 个小写字母、数字或下划线，以字母开头。 |
| `backend:` | String | **必填** | DNS 后端的回环 IP，直查 UDP 端口 53。 |
| `local_name:` | String | **必填** | 经 dae 以 UDP 和 TCP 查询的本地域名。 |
| `expected_address:` | String | **必填** | 本地域名应答中必须包含的 IPv4 地址。 |
| `direct_name:` / `proxy_name:` | String | **必填** | 两个不同的探测后缀，分别用直连和代理上游查询。每轮对后缀的随机子域查询 A 记录，须得到该子域的有效 A 应答。 |
| `direct_upstream:` / `proxy_upstream:` | String / Symbol | **必填** | `dns.upstreams:` 中两个不同的上游端点。为代理上游端点配置显式的流量规则，使查询确实经代理节点。 |
| `interval:` | Integer | `5` | 探测周期，单位秒，范围 `2..3600`。 |
| `timeout:` | Integer | `2` | 每项 DNS 查询的超时秒数，范围 `1..30`，须小于周期。 |
| `failure_threshold:` / `recovery_threshold:` | Integer | `3` | 连续失败和成功的次数，范围 `1..60`。达到相应阈值后撤回或开启重定向。 |

健康检查要求 `:tcp_udp` 监听一个具体 IPv4 地址。模块在 DNS 请求和应答规则首部为随机探测子域选择并接受指定上游，普通查询继续使用用户的规则。直连和代理后缀应各自支持随机子域的 A 记录。后端也用直连后缀的另一随机子域查询，便于区分 DNS 后端故障与 dae 或代理故障。

本地重定向的目的地址、目标端口和双协议须与 `dns.bind:` 匹配，开启和续期时会向 nftables 接口核对。先为发往网关基础 DNS 端口和 dnsmasq 上游的 DNS 流量设置 `must_direct`，使网关在没有重定向规则时可以直接服务，并避免 DNS 回环。健康超时须给探测周期和调度留出余量。按默认探测参数可设置 `health_timeout: 20`。

### GeoIP 和 GeoSite 数据

`geo_data:` 所在目录须含非空二进制文件 `geoip.dat` 与 `geosite.dat`。从工作区根目录解释此路径，符号链接解析后也须留在工作区内。两份文件的字节都参与构建指纹。设置 `geo_data:` 时，以下匹配项会引用相应的摘要文件。规则使用的分类须存在于所选数据中。

| 分类 | 流量规则 | DNS 规则 | 数据文件 |
| --- | --- | --- | --- |
| `geoip:` | `ip(...)`、`dip(...)` | 响应中的 `ip(...)` | `geoip.dat` |
| `geosite:` | `domain(...)` | 请求和响应中的 `qname(...)` | `geosite.dat` |

### `extra_config:` 约束

允许 `check_interval`、`check_tolerance` 和 `sniffing_timeout`，每行一项，每个键最多一次。时长用无前导零的十进制整数加 `ms`、`s`、`m` 或 `h`，例如 `check_interval: 30s`，换算后最多 `9223372036854ms`。`check_interval` 须大于零，其他两项可写 `0`，规范化为 `0ms`。另可写空行和以 `#` 开头的整行注释。受管字段、其它配置段及 `include` 均超出白名单。

<!-- #endregion params -->

## 受管资源与生效机制

### 受管资源

<!-- #region resources -->

| 资源 | 属主与权限 | 触发条件 | 说明 |
| --- | --- | --- | --- |
| 官方包 `dae` | — | `package:` 非 `nil` | 提供 `/usr/bin/dae` 和系统服务单元。 |
| 官方包 `python` | — | `package:` 非 `nil` | 提供落盘前校验器的运行环境。 |
| 官方包 `bind` | — | 启用健康检查且 `package:` 非 `nil` | 提供 `dig`。 |
| `/etc/dae/assets` | `root:root`，`0755` | 设置 `geo_data:` | 存放工作区提供的规则数据。 |
| `/etc/dae/assets/geoip-<sha256>.dat`、`geosite-<sha256>.dat` | `root:root`，`0644` | 设置 `geo_data:` | 文件名使用各自内容的 SHA-256。 |
| `/etc/dae/config.dae` | `root:root`，`0600` | 始终声明 | 原生主配置，含目标端解密的节点或订阅。 |
| `/etc/systemd/system/dae.service.d/50-dotm-config.conf` | `root:root`，`0644` | 始终声明 | 限制含凭据的诊断和 core 转储。绑定非回环 DNS 地址时排在 `network-online.target` 之后，启用健康检查时在服务启动前、停止后撤回授权。 |
| `/etc/dae/dotm-dns-health.py` | `root:root`，`0644` | 启用健康检查 | 执行带超时、互斥的周期探测，经固定接口控制 nftables 授权。落盘前校验 Python 语法。 |
| `dotm-dae-dns-health.service` 与 `dotm-dae-dns-health.timer` | 系统管理器 | 启用健康检查 | 定时器开机启动，调用一次性探测服务。定时器配置变化时重启定时器。 |
| `/run/dotm-dae-dns-health` | `root:root`，`0700` | 启用健康检查 | 由 systemd-tmpfiles 创建，保存本次启动的阈值计数和互斥锁。 |
| `systemd.enable "dae.service"` | — | 始终声明 | 使用包提供的服务入口，设置开机自启并确保运行。 |
| `action "restart-dae"` | `root` | 主配置、drop-in、受管规则数据或健康配置内容变化 | 用 `systemctl try-restart dae.service` 重启运行中的服务。 |

<!-- #endregion resources -->

### 校验与生效

<!-- #region validation -->

- **构建**。发起端检查参数及扩展键，使用确定性配置和 age 占位符，构建保持 `reusable: true`。节点和订阅密文随包传输，预览只报告敏感文件路径、属性和内容是否变化。
- **规则数据更新**。新摘要的数据文件先落盘，主配置校验及发布后才使用这些文件。校验失败时，原主配置及其引用的数据仍可用。切换成功后，旧数据按 dotm 的删除候选流程处理。
- **落盘前校验**。应用时目标机用 age 解密，检查 UTF-8 并移除尾随 CR/LF，按 `format: :json_string` 转义节点或订阅。`validate:` 用 Python 标准库离线检查 URI，再用 `/usr/bin/dae validate -c <路径>` 检查最终配置和规则引用的数据。为满足 dae 的 `.dae` 后缀要求，校验器在同目录创建并清理指向暂存文件的临时链接。失败时清理暂存文件、保留原配置及已有备份，本次不生成该文件的备份，也不执行重启动作。dotm 隐藏敏感文件校验输出。
- **首次安装软件包**。若 pacman 在预检之后创建默认配置，而本轮预览未列出覆盖所需的加密备份，dotm 保留已安装的软件包及其原配置并停止。重新预览核对备份，再应用一次。
- **首次在线启用 LAN 绑定**。使用默认的 `auto_config_kernel_parameter: false` 时，先将 LAN 接口、地址和 `system/base` 的转发设置作为基础配置应用，再启用 dae。dotm 在普通应用中先启动需启用的服务，后执行 `apply-system-sysctl`。在目标机确认 `net.ipv4.ip_forward` 已为 `1`，且每个代理 LAN 的 IPv4、IPv6 接口转发均为 `1`。dae 2.1.3 即使搭配仅启用 IPv4 的 PPPoE，也会检查 LAN 的 `net/ipv6/conf/<LAN>/forwarding`。启用 IPv4 全局转发后，将 `net.ipv4.conf.all.send_redirects` 和每个代理 LAN 的 `net/ipv4/conf/<LAN>/send_redirects` 均设为 `0`，并在启动 dae 前确认实际值。
- **运行**。`systemd.enable` 启用包提供的服务。配置、drop-in 或受管规则数据内容变化后，`restart-dae` 让已运行的服务读取新配置。systemd 屏蔽进程原始输出并限制 core 转储，继续报告单元状态和退出码。离线校验通过后，仍须在服务运行时核验接口、端口占用、eBPF 加载、实际命中规则以及节点认证与连通性。
- **DNS 监听就绪**。首次启用非回环 DNS 监听前，用 `ip address show dev <接口>` 确认该接口已有配置的监听地址。`network-online.target` 的就绪范围取决于网络管理器。若地址晚于 dae 启动或曾暂时消失，待地址恢复后用 `ss -lntu` 检查监听，并向 `dns.bind:` 地址和端口发起本地探测。即使 `dae.service` 显示 `active`，监听缺失时也需要重启服务，再验证声明的 TCP、UDP 协议。
- **DNS 降级**。每轮并行测试本地 UDP、TCP、直连、代理和后端；同一服务实例只执行一轮。连续成功达到阈值后才开启，已健康时仅在成功轮次续期。连续失败、服务停止或授权过期会让新连接回到基础 DNS。重定向规则重载或授权过期后重新累计恢复次数。已有 NAT 连接跟踪条目可继续使用旧映射，验证切换时应从不同源端口建立新查询。
- **DNS 故障诊断**。通过 `journalctl -u dotm-dae-dns-health.service` 查看降级原因与恢复时间。诊断只记录状态及所失败的探测类别。探测进程停止时，nftables 在配置的超时后自行过期。
- **订阅下载**。配置 `disable_waiting_network: true` 跳过 dae 启动时的通用外网探测。dae 在运行时下载订阅，按照自身 HTTP 客户端规则处理重定向。请使用可信的订阅源并确认其重定向保持 HTTPS。dae 2.1.3 将有效的远程订阅缓存到 `/etc/dae/persist.d/`，新建目录和缓存文件的权限分别为 `0700` 和 `0600`，获取失败时可使用已有缓存。[dae 订阅与缓存实现](https://github.com/daeuniverse/dae/blob/v2.1.3/common/subscription/subscription.go)
- **Arch LiveCD 安装**。使用目标根的校验工具检查暂存配置，持久化服务开机启用状态。即时启停和 `restart-dae` 在安装阶段跳过，服务从目标系统开机时加载配置。

<!-- #endregion validation -->

[落盘前校验](../target.md#writes) · [主机内核参数](../system/base.md) · [敏感项格式与授权](../secrets.md#secrets) · [dae 原生配置](https://github.com/daeuniverse/dae/blob/v2.1.3/example.dae)

## 安全边界、备份与撤回

<!-- #region withdrawal -->

启用 WAN 或 LAN 绑定需要 Linux 5.17 或更新内核及 dae 所需的 eBPF、BTF 等内核选项。部署前核对现有 dae 单元、接口、默认路由、策略路由、流量控制和防火墙。dotm 只声明配置与服务。作为网关使用时，管理员须配置下游路由、转发和防火墙。即使 `auto_config_kernel_parameter: false`，dae 启动仍会为透明代理设置自己的运行时网络参数，包括主机的 IPv4 反向路径和 ARP 过滤设置及 `dae0` 虚拟接口参数。[内核要求](https://github.com/daeuniverse/dae/blob/v2.1.3/docs/en/README.md#linux-kernel-requirements) · [网关内核参数](https://github.com/daeuniverse/dae/blob/v2.1.3/docs/en/user-guide/kernel-parameters.md)

部署前检查 `dae0` 接口和 `daens` 网络命名空间是否与现有资源冲突，保留独立管理通道，并为使用其他命名空间的服务准备恢复方案。dae 2.1.3 恢复被内核锁定的旧 `daens` 挂载时，可能用 tmpfs 覆盖 `/run/netns`，导致同目录的其他条目在停止 dae 后仍不可见。[dae 命名空间恢复实现](https://github.com/daeuniverse/dae/blob/v2.1.3/control/netns_utils.go#L710-L770)

首次覆盖未受管的 `/etc/dae/config.dae` 内容时，dotm 用工作区 age 公钥加密原件，在同目录创建 `.bak` 后缀备份，并报告实际路径。检查旧配置引用的文件和原有服务 drop-in，以便恢复原启动方式。

1. **撤回单项**。从分流、DNS、接口、节点或订阅中移除对应项。传 `nil` 可清空相应参数。撤回健康检查前，停用 `dotm-dae-dns-health.timer`，停止 `dotm-dae-dns-health.service`，通过 `/etc/dotm-nftables/local-redirect-health disable <规则名>` 撤回授权，再传 `dns_health_check: nil` 并处理删除候选。至少保留一侧接口绑定以及一个节点或订阅。撤掉 `geo_data:` 前核对剩余规则能否使用默认数据。先预览再应用，服务重启时经 dae 的连接可能中断。先解除所有引用，再删除不用的 age 条目。保留旧配置恢复所需的数据，再处理其余删除候选。
2. **撤回模块**。先撤回 DNS 健康检查和相应的 nftables 重定向。通过控制台或独立管理通道停用服务，移除所有模块引用并显式声明 `systemd.disable "dae.service", scope: :system`。预览后应用，确认停止和关闭自启，再处理配置、drop-in 与规则数据的删除候选。按原先的恢复计划检查加密备份及 dae 自行写入的 `/etc/dae/persist.d/` 订阅缓存，停止服务后按需清理含凭据的缓存。
3. **恢复接管前配置**。确认 dotm 的 drop-in 已移除。用 `dotm decrypt <备份路径> -o <受保护的新文件>` 解密到仅管理员可访问的临时路径，恢复备份配置引用的 GeoIP 和 GeoSite 文件。离线校验通过后，按旧启动方式恢复配置与文件权限。重新加载 systemd，再按原先的服务启用状态启动或维持停止。
4. **实机核验及防自锁**。首次应用、绑定接口变更及撤回时，保持带外控制台或独立 SSH 路径可用。TCP 22 与进程直连规则不能覆盖所有定制 SSH 端口、转发路径和 VPN 管理流量。用独立的新会话确认能登录，核对 `systemctl status dae.service`、实际路由及上下游连通，再结束原管理会话。撤回后依据原网络基线核对转发及运行时内核参数。

<!-- #endregion withdrawal -->

[原位备份与删除候选](../target.md#backups) · [敏感备份解密](../secrets.md#secrets)
