# `networks` 高级声明式 DSL

## 定位与分层

`networks` 是与 `disks`、`boot` 同级的高级声明式网络 DSL。它通过 Network Compiler 将拓扑、地址、服务与策略统一解析、校验并编译为现有内置模块调用（`network/networkmanager`、`network/pppoe`、`network/easytier`、`network/dnsmasq`、`system/base`、`network/nftables`、`network/dae` 及可扩展自定义后端），保持 `高级 DSL → Module/Feature → Resource` 单向分层。

- 允许在主机入口、`include_file` 和 `feature` 中多次声明并跨文件合并。
- **禁止**在 `module` 入口内调用 `networks`。
- 处于 `for_user` 块内时自动归入系统作用域并输出警告。
- 编译器生成的 `ModuleCall` 携带 `generated: true` 标记（`host?` 返回 `false`），主机显式 `use_module` 可无缝覆盖单键或标量参数（包括 `mss_clamp`、`static_nameservers`、`node_secrets`、`subscription_secrets` 等）。

## 核心网络类型与地址模型

首期支持 6 种核心网络类型：`ethernet`、`lan`、`wan`、`pppoe`、`easytier`、`endpoint`；以及 `router`、`dns`、`firewall`、`proxy` 与自定义 `backend`。`bridge`、`bond`、`vlan`、`wifi`、`wireguard` 等继续通过 `use_module "network/networkmanager"` 兼容使用。

- `Address` 基于 `IPAddr` 实现且不可变，提供 `address`、`cidr`、`prefix`、`subnet`、`network`、`netmask`、`broadcast`（仅 IPv4）、`family`、`host(offset)`、`contains?` 与 `overlaps?`。
- `networks do ... end` 内部的逻辑引用（`over:`、`via:`、`delegate`、`upstream`、`masquerade`、`forward`、`internet_via`、`proxy`）在 `resolve!` 统一解析，与书写顺序无关。
- 块外通过 `net(name)` 查询已声明网络或端点，返回冻结的普通 Ruby 值（`String`、`Integer`、`Array<String>`），支持字符串插值、Hash 键、`use_module` 和 ERB 模板（`TemplateContext`）；首次读取的静态属性在后续修改时会触发读后冻结报错。

## DNS、PPPoE 与 sysctl 联动

- `dns { nameservers ... }` 配置本机 `/etc/resolv.conf`（编译为 `network/networkmanager` `static_nameservers:`，最多 3 个不同地址）。
- `dns { upstream ... }` 配置 `network/dnsmasq` 上游：传逻辑 PPPoE 符号时自动启用 `use_peer_dns: :file` 并通过 `module_output("network/pppoe", :dns_resolv_file)` 联动 `resolv_file:`；传字面 IP 时编译为 `upstreams:`。
- 启用 `dnsmasq` 但未显式指定 `upstream` 时：若 `nameservers` 不含回环则自动回退为 `upstreams:`；若含回环地址则校验期报错避免回环死循环。
- 路由器模式 + PPPoE + IPv6 启用时，sysctl 后端统一采用 `system/base` 规范键格式（全局键点号如 `net.ipv4.ip_forward`、`net.ipv4.conf.all.send_redirects`、`net.ipv6.conf.all.forwarding`；接口键斜杠如 `net/ipv4/conf/<iface>/send_redirects`、`net/ipv6/conf/<ifname>/accept_ra`、`net/ipv6/conf/<iface>/forwarding`）。
- PPPoE 承载口未声明地址时默认 `method: :disabled`；启用 `ra` 的 LAN 口保留 NetworkManager IPv6 链路本地能力。
- 单台主机最多声明一个 `pppoe` 和一个 `easytier`。

## 防火墙、`internet_via` 与代理

- 遵循显式策略授权原则：仅声明接口不会隐式放通跨网转发。
- `firewall` 支持 `role`、`input_policy`、`forward_policy`、`ipv6_forward_policy`、`masquerade`、`forward`（IPv4/IPv6）、`allow_input`、`port_forward`、`mss_clamp` 与 `extra_config`。
- `masquerade` 自动按目标解析：普通/PPPoE 出口 → `out_interface`；`endpoint` → 物理承载口 + `destination: ip`；EasyTier（直连 + `remote_subnet`）→ 稳定命名的多条 `source_nat`。
- `lan` 块内 `internet_via :target` 自动展开 IPv4 `masquerade`、PPPoE `mss_clamp`、未显式指定时的默认 DNS 上游，以及启用 IPv6/RA/PD 时的 IPv6 `forward`。
- `proxy :dae` 默认对接内置 `network/dae`（`direct.cidrs` / `proxy.cidrs`、`dns :local`、自动补充 LAN `sysctl`），主机侧可补充 `node_secrets` / `subscription_secrets`；也支持 `proxy :custom, module: "@/..."` 与 `backend "@/..."` 扩展自定义工作区模块。

## `dotm networks` CLI 与脱敏红线

```bash
dotm networks [-H <名称> ... | --all] [--explain] [--json]
dotm networks get <属性路径> [-H <名称>] [--json]
```

- 沿用 `dotm ports` 的退出码与 `schema_version: 1` JSON 信封格式。
- `--explain` 输出自动生成的模块及其推导原因与声明位置。
- 结构化快照与 CLI 输出**严格脱敏**，绝不包含密钥明文、密文路径或凭据字段。
