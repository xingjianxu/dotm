# `network/nftables` {#builtin-network-nftables}

管理 Arch 主机的入站端口白名单，或为网关配置 IPv4 接口间转发和源地址转换、入站端口转发、本地端口重定向及转发 TCP MSS 钳制。

<BuiltinMeta
  kind="Module"
  scope="system"
  call='use_module "network/nftables", role: ...'
  path="builtin/modules/network/nftables/module.rb"
  pkg="nftables"
  pkg-source="official"
  validate="nft -c -f %s"
  targets="/etc/nftables.conf · /etc/systemd/system/nftables.service.d/50-dotm-config.conf · /etc/nftables.d/50-dotm.nft"
/>

> [!NOTE]
> 用 `use_module "network/nftables"` 引用内置模块。工作区同名模块通过 `use_module "@/network/nftables"` 引用。

## 快速示例

::: code-group

~~~ruby [主机防火墙]
use_module "network/nftables", role: :host,
  allow_input: {
    ssh: { protocol: :tcp, ports: 22, source: "192.0.2.0/24" },
    web: { protocol: :tcp, ports: [80, 443] }
  }
~~~

~~~ruby [IPv4 网关]
use_module "system/base", sysctl: { "net.ipv4.ip_forward" => true }
use_module "network/nftables", role: :gateway,
  source_nat: {
    lan_to_wan: { in_interface: "lan0", out_interface: "wan0" }
  },
  port_forward: {
    web: { in_interface: "wan0", protocol: :tcp, port: 8443,
           to_address: "10.10.0.20", to_port: 443 }
  }
~~~

:::

把接口、地址和 SSH 端口换成实机值。网关示例放行从 `lan0` 经路由转发到 `wan0` 的 IPv4 连接，使用 `wan0` 的地址做源地址转换。它还将 WAN 上发往本机 TCP 8443 的新连接转发到 `10.10.0.20:443`。

普通应用首次在目标机接管主配置时，按[校验与生效](#校验与生效)中的首装步骤核对备份。

## 参数参考

<!--@include: ../../../../spec/network/nftables.md#params-->

## 受管资源与生效机制

### 受管资源

<!--@include: ../../../../spec/network/nftables.md#resources-->

### 校验与生效

<!--@include: ../../../../spec/network/nftables.md#validation-->

[systemd 服务与变更触发](../../../ruby-api.md#systemd-与变更动作)

用 `dotm plan --host gateway` 预览，再用 `dotm apply --host gateway` 应用。[落盘前校验](../../../ruby-api.md#file-validation)

## 常见场景与协作

### 动态或固定地址出网

WAN 地址由 DHCP 等机制分配时，省略 `snat_to:`。出口有固定转换地址时，为对应网段填入 `snat_to: "198.51.100.10"`。应用后，从 LAN 发起连接，在外侧服务核对其所见源地址。[内核设置](../system/base.md)

### 让既有防火墙管理转发

已有转发白名单时，设置 `forward_policy: :unmanaged`，并在既有规则中放行所需的出网和 DNAT 流量。若主配置也由现有管理器持有，设置 `loader: :external`。按参数参考配置该管理器加载片段，并在应用后核对入站 DNAT 后的目的地址及端口。

### 在网关上做本地端口重定向

~~~ruby
use_module "network/nftables", role: :gateway,
  local_redirect: {
    dns: { in_interface: "lan0", destination: "10.10.0.1", protocol: :tcp_udp,
           port: 53, to_port: 1053, local_output: true }
  }
~~~

应用后，发往 `10.10.0.1:53` 的 LAN 入站流量与网关本机发出流量都会由 `ip dotm_nat` 中的 `local_redirect_prerouting` / `local_redirect_output` 链静态改写到 `10.10.0.1:1053`。修改或撤回规则后，用新的 TCP 或 UDP 连接验证结果。

### 配置 PPPoE 网关

#### 为 PPPoE 网关开启 TCP MSS 钳制

在网关的 `network/nftables` 声明中加入 `mss_clamp: "ppp0"`，并填入实际的 PPP 接口名。模块在 `inet dotm_filter` 表的 `forward_mangle` 链按路由 MTU 双向钳制该接口上转发的 IPv4 和 IPv6 TCP SYN/SYN-ACK 报文。主机可以传 `mss_clamp: nil` 撤回继承的设置。

#### 从 PPPoE 网关的 LAN 访问上游设备

~~~ruby
use_module "network/nftables", role: :gateway,
  source_nat: {
    lan_to_pppoe: { in_interface: "lan0", out_interface: "ppp0", source: "10.10.0.0/24" },
    lan_to_management: { in_interface: "lan0", out_interface: "wan0",
                         source: "10.10.0.0/24", destination: "192.168.1.1" }
  }
~~~

为 PPPoE 承载接口 `wan0` 配置管理子网内的地址，例如 `192.168.1.2/24`。LAN 经 `wan0` 访问 `192.168.1.1` 时，对端看到的源地址是 `192.168.1.2`，可以直接回包。LAN 的互联网流量仍经 `ppp0` 做源地址转换。[NetworkManager 接口配置](./networkmanager.md) · [PPPoE 拨号](./pppoe.md)

## 安全边界、迁移与撤回

> [!WARNING]
> 启用入站白名单前，先放行实际使用的 SSH 入口并保留控制台访问。核对现有规则管理器对保留表、全局清表和其他 base chain 的处理。

### 备份、撤回与恢复

<!--@include: ../../../../spec/network/nftables.md#withdrawal-->

#### 在主机层撤回继承规则

主机可以用 `source_nat: { lan_to_management: nil }` 撤回继承的管理访问规则，或用 `port_forward: { web: nil }` 撤回继承的端口转发规则。应用后，从对应的入接口一侧用新连接验证。

## 相关页面

- [内置配置单元总览](../../index.md)
- [SSH 服务](./sshd.md) · [内核设置](../system/base.md)
- [软件包、服务和动作的组合示例](../../../examples.md)
- [nftables 内置模块规范](https://github.com/xingjianxu/dotm/blob/master/docs/spec/network/nftables.md)
