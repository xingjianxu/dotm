# `network/pppoe` {#builtin-network-pppoe}

在 Arch 主机上复用 `ppp` 软件包原生的 PPPoE 插件、`ppp@.service` 模板服务与钩子机制，管理一条 PPPoE 宽带线路。

<BuiltinMeta
  kind="Module"
  scope="system"
  call='use_module "network/pppoe"'
  path="builtin/modules/network/pppoe/module.rb"
  pkg="ppp、iproute2、util-linux"
  pkg-source="official"
  validate="pppd dryrun"
  targets="/etc/ppp/peers/<name> · /etc/systemd/system/ppp@<name>.service.d/50-dotm-pppoe.conf · /etc/ppp/ip-{up,down}.d/50-dotm-<name>-dns.sh（可选）"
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
# /etc/ppp/peers/pppoe
plugin pppoe.so
nic-enp1s0
ifname ppp0
ipparam pppoe
mtu 1492
mru 1492
lcp-echo-interval 30
lcp-echo-failure 4
noresolvconf
+ipv6
lcp-restart 3
ipcp-max-configure 20
~~~

~~~ruby [自定义连接名并将运营商 DNS 交给 dnsmasq]
use_module "network/pppoe",
  name: "unicom_pppoe",
  interface: "enp1s0",
  ifname: "ppp0",
  username: "example@isp",
  password_secret: "@/secrets/broadband.password.age",
  use_peer_dns: :file,
  restart_on_change: true

use_module "network/dnsmasq",
  resolv_file: module_output("network/pppoe", :dns_resolv_file)
~~~

~~~ruby [使用系统 DNS 与变更自动重拨]
use_module "network/pppoe",
  interface: "enp1s0",
  ifname: "ppp0",
  username: "example@isp",
  password_secret: "@/secrets/broadband.password.age",
  use_peer_dns: :system,
  restart_on_change: true
~~~

:::

将接口名和账号替换为实机值。先录入密码并部署工作区私钥，再运行 `dotm plan --host gateway` 核对改动，用 `dotm apply --host gateway` 应用。[敏感配置与密钥管理](../../../secrets.md) · [网关防火墙](./nftables.md)

## 参数参考

<!--@include: ../../../../spec/network/pppoe.md#params-->

## 受管资源与生效机制

### 受管资源

<!--@include: ../../../../spec/network/pppoe.md#resources-->

### 校验与生效

<!--@include: ../../../../spec/network/pppoe.md#validation-->

[落盘前校验](../../../ruby-api.md#file-validation) · [systemd 变更触发](../../../ruby-api.md#systemd-与变更动作)

## 常见场景与协作

### 录入口令和账号

在已初始化密钥的工作区，运行以下命令将账号和密码录入 `hosts/ros/host.rb` 旁的两个密文。命令参数以工作区根目录为基准。

::: code-group

~~~bash [录入凭据]
dotm secret edit hosts/ros/pppoe.username.age
dotm secret edit hosts/ros/pppoe.password.age
~~~

~~~ruby [hosts/ros/host.rb]
use_module "network/pppoe",
  interface: "enp1s0",
  username_secret: "./pppoe.username.age",
  password_secret: "./pppoe.password.age"
~~~

:::

Ruby 声明中的相对路径以 `host.rb` 所在目录为基准。若如快速示例所示把密码放在工作区的 `secrets/` 目录，可继续使用 `password_secret: "@/secrets/broadband.password.age"`，录入时运行 `dotm secret edit secrets/broadband.password.age`。

密码轮换后重新应用。启用 `restart_on_change: true` 时会自动 `try-restart`，否则从控制台按需运行 `sudo systemctl restart ppp@pppoe.service`（或实际 `ppp@<name>.service`）以使用新凭据。[密文路径规则](../../../secrets.md#secret-paths)

### 选择运营商 DNS 的使用方式

- **交给 `network/dnsmasq` 作为动态上游**：设置 `use_peer_dns: :file`，模块写入 `usepeerdns` 与 `noresolvconf`，并在 `/etc/ppp/ip-{up,down}.d/` 安装两个最小钩子（`50-dotm-<name>-dns.sh`），按本线路 `ipparam` 将运营商 IPv4 DNS 原子写入 `/run/dotm-<name>-dns.conf`（默认 `/run/dotm-pppoe-dns.conf`，`0644`），断线时删除；同时导出模块输出 `:dns_resolv_file`，不会改写 `/etc/resolv.conf` 或触发 `resolvconf`。在 [`network/dnsmasq`](./dnsmasq.md) 中配合 `resolv_file: module_output("network/pppoe", :dns_resolv_file)` 即可自动跟随连接名与运营商 DNS 变化而无需重启 `dnsmasq`。
- **交给系统解析器**：让主机直接采用运营商提供的 DNS 时，设置 `use_peer_dns: :system`（写入 `usepeerdns`），沿用 Arch `ppp` 软件包自带的 `/etc/ppp/ip-up.d/00-dns.sh` 与 `/etc/ppp/ip-down.d/00-dns.sh`。启用前核对 `resolvconf`、NetworkManager 等现有 DNS 管理器如何接收 PPP 的解析器更新，以及它们怎样处理 `/etc/resolv.conf`。
- **忽略运营商 DNS**：若网关已为 `network/dnsmasq` 显式配置固定 `upstreams:`，保持默认 `use_peer_dns: :none`（写入 `noresolvconf`）即可。

### 调整 IPv4 出口优先级与网关协作

先用 `ip -4 route show default` 查看当前默认路由的 metric，再为 PPP 设置合适的 `route_metric:`。用 `ip -4 route get 192.0.2.1` 检查内核选用的出接口。若现有路由的优先级已是 0，可在原连接配置中提高其 metric，为 PPP 留出优先级。

网关需要针对 PPP 出口转发流量做 TCP MSS clamping 时，请在 [`network/nftables`](./nftables.md) 或主机防火墙规则中统一处理。需要为 PPP 接口获取全局 IPv6 地址或向 LAN 执行 DHCPv6-PD 前缀委派时，保持 `ipv6: true` 以启用 IPv6CP，再单独配置网络管理器或原生 `dhcpcd`，并配合 [`network/dnsmasq`](./dnsmasq.md) 向 LAN 通告前缀。使用 VLAN 拨号时，先通过 [`network/networkmanager`](./networkmanager.md) 创建物理链路与 VLAN 接口，再将 VLAN 接口名填入 `interface:`。

## 安全边界、迁移与撤回

> [!WARNING]
> 首次拨号、切换默认路由、采用运营商 DNS 或重拨前，保留控制台或独立管理链路。变更完成后从管理端建立一条新的 SSH 连接，确认可达再结束已有会话。

### 备份、撤回与恢复

<!--@include: ../../../../spec/network/pppoe.md#withdrawal-->

## 相关页面

- [内置配置单元总览](../../index.md)
- [局域网 DHCP 与 DNS](./dnsmasq.md) · [网关防火墙](./nftables.md) · [NetworkManager 配置](./networkmanager.md) · [主机内核设置](../system/base.md)
- [PPPoE 网关 DHCP 与 DNS 组合示例](../../../examples.md#gateway-dns)
- [PPPoE 内置模块规范](https://github.com/xingjianxu/dotm/blob/master/docs/spec/network/pppoe.md)

## 实际系统操作与产出文件

该模块（`scope :system`）安装 PPPoE 拨号及校验工具，写入含加密凭据的原生 peer 配置与最小承载接口就绪 systemd drop-in，并直接沿用 Arch `ppp@.service` 模板服务（原生 `Type=notify`）及原生钩子机制。

### 实际配置操作

- **软件包管理**：`package:` 非 `nil`（默认 `"ppp"`）时声明 `packages params[:package], "iproute2", "util-linux"`；传入 `package: nil` 时省略以上全部包声明。
- **目录与文件写入**：不显式创建目录或符号链接。始终写入 `/etc/ppp/peers/<name>`（默认 `/etc/ppp/peers/pppoe`，`root:root`，`0600`，`backup: :hidden`，含 `secret(..., format: :ppp_word)`）与 `/etc/systemd/system/ppp@<name>.service.d/50-dotm-pppoe.conf`（仅配置承载网卡 `.device` 的 `BindsTo=` / `After=` 与 `ExecStartPre=/usr/bin/ip link set dev <interface> up`）；设置 `use_peer_dns: :file` 时额外写入 `/etc/ppp/ip-up.d/50-dotm-<name>-dns.sh` 与 `/etc/ppp/ip-down.d/50-dotm-<name>-dns.sh`（均为 `root:root`，`0755`，按 `[ "$6" = <name> ]` 过滤）。
- **服务与触发动作**：
  - `enabled: true`（默认）且 `restart_on_change: true` 时调用 `systemd.enable "ppp@<name>.service", try_restart_on: ["/etc/ppp/peers/<name>", "/etc/systemd/system/ppp@<name>.service.d/50-dotm-pppoe.conf"]`；
  - `enabled: true` 且 `restart_on_change: false` 时调用 `systemd.enable "ppp@<name>.service"`；
  - `enabled: false` 时调用 `systemd.disable "ppp@<name>.service"`；
  - 不声明任何自定义 `action` 或额外 systemd 单元。
- **校验动作**：
  - peer 文件：在 `unshare --mount --propagation private --net` 隔离命名空间（临时 `/dev`、`/run` 与虚拟接口）下运行 `/usr/bin/pppd file "$1" dryrun nodetach nolog`。
  - DNS 钩子文件（`use_peer_dns: :file`）：落盘前运行 `/usr/bin/sh -n %s`。

### 产出文件与目录

| 路径 | 类型与权限 | 生成条件 | 用途与内容来源 |
| --- | --- | --- | --- |
| `/etc/ppp/peers/<name>` | 文件，`root:root`，`0600` | 始终 | PPPoE 原生 peer 配置（默认 `/etc/ppp/peers/pppoe`，含解密后的用户名/密码） |
| `/etc/systemd/system/ppp@<name>.service.d/50-dotm-pppoe.conf` | 文件（systemd drop-in），`root:root`，`0644` | 始终 | 绑定承载网卡 `.device` 并在启动前拉起承载接口 |
| `/etc/ppp/ip-up.d/50-dotm-<name>-dns.sh` | 文件（可执行脚本），`root:root`，`0755` | `use_peer_dns: :file` | 拨号成功时匹配 `$6 = <name>`，将本线路 `DNS1` / `DNS2` 原子写入 `/run/dotm-<name>-dns.conf` |
| `/etc/ppp/ip-down.d/50-dotm-<name>-dns.sh` | 文件（可执行脚本），`root:root`，`0755` | `use_peer_dns: :file` | 本线路断开时匹配 `$6 = <name>`，删除 `/run/dotm-<name>-dns.conf` |

启用服务会在 `/etc/systemd/system/` 下维护符号链接；`use_peer_dns: :system` 下由 Arch `ppp` 原生钩子按系统环境更新 `resolvconf` 或 `/etc/resolv.conf`；`use_peer_dns: :file` 下由受管钩子在运行期维护 `/run/dotm-<name>-dns.conf`（默认 `/run/dotm-pppoe-dns.conf`）。首次覆盖已有未受管拨号文件时，dotm 会在同目录留存隐藏加密备份（`.<name>.bak`，如 `.pppoe.bak`）。
