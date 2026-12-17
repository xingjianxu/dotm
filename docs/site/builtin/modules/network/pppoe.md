# `network/pppoe` {#builtin-network-pppoe}

在 Arch 主机上管理一条 PPPoE 宽带线路。可调整 PPP 协商和重拨参数，也可以把运营商委派的 IPv6 前缀分配给一个局域网。

<BuiltinMeta
  kind="Module"
  scope="system"
  call='use_module "network/pppoe"'
  path="builtin/modules/network/pppoe/module.rb"
  pkg="ppp，IPv6 启用时另装 dhcpcd"
  pkg-source="official"
  validate="pppd dryrun（隔离网络命名空间）"
  targets="/etc/ppp/peers/dotm_pppoe、ppp@dotm_pppoe.service、dotm-pppoe-ipv6.service"
/>

> [!NOTE]
> 用 `use_module "network/pppoe"` 引用内置模块。工作区同名模块用 `use_module "@/network/pppoe"` 引用。

## 快速示例

::: code-group

~~~ruby [宽带拨号]
use_module "network/pppoe",
  interface: "enp1s0",
  username: "example@isp",
  password_secret: "broadband.password",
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
  password_secret: "broadband.password",
  prefix_delegation: { interface: "br0" }

use_module "system/base",
  sysctl: { "net.ipv6.conf.all.forwarding" => 1 }

use_module "network/dnsmasq", role: :router,
  pools: {
    lan: { interface: "br0", ipv6: { prefix: :interface, mode: :ra_only } }
  }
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

在已初始化密钥的工作区运行 `dotm secret edit broadband.password`，写入运营商提供的密码。账号也需要加密时，运行 `dotm secret edit broadband.username`，将示例中的 `username:` 改为 `username_secret: "broadband.username"`。密码轮换后重新应用。从控制台按需运行 `sudo systemctl restart ppp@dotm_pppoe.service` 以使用新凭据。

### 调整 IPv4 出口优先级

先用 `ip -4 route show default` 看当前默认路由的 metric，再给 PPP 设置更低的 `route_metric:`。用 `ip -4 route get 192.0.2.1` 检查内核选用的出接口。若现有路由的优先级已是 0，可以在原连接的配置中提高其 metric，为 PPP 留出优先级。

### 与 NetworkManager 和 dnsmasq 协作

在使用 VLAN 拨号时，将已有 VLAN 名填入 `interface:`。让原有网络管理器准备物理链路或 VLAN，并将 PPP 接口的地址配置和指定 LAN 的动态 IPv6 地址委派交给本模块。检查 `ip -6 addr show dev br0` 是否出现委派的 `/64`，然后从 LAN 客户端检查自动配置的地址和默认路由。若该 LAN 已由其他服务发送 RA，先安排迁移，再启用 dnsmasq 的通告。[NetworkManager 配置](./networkmanager.md) · [dnsmasq 动态前缀](./dnsmasq.md#选择固定或动态-ipv6-前缀)

## 安全边界、迁移与撤回

> [!WARNING]
> 首次拨号、切换默认路由、采用运营商 DNS 或重拨前，保留控制台或独立管理链路。变更完成后从管理端建立一条新的 SSH 连接，确认可达再结束已有会话。

### 备份、撤回与恢复

<!--@include: ../../../../spec/network/pppoe.md#withdrawal-->

## 相关页面

- [内置配置单元总览](../../index.md)
- [局域网 IPv6 路由通告](./dnsmasq.md) · [主机内核设置](../system/base.md)
- [软件包、服务和动作的组合示例](../../../examples.md#场景-4-安装软件-配置服务-改配置后自动重载)
- [PPPoE 内置模块规范](https://github.com/xingjianxu/dotm/blob/master/docs/spec/network/pppoe.md)
