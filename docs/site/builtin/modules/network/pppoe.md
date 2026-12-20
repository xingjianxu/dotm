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
  targets="/etc/ppp/peers/dotm_pppoe · /etc/systemd/system/ppp@dotm_pppoe.service.d/50-dotm-pppoe.conf · /etc/ppp/dotm-dns.sh · /etc/systemd/system/dotm-pppoe-dns-input.service · /etc/ppp/dotm-ipv6.conf · /etc/ppp/dotm-ipv6-check.sh · /etc/ppp/ipv6-up.d/50-dotm-pppoe.sh · /etc/ppp/ipv6-down.d/50-dotm-pppoe.sh · /etc/systemd/system/dotm-pppoe-ipv6.service · /etc/ppp/dotm-mss.nft · /etc/systemd/system/dotm-pppoe-mss.service"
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

让网关使用运营商提供的 DNS 时，设置 `use_peer_dns: :system`。启用前核对 NetworkManager 等现有 DNS 管理器如何接收 PPP 的解析器更新，以及它们怎样处理 `/etc/resolv.conf`。若主机已有针对 PPP 设置的 `dns=none` 覆盖，按迁移后的解析器归属决定是否保留。改用专用文件或 `:none` 并交还 NetworkManager 管理 DNS 时，先正常停止现有 PPP 连接，让 Arch PPP 钩子恢复解析器，再在原配置中撤回覆盖并重载 NetworkManager。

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

## 实际系统操作与产出文件

该模块（`scope :system`）安装 PPPoE 拨号及可选 IPv6/MSS 工具，写入含加密凭据的 peer 配置与 systemd drop-in，并按参数部署 DNS 隔离发布组件、IPv6 `dhcpcd` 联动单元及 IPv4 MSS 钳制规则。

### 实际配置操作

- **软件包管理**：`package:` 非 `nil`（默认 `"ppp"`）时声明 `packages params[:package], "iproute2", "util-linux"`，启用 `ipv6: true`（默认）时追加 `"dhcpcd"`，启用 `clamp_mss: true` 时追加 `"nftables"`；传入 `package: nil` 时省略以上全部包声明。
- **目录与文件写入**：不显式创建目录或符号链接。始终写入 `/etc/ppp/peers/dotm_pppoe`（`0600`，`backup: :hidden`，含 `secret(..., format: :ppp_word)`）与 `ppp@dotm_pppoe.service.d/50-dotm-pppoe.conf`（配置 `Type=exec`、`BindsTo`/`After`、`ExecStartPre` 拉起接口及可选 DNS `BindPaths`/钩子遮蔽）。按需生成 DNS 脚本与 unit、IPv6 `dhcpcd` 配置与 `ipv6-up.d`/`ipv6-down.d` 钩子、MSS `nft` 规则与 unit。
- **服务与系统命令 / 动作**：
  - `enabled: true`（默认）时启用 `ppp@dotm_pppoe.service`（`false` 时禁用）；若 `restart_on_change: true`，声明 `action "pppoe-restart"`（`on_install: :skip`），运行 `restart-peer.sh` 比较受管文件 mtime 与服务启动时间后按需 `systemctl try-restart`（不监听 MSS 文件）；
  - 始终声明 `action "pppoe-dns-reconcile"`（`watch: [peer]`，`on_install: :skip`），运行 `dns.sh reconcile` 清理过期发布的 DNS 文件；
  - `ipv6: false` 时禁用 `dotm-pppoe-ipv6.service`；
  - `clamp_mss: true` 时启用 `dotm-pppoe-mss.service` 并声明 `action "reload-dotm-pppoe-mss"`（`systemctl reload`）；`clamp_mss: false` 时禁用该服务并声明 `action "clear-dotm-pppoe-mss"`（运行 `clear-mss.sh` 销毁 `dotm_pppoe_mss` 表并清理残留 wants 符号链接）。
- **校验动作**：
  - peer 文件：在 `unshare --mount --propagation private --net` 隔离命名空间（临时 `/dev`、`/run` 与虚拟接口）下运行 `/usr/bin/pppd file "$1" dryrun nodetach nolog`；
  - `dotm-dns.sh`：`/usr/bin/sh -n %s`；
  - `dotm-ipv6.conf`：`ipv6-validate.sh` 对每个接口运行 `/usr/bin/dhcpcd -6 --variables -f "$config" -- "$interface"` 并要求无输出且退出 0；
  - `dotm-mss.nft`：`/usr/bin/nft -c -f %s`。

### 产出文件与目录

| 路径 | 类型与权限 | 生成条件 | 用途与内容来源 |
| --- | --- | --- | --- |
| `/etc/ppp/peers/dotm_pppoe` | 文件，`root:root`，`0600` | 始终 | PPPoE peer 配置（含解密后的用户名/密码） |
| `/etc/systemd/system/ppp@dotm_pppoe.service.d/50-dotm-pppoe.conf` | 文件（systemd drop-in） | 始终 | 绑定物理设备、`Type=exec`、前置启动及可选 DNS 隔离 |
| `/etc/ppp/dotm-dns.sh` | 文件，`root:root`，`0755` | `use_peer_dns != :none` | DNS 准备、发布、清理与对账脚本（`dns.sh`） |
| `/etc/systemd/system/dotm-pppoe-dns-input.service` | systemd 单元 | `use_peer_dns != :none` | 准备私有 `/run/dotm-pppoe-dns-private` 的 oneshot 服务 |
| `/etc/ppp/dotm-ipv6.conf` | 文件，`root:root`，`0644` | `ipv6: true`（默认） | 专用 `dhcpcd -6` 配置（含可选 `ia_pd` 前缀委派） |
| `/etc/ppp/dotm-ipv6-check.sh` | 文件，`root:root`，`0644` | `ipv6: true`（默认） | 启动前检查系统 `dhcpcd` 冲突的脚本 |
| `/etc/ppp/ipv6-up.d/50-dotm-pppoe.sh`、`ipv6-down.d/50-dotm-pppoe.sh` | 文件，`root:root`，`0755` | `ipv6: true`（默认） | 随 PPPv6 链路启停 `dotm-pppoe-ipv6.service` 的钩子 |
| `/etc/systemd/system/dotm-pppoe-ipv6.service` | systemd 单元 | `ipv6: true`（默认） | 运行隔离 `dhcpcd -6` 的服务（使用独立 `/run` 与 `/var/lib` 目录绑定） |
| `/etc/ppp/dotm-mss.nft` | 文件，`root:root`，`0644` | `clamp_mss: true` | `table ip dotm_pppoe_mss` 规则（IPv4 TCP SYN MSS 钳制） |
| `/etc/systemd/system/dotm-pppoe-mss.service` | systemd 单元 | `clamp_mss: true` | 加载与销毁 `dotm_pppoe_mss` 表的 oneshot 服务 |

运行期副作用文件：`dns.sh` 在运行期会创建/维护 `/etc/ppp/resolv.conf`、`/run/dotm-pppoe-dns-private/{input,resolv.conf}`、`/var/lib/dotm-pppoe-dns/{lock,result}` 及路径模式下指定的 `DOTM_PPPOE_DNS_PATH`（`root:root`，`0644`）；`dotm-pppoe-ipv6.service` 会在 `/run/dotm-pppoe-ipv6` 与 `/var/lib/dotm-pppoe-ipv6` 下存放 `dhcpcd` 运行状态与 DUID/租约数据；启用服务会在 `/etc/systemd/system/` 下维护符号链接。首次覆盖已有受管文件时 dotm 会留存备份（peer 文件为隐藏备份）。
