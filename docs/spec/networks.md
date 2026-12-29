# `networks` 高级声明式 DSL

本文覆盖新旧两版网络语法。主机入口以 `dsl 2` 开头时使用[网络意图与 Arch 自动适配](top-level-dsl.md#network)。无版本标记时沿用原有入口和行为。

## 定位与分层

`networks` 收集拓扑、地址、服务和策略，经统一解析与校验后生成模块调用。新版由 Arch 适配表选出实现，调用与用户直接声明的模块合并。软件配置、文件校验和服务生命周期由各模块管理。

- 允许在主机入口、`include_file` 和 `feature` 中多次声明并跨文件合并。
- **禁止**在 `module` 入口内调用 `networks`。
- 处于 `for_user` 块内时自动归入系统作用域并输出警告。
- 编译器生成的 `ModuleCall` 携带 `generated: true` 标记（`host?` 返回 `false`），主机显式 `use_module` 可无缝覆盖单键或标量参数（包括 `mss_clamp`、`static_nameservers`、`node_secrets`、`subscription_secrets` 等）。

## 核心网络类型与地址模型

新版提供 `ethernet`、`lan`、`wan`、`pppoe`、`mesh`、`endpoint` 等拓扑声明，以及 `router`、`dns`、`ddns`、`firewall` 和 `proxy`。可在无标记主机中继续使用 `easytier` 和 `backend`。`bridge`、`bond`、`vlan`、`wifi`、`wireguard` 连接可以由 `use_module "network/networkmanager"` 配置。

- `Address` 基于 `IPAddr` 实现且不可变，提供 `address`、`cidr`、`prefix`、`subnet`、`network`、`netmask`、`broadcast`（仅 IPv4）、`family`、`host(offset)`、`contains?` 与 `overlaps?`。
- `networks do ... end` 内部的逻辑引用（`over:`、`via:`、`delegate`、`upstream`、`masquerade`、`forward`、`internet_via`、`proxy`）在 `resolve!` 统一解析，与书写顺序无关。
- 网络的 `interface` 是承载接口，`ifname` 是有效出口。有 PPPoE 时出口为拨号接口，独立和嵌套声明采用相同解析规则。独立 PPPoE 名下的两个属性均指向拨号接口。`addresses.to_a` 冻结地址全集，命名查询只冻结命名表。读取后改变已读属性须报告首次读取和变更位置。
- 主机和 feature 的网络块及嵌套声明可读取 `host_id`、`params`、`param_provided?`、`port(name, host: ...)`。端口查询复用现有读后冻结规则，块内不能登记端口或覆写端口。参数表为冻结的浅副本，参数值保留原有 Ruby 对象及来源。
- 块外通过 `net(name)` 查询已声明网络或端点，返回冻结的普通 Ruby 值（`String`、`Integer`、`Array<String>`），支持字符串插值、Hash 键、`use_module` 和 ERB 模板（`TemplateContext`）；首次读取的静态属性在后续修改时会触发读后冻结报错。

## DNS、PPPoE 与 sysctl 联动

- `dns { nameservers ... }` 配置本机 `/etc/resolv.conf`（编译为 `network/networkmanager` `static_nameservers:`，最多 3 个不同地址）。
- `dns { upstream ... }` 配置 `network/dnsmasq` 上游：传逻辑 PPPoE 符号时自动启用 `use_peer_dns: :file` 并通过 `module_output("network/pppoe", :dns_resolv_file)` 联动 `resolv_file:`；传字面 IP 时编译为 `upstreams:`。
- DHCP 整数区间在声明时转为闭区间，拒绝空区间。DNS 的 hosts 和 forward_zones 可分别独立启用 dnsmasq，模块调用与解释共用来源。domain、search 需要 DHCP 或 RA 地址池。
- 启用 `dnsmasq` 但未显式指定 `upstream` 时：若 `nameservers` 不含回环则自动回退为 `upstreams:`；若含回环地址则校验期报错避免回环死循环。
- 路由模式的内核设置使用规范键格式。全局键采用点号，如 `net.ipv4.ip_forward` 和 `net.ipv6.conf.all.forwarding`。接口键采用斜杠，如 `net/ipv6/conf/<ifname>/accept_ra`。新版由 `system/sysctl` 管理。无标记主机仍由 `system/base` 处理。
- PPPoE 承载口未声明地址时默认 `method: :disabled`；启用 `ra` 的 LAN 口保留 NetworkManager IPv6 链路本地能力。
- 单台 Arch 主机最多声明一个 `pppoe`、一个 `mesh` 和一个新版 `proxy`。新版把拨号配置名、变更重启和 `extra_config` 交给 `network/pppoe`，连接的 `extra_config` 交给 `network/networkmanager`。

## 动态 DNS {#ddns}

- 新版 `ddns :名称, ipv4:, ipv6:` 声明记录和取址方式。名称采用网络 DSL 的小写 Symbol 规则，至少启用一个地址族。Arch 选择支持 Cloudflare 的 `network/ddns-go` 模块。用同名键提供 `credentials:`，例如 `use_module "network/ddns-go", credentials: {home: "@/secrets/home.age"}`。无标记主机继续在 `ddns` 中传入 `token_secret:` 与可选的 `ttl:`。
- 地址族配置必填 `domains:`，可以选择 `interface:` 或 `urls:`。两项都省略时使用该地址族的默认公网查询。`interface:` 接受本机网卡名或逻辑网络 Symbol。逻辑引用在读完所有声明后解析，带 PPPoE 的 WAN 或直接引用 PPPoE 都使用拨号接口。远端 `endpoint`、未知网络和无本地接口的网络引用会报错。
- 相对 `.age` 路径按密文声明来源解析，`@/` 路径从工作区根目录解析。主机可在模块的 `updates:` 中替换整条配置。新版用 `updates: {home: nil}, credentials: {home: nil}` 撤回继承的更新及凭据。撤回最后一条时预览服务停用和文件撤回，再按模块规程应用。详见 [DDNS 模块参数与撤回](network/ddns-go.md#安全边界备份与撤回)。
- 存在声明时，`dotm networks --explain` 与 JSON 快照的 `ddns` 字段展示声明位置及各地址族的取址方式。接口取址展示解析后的网卡及所引用的逻辑名。这些信息反映 DSL 的推导，主机覆盖后的配置以构建产物为准。

## 防火墙、`internet_via` 与代理

- 遵循显式策略授权原则：仅声明接口不会隐式放通跨网转发。
- `firewall` 支持 `role`、`input_policy`、`forward_policy`、`ipv6_forward_policy`、`masquerade`、`forward`（IPv4/IPv6）、`allow_input`、`port_forward` 与 `mss_clamp`。新版的 `extra_config` 通过 `use_module "network/nftables"` 设置。
- 网关的 `forward_policy` 与 `ipv6_forward_policy` 分别选择 `:accept`、`:drop` 或 `:unmanaged`，执行顺序见 [nftables 转发策略](network/nftables.md#ipv4-与-ipv6-转发策略)。显式 `forward` 仅可搭配对应地址族的 `:drop`。省略 IPv6 策略时，有 IPv6 转发规则则推导为 `:drop`，否则为 `:unmanaged`。主机角色禁止显式配置 input_policy、forward_policy、ipv6_forward_policy、mss_clamp（含关闭）及网关规则。
- IPv4 forward 只接受接口对。IPv6 forward 可同时指定 destination、protocol、ports 或全部省略，显式 nil 视为无效。各规则表按展开后的键判重。新版在模块合并时比较主机裁决后的同键候选，异值冲突须标明两处来源。重复的相同规则只生成一次。最终 NAT 规则须满足不重叠约束。
- 防火墙先在声明处校验接口、地址、协议和端口，再将规范化后的值用于查询和编译。主机覆盖或撤回规则时也须通过声明校验。防火墙快照与生成的模块调用共用策略、规则键、接口及匹配条件，展示主机显式覆盖之前的结果。
- `masquerade` 自动按目标解析：普通/PPPoE 出口 → `out_interface`；`endpoint` → 物理承载口 + `destination: ip`；EasyTier（直连 + `remote_subnet`）→ 稳定命名的多条 `source_nat`。
- `lan` 块内 `internet_via :target` 自动展开 IPv4 `masquerade`、PPPoE `mss_clamp`、未显式指定时的默认 DNS 上游，以及启用 IPv6/RA/PD 时的 IPv6 `forward`。显式设置 `ipv6_forward_policy :accept` 时跳过这条自动白名单，保留其他展开结果。
- 新版 `mesh :office` 使用逻辑组网名称，支持 `interface`、`address`、`dhcp`、`remote_subnet` 和 `proxy_network`。通过 `network/easytier` 模块独立传入网络名、密钥及节点选项。`proxy :outbound` 支持 `lan`、`wan`、`direct` 和 `dns :local`。节点及订阅由 `network/dae` 模块管理。
- 使用工作区网络实现时，可在网络声明后显式调用 `use_module "@/..."` 并用 `net(...)` 传入拓扑值。无标记主机支持 `proxy :dae`、`proxy :custom, module: "@/..."` 和 `backend "@/..."`。

## `dotm networks` CLI 与脱敏红线

```bash
dotm networks [-H <名称> ... | --all] [--explain] [--json]
dotm networks get <属性路径> [-H <名称>] [--json]
```

- 列表和单项查询沿用 [主机选择规则](cli.md#commands)及 `schema_version: 1`。列表报告的 `hosts[].networks.properties` 包含可用的点分属性路径。网络名和命名地址名各允许 1 至 64 个字符，`get` 支持完整的 `<网络>.addresses.<地址名>.address` 路径。
- `get` 的 JSON 报告使用 `command: "networks_get"`、`host`、`path` 和 `value`。文本模式按行打印数组元素。属性未定义时返回 `1`，路径格式错误或误用列表选项时在求值前返回 `2`。
- DSL 2 的网络引用解析、策略展开和校验发生在 feature 展开之后。相关诊断保留声明及其 feature 调用位置，快照中的位置仍为 `path:line`。
- `--explain` 输出自动生成的模块及其推导原因与声明位置。DSL 2 对相同模块的参数另列主机覆盖和撤回位置。JSON 快照的 `overrides` 只包含公开参数名、实现和位置等元数据，不包含参数值。
- 结构化快照与 CLI 输出**严格脱敏**，绝不包含密钥明文、密文路径或凭据字段。
