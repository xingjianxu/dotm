# `network/nftables` {#builtin-network-nftables}

管理 Arch 主机的入站端口白名单，或为 IPv4 网关配置出网转换、入站端口转发和本地端口重定向。

<BuiltinMeta
  kind="Module"
  scope="system"
  call='use_module "network/nftables", role: ...'
  path="builtin/modules/network/nftables/module.rb"
  pkg="nftables"
  pkg-source="official"
  validate="nft -c -f %s"
  targets="/etc/nftables.conf、nftables.service"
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
    lan: { in_interface: "lan0", out_interface: "wan0", source: "10.10.0.0/24" }
  },
  port_forward: {
    web: { in_interface: "wan0", protocol: :tcp, port: 8443,
           to_address: "10.10.0.20", to_port: 443 }
  }
~~~

:::

把接口、地址和 SSH 端口换成实机值。网关示例将 WAN 上发往本机 TCP 8443 的新连接转发到 `10.10.0.20:443`。

普通应用首次在目标机接管主配置时，按[校验与生效](#校验与生效)中的首装步骤核对备份。

## 参数参考

<!--@include: ../../../../spec/network/nftables.md#params-->

## 受管资源与生效机制

### 受管资源

<!--@include: ../../../../spec/network/nftables.md#resources-->

### 校验与生效

<!--@include: ../../../../spec/network/nftables.md#validation-->

[安装动作与重试](../../../ruby-api.md#action)

用 `dotm plan --host gateway --sudo` 预览，再用 `dotm apply --host gateway --sudo` 应用。[落盘前校验](../../../ruby-api.md#file-validation)

## 常见场景与协作

### 动态或固定地址出网

WAN 地址由 DHCP 等机制分配时，省略 `snat_to:`。出口有固定转换地址时，为对应网段填入 `snat_to: "198.51.100.10"`。应用后，从 LAN 发起连接，在外侧服务核对其所见源地址。[内核设置](../system/base.md)

### 让既有防火墙管理转发

已有转发白名单时，设置 `forward_policy: :unmanaged`，并在既有规则中放行所需的出网和 DNAT 流量。若主配置也由现有管理器持有，设置 `loader: :external`。按参数参考配置该管理器加载片段，并在应用后核对入站 DNAT 后的目的地址及端口。

### 在 DNS 服务健康时重定向查询

~~~ruby
use_module "network/nftables", role: :gateway,
  local_redirect: {
    dns: { in_interface: "lan0", destination: "10.10.0.1", protocol: :tcp_udp,
           port: 53, to_port: 1053, local_output: true, health_timeout: 20 }
  }
~~~

应用后，客户端查询先由 `10.10.0.1:53` 上的服务处理。健康检查确认 `10.10.0.1:1053` 可用后，以 root 执行 `local-redirect-health enable dns`，再用 `renew dns` 持续续期。停止续期或撤销后，用新的连接验证查询能回到 `:53`。脚本完整路径见参数参考。

### 在主机层撤回继承规则

feature 声明了名为 `web` 的端口转发时，主机可以用 `port_forward: { web: nil }` 撤回该条规则。应用后从 WAN 用新连接验证。

## 安全边界、迁移与撤回

> [!WARNING]
> 启用入站白名单前，先放行实际使用的 SSH 入口并保留控制台访问。核对现有规则管理器对保留表、全局清表和其他 base chain 的处理。

### 备份、撤回与恢复

<!--@include: ../../../../spec/network/nftables.md#withdrawal-->

## 相关页面

- [内置配置单元总览](../../index.md)
- [SSH 服务](./sshd.md) · [内核设置](../system/base.md)
- [软件包、服务和动作的组合示例](../../../examples.md)
- [nftables 内置模块规范](https://github.com/xingjianxu/dotm/blob/master/docs/spec/network/nftables.md)
