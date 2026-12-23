# `network/networkmanager` {#builtin-network-networkmanager}

在 Arch 主机上管理 NetworkManager 的双栈连接。可从单张有线或无线网卡开始，也可以组合 Bond、VLAN 和网桥。

<BuiltinMeta
  kind="Module"
  scope="system"
  call='use_module "network/networkmanager", connections: ...'
  path="builtin/modules/network/networkmanager/module.rb"
  pkg="networkmanager"
  pkg-source="official"
  validate="nmcli --offline connection modify、NetworkManager --print-config"
  targets="/etc/NetworkManager/system-connections/50-dotm-<name>.nmconnection · /etc/NetworkManager/conf.d/50-dotm-static-dns.conf · /etc/resolv.conf"
/>

> [!NOTE]
> 用 `use_module "network/networkmanager"` 引用内置模块。用 `use_module "@/network/networkmanager"` 引用工作区的同名模块。

## 快速示例

::: code-group

~~~ruby [自动获取有线地址]
use_module "network/networkmanager", connections: {
  uplink: { type: :ethernet, interface: "enp1s0" }
}
~~~

~~~ruby [个人 Wi-Fi]
use_module "network/networkmanager", connections: {
  home_wifi: {
    type: :wifi, interface: "wlan0",
    ssid: "Home", psk_secret: "@/secrets/wifi.home.age"
  }
}
~~~

~~~ruby [Bond → VLAN → 网桥]
use_module "network/networkmanager", connections: {
  nic1: { type: :ethernet, interface: "eno1" },
  nic2: { type: :ethernet, interface: "eno2" },
  uplink: {
    type: :bond, interface: "bond0", ports: [:nic1, :nic2]
  },
  vlan10: {
    type: :vlan, interface: "bond0.10", parent: :uplink, vlan_id: 10
  },
  lan: {
    type: :bridge, interface: "br0", ports: :vlan10,
    ipv4: {
      method: :manual, addresses: "192.0.2.20/24",
      gateway: "192.0.2.1", dns: "192.0.2.53", route_metric: 100,
      routes: { to: "198.51.100.0/24", via: "192.0.2.254" }
    },
    ipv6: {
      method: :manual, addresses: "2001:db8:10::20/64",
      gateway: "2001:db8:10::1", dns: "2001:db8:10::53"
    }
  }
}
~~~

:::

部署前将接口、SSID 和地址替换为实机值。组合示例需要交换机相应端口允许带标签的 VLAN 10，主机的 IP 地址配置在网桥 `br0` 上。

## 参数参考

<!--@include: ../../../../spec/network/networkmanager.md#params-->

## 受管资源与生效机制

### 受管资源

<!--@include: ../../../../spec/network/networkmanager.md#resources-->

### 校验与生效

<!--@include: ../../../../spec/network/networkmanager.md#validation-->

[安装动作与重试](../../../ruby-api.md#action)

先用 `dotm plan --host lab` 检查目标，再用 `dotm apply --host lab` 应用。[落盘前校验](../../../ruby-api.md#file-validation)

## 常见场景与协作

### 录入 Wi-Fi 密钥 {#wifi-secret}

先初始化工作区 age 密钥。运行 `dotm secret edit secrets/wifi.home.age`，在编辑器中录入口令并保存。如需核对部署结果，在目标机使用 `nmcli connection show home_wifi` 查看配置，或用 `nmcli connection show --active` 确认接入状态。[敏感配置与密钥初始化](../../../secrets.md)

### 多个 feature 提供连接

例如基础 feature 声明有线 `uplink`，办公 feature 声明 `office_wifi`。主机用同名 `office_wifi` 参数完整替换原有连接配置，或用 `connections: { office_wifi: nil }` 撤回。保留各调用点的原键拼写与类型。[模块参数合并](../../../ruby-api.md#reuse-configuration)

### 在控制台分步切换连接

如果想先载入配置再手动切换，同时设置 `autoconnect: false` 和 `activate: false`。使用 Bond、VLAN 或网桥时，一并核对成员、控制器和上层连接的设置。确认新配置已载入后，用 `sudo nmcli connection up id uplink` 从控制台切换。

### 让路由器使用自己的 DNS 入口

例如在 LAN 网关的主机入口声明 `use_module "network/networkmanager", static_nameservers: "10.0.0.1"`。如果拨号还会下发运营商 DNS，将它写入单独文件，供路由器的 DNS 后端读取。[PPPoE 上游 DNS](./pppoe.md)

多条上行链路可按 `route_metric:` 区分优先级。若某条链路仅用于访问本地子网或所声明的静态路由，可设置 `never_default: true`。用 `ip route` 和 `ip -6 route` 分别检查两种地址族的实际下一跳。

## 安全边界、迁移与撤回

> [!WARNING]
> 启动 NetworkManager、激活新连接或撤回当前配置都可能改变 SSH 所用地址和路由。接管前核对原有网络管理器，保留独立控制台和当前会话，从新会话确认连通后再退出。

### 备份、撤回与恢复

<!--@include: ../../../../spec/network/networkmanager.md#withdrawal-->

## 相关页面

- [内置配置单元总览](../../index.md)
- [主机防火墙与 IPv4 NAT](./nftables.md) · [敏感配置与密钥管理](../../../secrets.md)
- [软件包、服务和动作的组合示例](../../../examples.md)
- [NetworkManager 内置模块规范](https://github.com/xingjianxu/dotm/blob/master/docs/spec/network/networkmanager.md)
