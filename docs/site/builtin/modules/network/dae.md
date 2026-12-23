# `network/dae` {#builtin-network-dae}

让 Arch 主机使用 dae 透明代理本机或下游 LAN 流量。用 `direct:` 和 `proxy:` 按域名、GeoSite 或 GeoIP 选择出口，节点链接及订阅保存在工作区的 age 条目中。

<BuiltinMeta
  kind="Module"
  scope="system"
  call='use_module "network/dae", node_secrets: ...'
  path="builtin/modules/network/dae/module.rb"
  pkg="dae、python"
  pkg-source="official"
  validate="Python URI 检查、dae validate -c"
  targets="/etc/dae/config.dae · /etc/dae/assets/geoip-<sha256>.dat · /etc/dae/assets/geosite-<sha256>.dat · /usr/local/lib/dotm/dae-geo-update.py · /etc/systemd/system/dae.service.d/50-dotm-config.conf · /etc/systemd/system/loyalsoldier-v2ray-rules-dat-update.service · /etc/systemd/system/loyalsoldier-v2ray-rules-dat-update.timer"
/>

> [!NOTE]
> 用 `use_module "network/dae"` 引用内置模块。工作区的同名模块通过 `use_module "@/network/dae"` 引用。

## 快速示例

::: code-group

~~~ruby [hosts/office.rb]
use_module "network/dae",
  node_secrets: "@/secrets/dae.office-node.age",
  direct: {
    domains: ["office.example.com", "example.cn"],
    geosite: "cn",
    geoip: ["cn", "private"]
  },
  proxy: {
    domains: "service.example.com",
    geosite: ["google", "github"],
    geoip: "telegram"
  },
  fallback: :proxy
~~~

~~~text [config.dae 路由节选]
routing {
    # 默认管理连接和私网直连规则位于此处
    domain(suffix: 'example.cn', suffix: 'office.example.com') -> direct
    domain(suffix: 'service.example.com') -> proxy
    domain(geosite:cn) -> direct
    domain(geosite:github) -> proxy
    domain(geosite:google) -> proxy
    dip(geoip:cn) -> direct
    dip(geoip:private) -> direct
    dip(geoip:telegram) -> proxy
    fallback: proxy
}
~~~

:::

初始化工作区密钥后，每个条目只录入一行。选择手工节点或订阅，分别通过 `node_secrets:` 或 `subscription_secrets:` 引用密文。部署时把工作区私钥交给目标机。[敏感配置与密钥部署](../../../secrets.md)

~~~bash
dotm secret edit secrets/dae.office-node.age
dotm secret edit secrets/dae.office-subscription.age
~~~

录入并部署密钥后，从工作区经 SSH 在 `office` 预览和应用。初装时留意加密备份提示。[SSH 部署](../../../usage.md) · [首次安装软件包](#校验与生效)

~~~bash
dotm plan --host office
dotm apply --host office
~~~

## 参数参考

<!--@include: ../../../../spec/network/dae.md#params-->

## 受管资源与生效机制

### 受管资源

<!--@include: ../../../../spec/network/dae.md#resources-->

### 校验与生效

<!--@include: ../../../../spec/network/dae.md#validation-->

[落盘前校验](../../../ruby-api.md#file-validation) · [安装动作与重试](../../../ruby-api.md#action)

## 常见场景与协作

### 国内直连或仅代理指定分类

国内直连示例使用内置数据和默认的 `fallback: :proxy`。仅代理指定分类时，用 `fallback: :direct` 让其他流量直连。两种配置都应使用实际客户端的 DNS 设置测试域名分流，再检查 IP 分流与兜底出口。

::: code-group

~~~ruby [国内直连]
use_module "network/dae",
  subscription_secrets: "@/secrets/dae.office-subscription.age",
  direct: { geosite: "cn", geoip: "cn" }
~~~

~~~ruby [仅代理指定分类]
use_module "network/dae",
  node_secrets: "@/secrets/dae.office-node.age",
  proxy: { geosite: ["google", "github"], geoip: "telegram" },
  fallback: :direct
~~~

:::

### 在拨号网关混用原生规则

WAN 使用自动探测，并在 PPPoE 接口出现时绑定 `ppp0`。原生规则接管默认直连预设。示例从统一端口表读取实际 SSH 端口，先保护管理进程和双向 TCP 管理流量，再应用其余分流。用 `dotm ports --host office` 核对端口，并在关闭已有 SSH 会话前用独立会话验证登录。[统一端口表](../../../ruby-api.md#ports)

~~~ruby
ssh_ports = Array(port(:sshd, default: 22)).join(", ")

use_module "network/dae",
  node_secrets: "@/secrets/dae.office-node.age",
  lan_interface: "br-lan",
  wan_interface: [:auto, "ppp0"],
  routing_rules: <<~DAE,
    pname(NetworkManager, ssh, sshd, sshd-session, sshd-auth) -> direct
    l4proto(tcp) && sport(#{ssh_ports}) -> direct
    l4proto(tcp) && dport(#{ssh_ports}) -> direct
    pname(dnsmasq) && dport(53) -> must_direct
    dip(geoip:private) -> direct
  DAE
  direct: { domains: "office.example.com", geosite: "cn", geoip: "cn" },
  proxy: { geosite: ["google", "github"] },
  fallback: :proxy,
  dns: {
    upstreams: {
      primary: "udp://223.5.5.5:53",
      secondary: "tcp+udp://dns.google:53"
    },
    request: { fallback: :primary },
    response: { rules: [
      "upstream(secondary) -> accept",
      "ip(geoip:private) && !qname(geosite:cn) -> secondary"
    ] }
  }
~~~

仅代理下游 LAN 时，设置 `wan_interface: nil`，并将 `lan_interface:` 指向实际下游接口。客户端网关须指向这台主机。首次接管先应用 LAN 地址及转发设置，再启用 dae，从 LAN 分别核对直连和代理出口。[主机内核参数](../system/base.md) · [网关内核参数](https://github.com/daeuniverse/dae/blob/v2.1.3/docs/en/user-guide/kernel-parameters.md)

网关已有 dnsmasq 时，可在 `dns.bind:` 声明 `{ address: "192.168.40.1", port: 1053, protocol: :tcp_udp }`，把回环上的 dnsmasq 设为默认 DNS 上游。需要把网关的 53 端口转到 dae 时，可用 nftables 声明静态本地重定向。为发往网关 DNS 端口和 dnsmasq 上游的查询设置 `must_direct`，使其绕过 dae 的透明代理钩子。应用后从 LAN 测试新的 TCP、UDP 查询。[nftables 模块](./nftables.md)

### 多个 feature 协作与主机裁决

主机引用两个 feature 后保留其域名规则，新增 GeoSite，并以主机的 GeoIP 列表覆盖 feature 值。撤回 GeoIP 时，把主机的 `geoip:` 设为 `nil`，域名与 GeoSite 继续生效。

::: code-group

~~~ruby [features/network.rb]
use_module "network/dae", direct: { geoip: "cn" }
~~~

~~~ruby [features/office.rb]
use_module "network/dae", direct: { domains: "office.example.com" }
~~~

~~~ruby [hosts/router.rb]
use_feature "network"
use_feature "office"

use_module "network/dae",
  node_secrets: "@/secrets/dae.office-node.age",
  direct: { geosite: "cn", geoip: ["cn", "private"] }
~~~

:::

### 切换 Geo 数据与手动更新

若已在工作区 `assets/dae/` 维护两份自定义数据，可设置 `geo_data: "assets/dae"`，再用 `dotm build --host office` 生成配置包。在目标机换用新来源前，先核对它提供现有 DNS 和路由规则使用的分类。

使用内置数据时，可在目标机手动检查更新。即使设了 `geo_update: false`，也可以手动运行更新服务。

~~~bash
sudo systemctl start loyalsoldier-v2ray-rules-dat-update.service
systemctl list-timers loyalsoldier-v2ray-rules-dat-update.timer
sudo journalctl -u loyalsoldier-v2ray-rules-dat-update.service
~~~

## 安全边界、迁移与撤回

> [!WARNING]
> 接管、修改接口或撤回前保留带外控制台或独立 SSH 路径。先核对原有服务单元、管理端口、默认路由及防火墙，在关闭旧会话前从独立连接验证新会话可用。

### 迁移旧域名声明

~~~ruby
use_module "network/dae",
  node_secrets: "@/secrets/dae.office-node.age",
  direct: { domains: ["office.example.com"] },
  proxy: { domains: "service.example.com" }
~~~

### 备份、撤回与恢复

<!--@include: ../../../../spec/network/dae.md#withdrawal-->

## 相关页面

- [内置配置单元总览](../../index.md)
- [敏感配置与密钥管理](../../../secrets.md)
- [软件包、服务和动作的组合示例](../../../examples.md)
- [dae 内置模块规范](https://github.com/xingjianxu/dotm/blob/master/docs/spec/network/dae.md)
