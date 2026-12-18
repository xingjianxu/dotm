# `network/pppoe` {#builtin-network-pppoe}

在 Arch 主机上管理一条 PPPoE 宽带线路。网关可选择如何使用运营商 DNS、为 LAN 分配 IPv6 前缀，并调整 IPv4 转发流量的 TCP MSS。

<BuiltinMeta
  kind="Module"
  scope="system"
  call='use_module "network/pppoe"'
  path="builtin/modules/network/pppoe/module.rb"
  pkg="ppp，按配置另装 dhcpcd 和 nftables"
  pkg-source="official"
  validate="pppd dryrun、dhcpcd --variables、nft -c"
  targets="/etc/ppp/peers/dotm_pppoe、ppp@dotm_pppoe.service、dotm-pppoe-ipv6.service、dotm-pppoe-mss.service"
/>

> [!NOTE]
> 用 `use_module "network/pppoe"` 引用内置模块。工作区同名模块用 `use_module "@/network/pppoe"` 引用。

## 快速示例

::: code-group

~~~ruby [宽带拨号]
use_module "network/pppoe",
  interface: "enp1s0",
  username: "example@isp",
  password_secret: "@/secrets/broadband.password.age",
  mtu: 1492,
  mru: 1492,
  lcp_echo_interval: 30,
  lcp_echo_failure: 4,
  holdoff: 10,
  extra_config: ["lcp-restart 3", "ipcp-max-configure 20"]
~~~

~~~text [生成的拨号配置节选]
# /etc/ppp/peers/dotm_pppoe
plugin pppoe.so
nic-enp1s0
ifname ppp0
mtu 1492
mru 1492
lcp-echo-interval 30
lcp-echo-failure 4
lcp-restart 3
ipcp-max-configure 20
~~~

~~~ruby [宽带拨号与 LAN IPv6]
use_module "network/pppoe",
  interface: "enp1s0",
  username: "example@isp",
  password_secret: "@/secrets/broadband.password.age",
  prefix_delegation: { interface: "br0" }

use_module "system/base",
  sysctl: { "net.ipv6.conf.all.forwarding" => 1 }

use_module "network/dnsmasq", role: :router,
  pools: {
    lan: { interface: "br0", ipv6: { prefix: :interface, mode: :ra_only } }
  }
~~~

~~~ruby [网关拨号与专用 DNS 文件]
use_module "network/pppoe",
  interface: "enp1s0",
  ifname: "ppp0",
  username: "example@isp",
  password_secret: "@/secrets/broadband.password.age",
  use_peer_dns: "/run/pppoe-dns.conf",
  clamp_mss: true
~~~

:::

将接口名和账号替换为实机值。先录入密码并部署工作区私钥，再运行 `dotm plan --host gateway --sudo` 核对改动，用 `dotm apply --host gateway --sudo` 应用。使用 LAN 示例时，先创建 `br0` 并配置网关的 IPv6 转发规则。[敏感配置与密钥管理](../../../secrets.md) · [网关防火墙](./nftables.md)

## 参数参考

<!--@include: ../../../../spec/network/pppoe.md#params-->

## 受管资源与生效机制

### 受管资源

<!--@include: ../../../../spec/network/pppoe.md#resources-->

### 校验与生效

<!--@include: ../../../../spec/network/pppoe.md#validation-->

[落盘前校验](../../../ruby-api.md#file-validation) · [安装动作与重试](../../../ruby-api.md#action)

## 常见场景与协作

### 录入口令和账号

在已初始化密钥的工作区运行 `dotm secret edit secrets/broadband.password.age`，写入运营商提供的密码。账号也需要加密时，运行 `dotm secret edit secrets/broadband.username.age`，将示例中的 `username:` 改为 `username_secret: "@/secrets/broadband.username.age"`。密码轮换后重新应用。从控制台按需运行 `sudo systemctl restart ppp@dotm_pppoe.service` 以使用新凭据。

### 选择运营商 DNS 的使用方式

让网关使用运营商提供的 DNS 时，设置 `use_peer_dns: :system`。原配置中的 `use_peer_dns: true` 可以直接迁移到这个写法。启用前核对 NetworkManager 等现有 DNS 管理器如何接收 PPP 的解析器更新，以及它们怎样处理 `/etc/resolv.conf`。若主机已有针对 PPP 设置的 `dns=none` 覆盖，按迁移后的解析器归属决定是否保留。改用专用文件或 `:none` 并交还 NetworkManager 管理 DNS 时，先正常停止现有 PPP 连接，让 Arch PPP 钩子恢复解析器，再在原配置中撤回覆盖并重载 NetworkManager。

对于只需要将运营商 DNS 提供给本机转发服务的网关，选用示例中的 `"/run/pppoe-dns.conf"`，并把转发服务的上游文件设为同一路径。拨号后查看文件中的 `nameserver` 行，再从下游发起查询。测试断线时确认转发服务按预期处理文件消失的情况。

### 调整 IPv4 出口优先级与迁移 MSS 规则

先用 `ip -4 route show default` 看当前默认路由的 metric，再给 PPP 设置更低的 `route_metric:`。用 `ip -4 route get 192.0.2.1` 检查内核选用的出接口。若现有路由的优先级已是 0，可以在原连接的配置中提高其 metric，为 PPP 留出优先级。

已有手写 nftables MSS 规则时，从控制台或独立管理链路迁移。保持 `ifname:` 与旧规则的出接口一致，先停止并禁用只负责调整 MSS 的旧服务。如果旧规则和防火墙共用一个服务，从原配置移除对应规则并重载。然后启用 `clamp_mss: true`，撤回旧规则、专用文件及重载动作的声明。应用后用 `sudo nft list tables` 核对已移除旧的专用表，用 `sudo nft list table ip dotm_pppoe_mss` 核对新表，并从 LAN 验证 TCP 连通性。若防火墙还有清空整个 ruleset 的动作，改为仅重载它管理的表。

### 与 NetworkManager 和 dnsmasq 协作

在使用 VLAN 拨号时，将已有 VLAN 名填入 `interface:`。让原有网络管理器准备物理链路或 VLAN，并将 PPP 接口的地址配置和指定 LAN 的动态 IPv6 地址委派交给本模块。检查 `ip -6 addr show dev br0` 是否出现委派的 `/64`，然后从 LAN 客户端检查自动配置的地址和默认路由。若该 LAN 已由其他服务发送 RA，先安排迁移，再启用 dnsmasq 的通告。[NetworkManager 配置](./networkmanager.md) · [dnsmasq 动态前缀](./dnsmasq.md#选择固定或动态-ipv6-前缀)

## 安全边界、迁移与撤回

> [!WARNING]
> 首次拨号、切换默认路由、采用运营商 DNS 或重拨前，保留控制台或独立管理链路。变更完成后从管理端建立一条新的 SSH 连接，确认可达再结束已有会话。

### 备份、撤回与恢复

<!--@include: ../../../../spec/network/pppoe.md#withdrawal-->

## 相关页面

- [内置配置单元总览](../../index.md)
- [局域网 IPv6 路由通告](./dnsmasq.md) · [网关防火墙](./nftables.md) · [主机内核设置](../system/base.md)
- [软件包、服务和动作的组合示例](../../../examples.md#场景-4-安装软件-配置服务-改配置后自动重载)
- [PPPoE 内置模块规范](https://github.com/xingjianxu/dotm/blob/master/docs/spec/network/pppoe.md)
