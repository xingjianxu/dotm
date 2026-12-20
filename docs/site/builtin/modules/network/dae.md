# `network/dae` {#builtin-network-dae}

让 Arch 主机使用 dae 透明代理本机或下游 LAN 流量，支持自定义 DNS、分流规则和 Geo 数据。节点链接及订阅保存在工作区的 age 条目中。

<BuiltinMeta
  kind="Module"
  scope="system"
  call='use_module "network/dae", node_secrets: ...'
  path="builtin/modules/network/dae/module.rb"
  pkg="dae、python"
  pkg-source="official"
  validate="Python URI 检查、dae validate -c"
  targets="/etc/dae/config.dae · /etc/systemd/system/dae.service.d/50-dotm-config.conf · /etc/dae/assets/geoip-<sha256>.dat · /etc/dae/assets/geosite-<sha256>.dat"
/>

> [!NOTE]
> 用 `use_module "network/dae"` 引用内置模块。工作区的同名模块通过 `use_module "@/network/dae"` 引用。

## 快速示例

::: code-group

~~~ruby [hosts/office.rb]
use_module "network/dae",
  node_secrets: "@/secrets/dae.office-node.age",
  direct_domains: "office.example.org",
  extra_config: "check_interval: 45s"
~~~

~~~text [config.dae 节选]
# Managed by dotm (builtin/network/dae)
# ...
global {
    tproxy_port: 12345
    tproxy_port_protect: true
    disable_waiting_network: true
    auto_config_kernel_parameter: false
    log_level: warn
    wan_interface: auto
    check_interval: 45s
}
~~~

:::

录入 `dae.office-node` 并部署目标机私钥后，从工作区运行以下命令，经 SSH 在 `office` 预览和应用。初装时留意加密备份提示。[SSH 部署](../../../usage.md) · [首次安装软件包](#校验与生效)

~~~bash
dotm plan --host office --sudo
dotm apply --host office --sudo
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

### 录入节点或订阅

初始化工作区密钥后，每个条目只录入一行。使用手工节点时录入 `secrets/dae.office-node.age`，或把订阅录入 `secrets/dae.office-subscription.age` 并在 `subscription_secrets:` 引用 `@/secrets/dae.office-subscription.age`。部署时把工作区私钥交给目标机。[敏感配置与密钥部署](../../../secrets.md)

~~~bash
dotm secret edit secrets/dae.office-node.age
dotm secret edit secrets/dae.office-subscription.age
~~~

### 只代理下游 LAN

在网关设置 `wan_interface: nil` 和 `lan_interface: "br-lan"`，把 `br-lan` 换成实际下游接口。确认客户端的网关指向这台主机，依据实际拓扑配置转发和防火墙。应用后从 LAN 客户端分别核对直连与代理出口。[网关内核参数](https://github.com/daeuniverse/dae/blob/v2.1.3/docs/en/user-guide/kernel-parameters.md)

首次在线接管时，先应用并核对 LAN 地址及转发设置，再启用 dae。使用 `system/base` 管理 IPv4 全局转发及每个代理 LAN 的 IPv6 转发。启用 DNS 监听后，直接查询声明的地址和端口验收应答。 [主机内核参数](../system/base.md)

### 仅代理指定域名

设置 `proxy_domains: ["service.example.org"]` 和 `fallback: :direct`。用实际客户端的 DNS 设置验证该域名命中代理规则，再核对未命中规则的连接走直连。若主机还有其他监听或保留端口，用 `dotm ports --host office` 核对 `:dae` 取值及冲突。[统一端口表](../../../ruby-api.md#ports)

### 在拨号网关使用原生分流

将 `geoip.dat` 和 `geosite.dat` 放入工作区 `assets/dae/`。示例使用 GeoIP 的 `private`、`cn` 和 GeoSite 的 `cn` 分类。WAN 使用自动探测，并在 PPPoE 接口出现时绑定 `ppp0`。

~~~ruby
ssh_ports = Array(port(:sshd, default: 22)).join(", ")

use_module "network/dae",
  node_secrets: "@/secrets/dae.office-node.age",
  lan_interface: "br-lan",
  wan_interface: [:auto, "ppp0"],
  geo_data: "assets/dae",
  routing_rules: <<~DAE,
    pname(NetworkManager, ssh, sshd, sshd-session, sshd-auth) -> direct
    l4proto(tcp) && sport(#{ssh_ports}) -> direct
    l4proto(tcp) && dport(#{ssh_ports}) -> direct
    dip(geoip:private) -> direct
    dip(geoip:cn) -> direct
    domain(geosite:cn) -> direct
  DAE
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

用 `dotm build --host office` 在发起端生成配置包。需要核对规则和数据能否配合使用时，在隔离环境中用 dae 2.1.3 的 `dae validate -c` 检查渲染后的配置。

网关已有 dnsmasq 时，可在 `dns.bind:` 声明 `{ address: "192.168.40.1", port: 1053, protocol: :tcp_udp }`，把回环上的 dnsmasq 设为默认 DNS 上游。需要把网关的 53 端口转到 dae 时，可用 nftables 声明静态本地重定向。为发往网关 DNS 端口和 dnsmasq 上游的查询设置 `must_direct`，使其绕过 dae 的透明代理钩子。应用后从 LAN 测试新的 TCP、UDP 查询。[nftables 模块](./nftables.md)

## 安全边界、迁移与撤回

> [!WARNING]
> 接管、修改接口或撤回前保留带外控制台或独立 SSH 路径。先核对原有服务单元、管理端口、默认路由及防火墙，在关闭旧会话前从独立连接验证新会话可用。

### 备份、撤回与恢复

<!--@include: ../../../../spec/network/dae.md#withdrawal-->

## 相关页面

- [内置配置单元总览](../../index.md)
- [敏感配置与密钥管理](../../../secrets.md)
- [软件包、服务和动作的组合示例](../../../examples.md)
- [dae 内置模块规范](https://github.com/xingjianxu/dotm/blob/master/docs/spec/network/dae.md)

## 实际系统操作与产出文件

该模块（`scope :system`）安装 `dae` 与 `python`，写入敏感配置文件 `/etc/dae/config.dae`（及可选 Geo 数据库资源）与 systemd drop-in，启用 `dae.service` 并在配置或资源变更时 `try-restart` 服务。

### 实际配置操作

- **软件包管理**：`package:` 非 `nil`（默认 `"dae"`）时声明 `packages params[:package], "python"`；传入 `package: nil` 时同时省略 `"dae"` 和 `"python"`（但校验仍需 `/usr/bin/python` 与 `/usr/bin/dae`）。
- **端口声明**：始终声明 `port(:dae, default: 12345)`（`tproxy_port`）；配置 `dns[:bind]` 时额外声明 `port(:dae_dns, claim: ...)`。
- **目录与文件写入**：始终以 `root:root`、`0600` 写入 `/etc/dae/config.dae`（含节点/订阅敏感项、路由规则、DNS、全局参数与受控 `extra_config`）；通过 `systemd.dropin` 写入 `/etc/systemd/system/dae.service.d/50-dotm-config.conf`（设置 `LimitCORE=0`、`StandardOutput=null`、`StandardError=null`，非回环 `dns[:bind]` 时附加 `Wants=`/`After=network-online.target`）。启用 `geo_data:` 时额外创建 `/etc/dae/assets`（`0755`）并写入带 SHA-256 指纹的 `geoip` / `geosite` 数据文件（`0644`）。
- **服务与系统命令 / 动作**：
  - `systemd.enable "dae.service"`；
  - `action "restart-dae"`（`watch: ["/etc/dae/config.dae", "/etc/systemd/system/dae.service.d/50-dotm-config.conf", *asset_paths]`，`on_install: :skip`），执行 `/usr/bin/systemctl try-restart dae.service`。
- **校验动作**：`/etc/dae/config.dae` 落盘前运行 `/usr/bin/python -I -B -c <validate.py> %s`（禁用 core dump、校验节点/订阅 URI，并在输入路径不以 `.dae` 结尾时创建同目录临时符号链接 `<path>.dae` 后静默运行 `/usr/bin/dae validate -c <candidate>`，结束时删除临时符号链接）。

### 产出文件与目录

| 路径 | 类型与权限 | 生成条件 | 用途与内容来源 |
| --- | --- | --- | --- |
| `/etc/dae/config.dae` | 文件，`root:root`，`0600` | 始终 | 完整 dae 配置（含解密后的节点/订阅凭据，首行 `# Managed by dotm (builtin/network/dae)`） |
| `/etc/systemd/system/dae.service.d/50-dotm-config.conf` | 文件（systemd drop-in） | 始终 | 关闭 core dump 与日志输出，按需添加 `network-online.target` 依赖 |
| `/etc/dae/assets` | 目录，`root:root`，`0755` | 启用 `geo_data` | 本地 Geo 数据库存放目录 |
| `/etc/dae/assets/geoip-<sha256>.dat` | 文件，`root:root`，`0644` | 启用 `geo_data` | 来自工作区 `geoip.dat` 的二进制数据库 |
| `/etc/dae/assets/geosite-<sha256>.dat` | 文件，`root:root`，`0644` | 启用 `geo_data` | 来自工作区 `geosite.dat` 的二进制数据库 |

运行时副作用：`systemd.enable` 维护 `dae.service` 启用符号链接；`auto_config_kernel_parameter` 等内核行为由 `dae` 启动后自行调整；校验时生成的临时 `.dae` 符号链接会在 `finally` 中自动清理。首次覆盖含敏感项的 `config.dae` 时 dotm 会留存加密备份。
