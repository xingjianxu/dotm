# `network/dae` 内置模块

## 定位与作用域

`network/dae` 声明 `scope :system`，在 Arch Linux 上为本机或下游 LAN 提供 dae 透明代理。各处引用合并为每台主机一个实例。`direct:` 和 `proxy:` 按子键合并，同一子键的值与其他参数一样按整体比较。不同值由主机入口显式裁决。[内置模块解析与合并](../declarations.md#builtin) · [Arch 软件包](https://archlinux.org/packages/extra/x86_64/dae/)

```ruby
use_module "network/dae", node_secrets: "@/secrets/dae.office-node.age"
```

## 参数与逃生舱

<!-- #region params -->

| 参数 | 类型 | 默认值 | 说明 |
| --- | --- | --- | --- |
| `package:` | `String \| nil` | `"dae"` | 安装 Arch 官方包 `dae` 和 `python`。传 `nil` 跳过本模块的全部包声明，目标机须自行提供相应程序和读取 `/etc/dae/config.dae` 的 `dae.service`。内置数据另有 Python 版本、服务重载和初始文件要求。 |
| `node_secrets:` | `String \| Array<String> \| nil` | `nil` | 节点的 `.age` 密文路径。每项解密为一条 dae 节点 URI。 |
| `subscription_secrets:` | `String \| Array<String> \| nil` | `nil` | 订阅的 `.age` 密文路径。每项解密为一个 HTTPS 订阅 URL。 |
| `wan_interface:` | `:auto \| String \| Array<String \| :auto> \| nil` | `:auto` | 绑定 WAN 接口以代理本机流量。`:auto` 可与显式接口写在同一列表中，`nil` 关闭 WAN 绑定。 |
| `lan_interface:` | `String \| Array<String> \| nil` | `nil` | 绑定一个或多个 LAN 接口以代理经由本机的下游流量。 |
| `auto_config_kernel_parameter:` | `Boolean` | `false` | 允许 dae 自动配置转发等网关内核参数。 |
| `log_level:` | `Symbol` | `:warn` | 接受 `:error`、`:warn` 或 `:info`，写入 dae 原生配置。 |
| `policy:` | `Symbol` | `:min_moving_avg` | 代理组节点选择策略。`:min_moving_avg` 取延迟移动平均值最小的节点，`:random` 随机选择，`:fixed` 使用原生 `fixed(0)` 选择组内第一个节点。 |
| `direct:` | `Hash` | `{}` | **`by_key`**。通过域名后缀、GeoSite 和 GeoIP 匹配直连流量。 |
| `proxy:` | `Hash` | `{}` | **`by_key`**。通过域名后缀、GeoSite 和 GeoIP 匹配代理流量。 |
| `routing_rules:` | `String \| Array<String> \| nil` | `nil` | 按声明顺序执行至少一条原生流量规则，接管默认直连预设，优先于 `direct:` 和 `proxy:` 中的规则。 |
| `fallback:` | `Symbol` | `:proxy` | 应用到未匹配任何规则的流量，接受 `:proxy` 或 `:direct`。 |
| `dns:` | `Hash \| nil` | `nil` | 配置 DNS 监听、上游以及请求和响应分流。省略时使用 dae 自身的 DNS 行为。 |
| `geo_data:` | `:loyalsoldier \| String \| nil` | `:loyalsoldier` | 选择内置 Loyalsoldier 数据、工作区相对目录或 dae 原生数据查找。 |
| `geo_update:` | `Boolean` | `true` | 为内置数据开启定时更新。设为 `false` 停用定时器。选择工作区目录或 `nil` 时不能显式设为 `true`。 |
| `extra_config:` | `String \| Array<String> \| nil` | `nil` | 在原生 `global` 段末尾追加白名单项。可写多行字符串或单行字符串数组。 |

### 节点、订阅与接口

- 至少声明一个节点或订阅。两个参数都接受单个 `.age` 路径或非空数组，支持相对路径及 `@/` 工作区路径，按解析后的路径和首次出现顺序去重。每份密文保存一条节点或订阅 URL。
- 节点接受 `socks5://`、`http://`、`https://`、`ss://`、`ssr://`、`vmess://`、`vless://`、`trojan://`、`tuic://`、`juicity://`、`hysteria2://`、`hy2://`、`anytls://`、`shadowtls://` 的常见链接格式。订阅入口仅接受 `https://`。录入一个完整 URI，备注中的 Unicode 字符及空格须用 UTF-8 百分号编码。校验拒绝尾随换行之外的原始空白、控制字符、单引号、双引号、反斜杠、无效百分号转义以及链式节点。
- 校验节点的服务器名称或 IP、端口及协议所需的 UUID 或认证字段。Shadowsocks、ShadowsocksR 和 VMess 的常见 Base64 链接还须能解出所需字段。端口范围为 `1..65535`，HTTP、HTTPS 和 Hysteria2 节点可省略端口。URI 中的 IPv6 地址用方括号包裹。
- WAN 和 LAN 至少一侧启用。接口列表接受单个名称或非空数组，按首次出现去重。名称限 1–15 个 ASCII 字母、数字、下划线、点或连字符，排除 `.`、`..` 和 `auto`。同一字面接口不能出现在两侧。WAN 可写成 `[:auto, "ppp0"]`，在启动时自动探测默认路由，同时绑定稍后出现的拨号接口。确认自动检测出的接口与 LAN 分离。

### 分流与透明代理端口

`direct:` 和 `proxy:` 接受相同的可选子键。

| 参数 | 类型 | 默认值 | 说明 |
| --- | --- | --- | --- |
| `domains:` | `String \| Array<String> \| nil` | `nil` | 生成 `domain(suffix: 'example.com')`。同一出口的域名合并为一条规则，匹配域名本身及其子域。 |
| `geosite:` | `String \| Array<String> \| nil` | `nil` | 每个分类生成一条 `domain(geosite:google)` 规则。 |
| `geoip:` | `String \| Array<String> \| nil` | `nil` | 每个分类生成一条 `dip(geoip:cn)` 规则。 |
| `cidrs:` | `String \| Array<String> \| nil` | `nil` | 接受 IPv4/IPv6 CIDR 网络地址（须为零主机位），生成 `dip(...) -> direct\|proxy`（IPv6 加单引号）。保留默认管理与私网直连预设。 |

- 四个子键均接受单个非空字符串或非空字符串数组。域名和 Geo 分类先转为小写，所有列表去重和排序。域名接受 ASCII 点分标签，以字母或数字开始和结尾，内部可含连字符。域名最长 253 字节，标签最长 63 字节。Geo 分类允许 ASCII 字母、数字及 `_`、`.`、`!`、`@`、`-`，例如 `geolocation-!cn`。
- 同类同名只能声明给一个出口。相同名称可用于不同类型，例如 GeoSite 的 `cn` 和 GeoIP 的 `cn`。父子域名或 Geo 分类的实际覆盖范围相交时，按下表顺序首次命中。原生规则可与这些规则重叠。
- 多个 feature 可为同一出口声明不同子键。同键列表作为整体参与比较。多个 feature 的同键取值不同时，由主机显式覆盖。主机可用 `direct: { geoip: nil }` 仅撤回继承的 GeoIP 项。覆盖或撤回须沿用原键的拼写和类型。同一个出口中 String 和 Symbol 的同名键会报错，未知键也会报错。`direct: {}` 保留继承项，`direct: nil` 会报错，`proxy:` 同理。

规则按以下固定顺序生成，Hash 键的书写顺序不影响结果。

| 优先级 | 来源 | 出口 |
| --- | --- | --- |
| 1 | `routing_rules:` 或默认管理连接及私网直连预设 | 按规则决定 |
| 2 | `direct.domains` | `direct` |
| 3 | `proxy.domains` | `proxy` |
| 4 | `direct.geosite` | `direct` |
| 5 | `proxy.geosite` | `proxy` |
| 6 | `direct.geoip` | `direct` |
| 7 | `proxy.geoip` | `proxy` |
| 8 | `direct.cidrs` | `direct` |
| 9 | `proxy.cidrs` | `proxy` |
| 10 | `fallback:` | `direct` 或 `proxy` |

- 省略 `routing_rules:` 时，默认预设直连 WAN 侧的本机 NetworkManager 和 OpenSSH 进程、源端口或目的端口为 `22` 的 TCP 流量，以及目的地址为本地、私网、链路本地或多播等的流量。
- 设置 `routing_rules:` 时，原生规则接管整组默认预设，按声明顺序执行，接受 `direct`、`must_direct`、`proxy` 和 `block`。如需保护管理连接，先声明管理进程及实际 SSH 端口的 TCP 源端口和目的端口规则，再声明所需的本地、私网、代理和丢弃规则。
- dae 主要通过经由自身的 DNS 响应关联域名与目的 IP。使用加密 DNS、回环解析、客户端缓存或静态 `hosts` 时，查询可能绕过这个过程。若 dae 也未从其他查询或可嗅探流量获知域名，且其他匹配条件也未命中，流量使用 `fallback:`。[dae 分流原理](https://github.com/daeuniverse/dae/blob/v2.1.3/docs/en/how-it-works.md#traffic-splitting-principle)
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

### GeoIP 和 GeoSite 数据

- 省略 `geo_data:` 或设置 `:loyalsoldier` 时，DNS、`routing_rules:`、`direct:` 和 `proxy:` 共用内置数据。实际使用 GeoIP 或 GeoSite 分类时才初始化数据，只声明域名后缀、普通字符串或注释时无需初始化。
- 传入目录时，目录须含非空二进制文件 `geoip.dat` 与 `geosite.dat`。从工作区根目录解释此路径，符号链接解析后也须留在工作区内。两份文件的字节都参与构建指纹。模块将下表匹配项改为 `ext:` 引用，指向相应的摘要文件。例如 `domain(ext:'assets/geosite-<sha256>.dat:cn')`。
- 使用内置数据或工作区目录时，构建期会按以下对应关系检查匹配器与分类前缀。显式设置 `geo_data: nil` 时，保留规则的原生写法，由 dae 按自身顺序查找数据。所有模式下，目标端通过 `dae validate` 检查分类在所选数据中是否存在。
- 内置数据更新器用 `hashlib.file_digest` 计算摘要，需要 Python 3.11 或更新版。传 `package: nil` 时，管理员须自行提供相应的 `/usr/bin/python`，并确保 `dae.service` 配有 `ExecReload=`，可通过 `systemctl reload dae.service` 重载。首次离线部署还需要 dotm Arch 包提供的初始数据。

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
| 官方包 `python` | — | `package:` 非 `nil` | 提供落盘前校验器和数据更新程序的运行环境。 |
| `/etc/dae/assets` | `root:root`，`0755` | `geo_data:` 为工作区目录 | 存放工作区提供的规则数据。 |
| `/etc/dae/assets/geoip-<sha256>.dat`、`geosite-<sha256>.dat` | `root:root`，`0644` | `geo_data:` 为工作区目录 | 文件名使用各自内容的 SHA-256。 |
| `/usr/share/dotm/geo/loyalsoldier-v2ray-rules-dat/` | `root:root`，目录 `0755`，数据 `0644` | 安装 dotm Arch 包 | 提供经过打包校验的固定版初始数据。 |
| `/var/lib/loyalsoldier-v2ray-rules-dat/` | `root:root`，目录 `0755`，数据 `0644` | 启用内置数据 | 持久保存当前使用的 `geoip.dat` 和 `geosite.dat`。正常完成更新后仅保留这两份文件。 |
| `/usr/local/lib/dotm/dae-geo-update.py` | `root:root`，`0644` | 启用内置数据 | 初始化和更新数据。由 Python 执行。 |
| `/etc/dae/config.dae` | 继承目标机属性 | 始终声明 | 原生主配置，关联选定的 `dae` 包与 `dae.service`，含目标端解密的节点或订阅。 |
| `/etc/systemd/system/dae.service.d/50-dotm-config.conf` | `root:root`，`0644` | 启用内置数据 | 仅包含功能所需的 `ExecCondition=`（离线初始化数据）与 `Environment=DAE_LOCATION_ASSET=/var/lib/loyalsoldier-v2ray-rules-dat`。 |
| `loyalsoldier-v2ray-rules-dat-update.service` 和 `loyalsoldier-v2ray-rules-dat-update.timer` | `root:root`，单元文件 `0644` | 启用内置数据 | 执行单次更新（`TimeoutStartSec=5m`）并安排定期触发。仅在 `geo_update: true` 时启用定时器。 |
| `systemd.enable "dae.service", try_restart_on: [...]` | — | 始终声明 | 使用包提供的服务入口，设置开机自启并确保运行；主配置、内置数据 drop-in（如存在）或受管的工作区规则数据内容变化后自动执行 `systemctl try-restart dae.service`。 |

<!-- #endregion resources -->

### 校验与生效

<!-- #region validation -->

- **构建**。发起端检查参数及扩展键，使用确定性配置和 age 占位符，构建保持 `reusable: true`。节点和订阅密文随包传输，预览只报告敏感文件路径、属性和内容是否变化。
- **工作区数据更新**。新摘要的数据文件先落盘，主配置校验及发布后才使用这些文件。校验失败时，原主配置及其引用的数据仍可用。切换成功后，旧数据按 dotm 的删除候选流程处理。
- **内置数据初始化**。dotm Arch 包随附从固定发布取得并核对 SHA-256 的两份数据，许可和署名见软件包中的 `/usr/share/licenses/dotm/loyalsoldier-v2ray-rules-dat/`。仅在启用内置数据时生成最小本地 drop-in，在软件包原有的启动前校验之前初始化运行目录，并指定数据查找路径。目标端落盘校验和服务启动均优先使用运行目录中的完整数据。两份都缺失时使用随包数据，可离线完成首次部署。已更新的数据跨重启保留，重复应用配置或升级软件包也不会覆盖它们。[Loyalsoldier 数据发布](https://github.com/Loyalsoldier/v2ray-rules-dat/releases)
- **内置数据权限**。运行目录须归 `root` 所有，属组和其他用户均不可写。已有数据须是由 `root` 所有的 `0644` 非空普通文件。目录或文件不符合要求、存在符号链接或只缺一份数据时，配置落盘校验及数据初始化或更新会拒绝继续。
- **内置数据更新**。定时器每天北京时间 07:00 触发，随机延迟最多 15 分钟，恢复运行后补触发错过的执行。目标机通过 HTTPS 查询 GitHub 最新发布，只下载 SHA-256 发生变化的文件。单文件下载设有 240 秒总时长上限，更新服务设有 `TimeoutStartSec=5m`。服务按同一发布的摘要核对两份候选文件，并用候选数据执行 `dae validate`。校验通过后替换文件，对运行中的 dae 执行 `systemctl reload dae.service`。数据相同时跳过重载。下载或校验失败保留现用数据，替换或重载报错时尝试恢复。若触发时 `dotm apply` 正持有 `/run/dotm/apply.lock` 排他锁，更新会安全跳过并延至下次运行。日志只报告更新阶段和结果，隐藏 dae 校验与重载的原始输出。
- **落盘前校验**。应用时目标机用 age 解密，检查 UTF-8 并移除尾随 CR/LF，按 `format: :json_string` 转义节点或订阅。`validate:` 用 Python 标准库离线检查 URI，再用 `/usr/bin/dae validate -c <路径>` 检查最终配置和规则引用的数据。为满足 dae 的 `.dae` 后缀要求，校验器在同目录创建并清理指向暂存文件的临时链接。失败时清理暂存文件、保留原配置及已有备份，本次不生成该文件的备份，也不执行重启动作。dotm 隐藏敏感文件校验输出。
- **首次安装软件包**。预览列出待安装包与待确定属性。安装创建默认配置后，dotm 可在同一轮继承属性、校验暂存内容并加密备份包内原配置。若无法确认新文件由本轮软件包安装生成，dotm 保留原件。
- **首次在线启用 LAN 绑定**。使用默认的 `auto_config_kernel_parameter: false` 时，先将 LAN 接口、地址和 `system/base` 的转发设置作为基础配置应用，再启用 dae。dotm 在普通应用中先启动需启用的服务，后执行 `apply-system-sysctl`。在目标机确认 `net.ipv4.ip_forward` 已为 `1`，且每个代理 LAN 的 IPv4、IPv6 接口转发均为 `1`。dae 2.1.3 即使搭配仅启用 IPv4 的 PPPoE，也会检查 LAN 的 `net/ipv6/conf/<LAN>/forwarding`。启用 IPv4 全局转发后，将 `net.ipv4.conf.all.send_redirects` 和每个代理 LAN 的 `net/ipv4/conf/<LAN>/send_redirects` 均设为 `0`，并在启动 dae 前确认实际值。
- **运行**。`systemd.enable` 启用包提供的服务。未启用内置数据时不生成 systemd drop-in（Arch 官方 `dae` 2.1.3+ 自带的 `dae.service` 已包含 `Wants=network-online.target` 与 `After=network-online.target`）；启用内置数据时仅生成用于初始化与指定数据目录的最小 drop-in，不再添加 `LimitCORE=0`、`StandardOutput=null`、`StandardError=null`。配置、内置数据 drop-in 或受管工作区规则数据内容变化后，内建 `try_restart_on:` 让已运行的服务读取新配置；仅修改更新脚本本身不会重启正在运行的 dae。离线校验通过后，仍须在服务运行时核验接口、端口占用、eBPF 加载、实际命中规则以及节点认证与连通性。
- **DNS 监听就绪**。首次启用非回环 DNS 监听前，用 `ip address show dev <接口>` 确认该接口已有配置的监听地址。`network-online.target` 的就绪范围取决于网络管理器。若地址晚于 dae 启动或曾暂时消失，待地址恢复后用 `ss -lntu` 检查监听，并向 `dns.bind:` 地址和端口发起本地探测。即使 `dae.service` 显示 `active`，监听缺失时也需要重启服务，再验证声明的 TCP、UDP 协议。
- **订阅下载**。配置 `disable_waiting_network: true` 跳过 dae 启动时的通用外网探测。dae 在运行时下载订阅，按照自身 HTTP 客户端规则处理重定向。请使用可信的订阅源并确认其重定向保持 HTTPS。dae 2.1.3 将有效的远程订阅缓存到 `/etc/dae/persist.d/`，新建目录和缓存文件的权限分别为 `0700` 和 `0600`，获取失败时可使用已有缓存。[dae 订阅与缓存实现](https://github.com/daeuniverse/dae/blob/v2.1.3/common/subscription/subscription.go)
- **Arch LiveCD 安装**。使用目标根的校验工具检查暂存配置，持久化服务开机启用状态。即时启停和 `try_restart_on:` 重启在安装阶段跳过，服务从目标系统开机时加载配置。

<!-- #endregion validation -->

[落盘前校验](../target.md#writes) · [主机内核参数](../system/base.md) · [敏感项格式与授权](../secrets.md#secrets) · [dae 原生配置](https://github.com/daeuniverse/dae/blob/v2.1.3/example.dae)

## 安全边界、备份与撤回

<!-- #region withdrawal -->

启用 WAN 或 LAN 绑定需要 Linux 5.17 或更新内核及 dae 所需的 eBPF、BTF 等内核选项。部署前核对现有 dae 单元、接口、默认路由、策略路由、流量控制和防火墙。dotm 只声明配置与服务。作为网关使用时，管理员须配置下游路由、转发和防火墙。即使 `auto_config_kernel_parameter: false`，dae 启动仍会为透明代理设置自己的运行时网络参数，包括主机的 IPv4 反向路径和 ARP 过滤设置及 `dae0` 虚拟接口参数。[内核要求](https://github.com/daeuniverse/dae/blob/v2.1.3/docs/en/README.md#linux-kernel-requirements) · [网关内核参数](https://github.com/daeuniverse/dae/blob/v2.1.3/docs/en/user-guide/kernel-parameters.md)

部署前检查 `dae0` 接口和 `daens` 网络命名空间是否与现有资源冲突，保留独立管理通道，并为使用其他命名空间的服务准备恢复方案。dae 2.1.3 恢复被内核锁定的旧 `daens` 挂载时，可能用 tmpfs 覆盖 `/run/netns`，导致同目录的其他条目在停止 dae 后仍不可见。[dae 命名空间恢复实现](https://github.com/daeuniverse/dae/blob/v2.1.3/control/netns_utils.go#L710-L770)

首次覆盖未受管的 `/etc/dae/config.dae` 内容时，dotm 用工作区 age 公钥加密原件，在同目录创建 `.bak` 后缀备份，并报告实际路径。检查旧配置引用的文件和原有服务 drop-in，以便恢复原启动方式。

1. **撤回单项**。从分流、DNS、接口、节点或订阅中移除对应项。撤回继承的分流项时，在主机声明中用同一子键设为 `nil`，例如 `direct: { geoip: nil }`，保留其他分流项。至少保留一侧接口绑定以及一个节点或订阅。用 `geo_update: false` 停止定时更新，仍可手动启动更新服务。切换 `geo_data:` 时，先核对剩余规则在新来源中使用的分类。切换到其他数据源或移除最后一处内置 Geo 引用后，dotm 停止定时器，drop-in、更新脚本和更新单元文件进入删除候选。先预览再应用，服务重启时经 dae 的连接可能中断。先解除所有引用，再删除不用的 age 条目。保留旧配置恢复所需的数据，再处理其余删除候选。
2. **撤回模块**。先撤回指向 dae 监听端口的 nftables 重定向。通过控制台或独立管理通道操作：若使用内置数据，先停用 `loyalsoldier-v2ray-rules-dat-update.timer`，并等待正在运行的更新服务结束。移除所有模块引用并显式声明 `systemd.disable "dae.service", scope: :system`（若曾启用内置数据，一并禁用更新定时器）。预览后应用，确认停止和关闭自启，再处理配置、规则数据、更新脚本、更新单元及 drop-in 的删除候选（若曾由旧版本生成 `/etc/systemd/system/dae.service.d/50-dotm-config.conf`，一并清理）。按原先的恢复计划检查加密备份及 `/etc/dae/persist.d/` 订阅缓存。确认无需恢复且没有其他消费者后，再按需清理 `/var/lib/loyalsoldier-v2ray-rules-dat/` 和含凭据的缓存。
3. **恢复接管前配置**。确认 dotm 的 drop-in 已移除。用 `dotm secret decrypt <备份路径> -o <受保护的新文件>` 解密到仅管理员可访问的临时路径，恢复备份配置引用的 GeoIP 和 GeoSite 文件。离线校验通过后，按旧启动方式恢复配置与文件权限。按需重新加载 systemd，再按原先的服务启用状态启动或维持停止。若仍使用内置数据但运行目录受损，先停止 dae 和更新单元，再恢复一对已知可用的数据，或移除两份运行数据并重新启动 dae 来恢复随包数据。
4. **实机核验及防自锁**。首次应用、绑定接口变更及撤回时，保持带外控制台或独立 SSH 路径可用。TCP 22 与进程直连规则不能覆盖所有定制 SSH 端口、转发路径和 VPN 管理流量。用独立的新会话确认能登录，核对 `systemctl status dae.service`、实际路由及上下游连通，再结束原管理会话。撤回后依据原网络基线核对转发及运行时内核参数。

### 迁移旧域名参数

把 `direct_domains: 值` 改为 `direct: { domains: 值 }`，把 `proxy_domains: 值` 改为 `proxy: { domains: 值 }`。旧参数已删除，包括显式传 `nil` 的调用在内，都会在构建时报告未知参数。仅迁移域名声明时生成的路由内容保持一致。

### 从旧版 DNS 健康检查升级

1. 保留独立管理连接，确认基础 DNS 已就绪。若旧定时器仍安装，运行 `sudo systemctl disable --now dotm-dae-dns-health.timer`。若旧探测服务仍在运行，运行 `sudo systemctl stop dotm-dae-dns-health.service`。若旧重定向单元仍安装，运行 `sudo systemctl disable --now dotm-nftables-local-redirect.service`。即使旧单元已移除，也用 `sudo nft list tables` 核对是否还有 `ip dotm_local_redirect`。若该表仍在，运行 `sudo nft destroy table ip dotm_local_redirect`。用新的 TCP、UDP 查询验证基础 DNS 路径，已有连接的 NAT 映射会随连接结束或到期。
2. 从工作区各处删去 `dns_health_check:` 和旧重定向规则中的 `health_timeout:`，包括值为 `nil` 的声明。要让查询直接进入基础 DNS，撤回对应的 `local_redirect:` 规则，继承项用同键 `nil` 撤回。要固定转发到 dae，保留重定向规则并确认 `dns.bind:` 匹配目标地址、端口及协议。静态重定向随当前 nftables 规则加载，在 dae 故障时仍然生效。若使用 dnsmasq，保留使基础 DNS 和 dnsmasq 上游查询绕过 dae 透明代理的规则。
3. 预览并应用新配置。若 `/etc/systemd/system/dae.service.d/50-dotm-config.conf` 仅含旧版模块配置且列为删除候选，本轮可确认删除该 drop-in。当前规则引用内置 Geo 数据时，模块会在同一路径写入新的 drop-in。首次交互式应用时，为其余旧文件选择 `[s] 暂跳过`，让 dotm 在下次预览时继续列出这些候选。默认的 `[K] 保留` 会结束跟踪。
4. 删除旧脚本前，用 `systemctl cat dae.service` 检查单元文件及 drop-in，再用 `systemctl show -p ExecStartPre -p ExecStopPost dae.service` 核对 systemd 已加载的命令。若仍有对 `/etc/dae/dotm-dns-health.py` 的调用，例如旧 drop-in 之前已结束跟踪或因文件变化跳过删除，只移除旧探测调用，保留其他本地设置和 Geo 数据配置。修改后运行 `sudo systemctl daemon-reload`，再次用上述两条命令核对磁盘上的配置和 systemd 已加载的命令，确认旧脚本的引用均已清除。
5. 从网关本机和 LAN 客户端用新的 TCP、UDP 查询验证所选的 DNS 路径。采用静态重定向时，核对 `ip dotm_nat` 中的重定向规则已加载。确认旧脚本引用已清除且 DNS 路径正常后，再预览并确认删除旧脚本 `/etc/dae/dotm-dns-health.py`、旧探测及重定向单元文件、`/etc/tmpfiles.d/50-dotm-dae-dns-health.conf` 和 `/etc/dotm-nftables/` 下的旧规则与辅助脚本。旧运行状态 `/run/dotm-dae-dns-health` 会在下次重启时清空。

<!-- #endregion withdrawal -->

[原位备份与删除候选](../target.md#backups) · [敏感备份解密](../secrets.md#secrets)
