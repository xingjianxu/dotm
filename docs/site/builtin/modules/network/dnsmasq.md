# `network/dnsmasq` {#builtin-network-dnsmasq}

给工作站配置回环 DNS 缓存和内部域名，或让网关在指定网段分配 IPv4、IPv6 地址并发布 IPv6 路由通告。

<BuiltinMeta
  kind="Module"
  scope="system"
  call='use_module "network/dnsmasq"'
  path="builtin/modules/network/dnsmasq/module.rb"
  pkg="dnsmasq"
  pkg-source="official"
  validate="dnsmasq --test -C %s"
  targets="/etc/dnsmasq.conf、dnsmasq.service"
/>

> [!NOTE]
> `use_module "network/dnsmasq"` 引用内置模块。工作区同名模块用 `use_module "@/network/dnsmasq"` 引用。

## 快速示例

::: code-group

~~~ruby [回环 DNS]
use_module "network/dnsmasq",
  upstreams: ["192.0.2.53", "2001:db8::53"],
  forward_zones: { "corp.example" => "10.20.0.53" },
  hosts: { "printer.home.arpa" => ["192.168.40.10", "fd40:1::10"] }
~~~

~~~ruby [双栈网关]
use_module "network/dnsmasq", role: :router,
  pools: {
    office: {
      interface: "br0",
      ipv4: {
        subnet: "192.168.40.0/24", start: "192.168.40.100", end: "192.168.40.199",
        reservations: { "02:00:00:00:40:10" => { address: "192.168.40.10", hostname: "printer" } }
      },
      ipv6: { prefix: :interface, mode: :stateless }
    }
  }
~~~

~~~ruby [PPPoE 网关]
use_module "network/dnsmasq", role: :router,
  resolv_file: "/run/pppoe-dns.conf",
  dhcp_authoritative: true, domain: "lan", domain_search: ["lan", "home.arpa"],
  hosts: { "gateway.lan" => "192.168.40.1" },
  pools: {
    office: {
      interface: "br0",
      ipv4: {
        subnet: "192.168.40.0/24", start: "192.168.40.100", end: "192.168.40.199",
        lease_time: "24h", gateway: "192.168.40.1", dns_servers: "192.168.40.1"
      }
    }
  }
~~~

:::

把上游示例地址换成实际可达的解析器。网关示例使用 `br0` 的 `192.168.40.1/24`。双栈示例还需要可用于构造前缀的 IPv6 地址。PPPoE 网关通过 `network/pppoe` 的 `use_peer_dns: "/run/pppoe-dns.conf"` 发布动态上游。用 `dotm plan --host gateway --sudo` 预览，再用 `dotm apply --host gateway --sudo` 应用。首次接管的两种安装路径见[校验与生效](#校验与生效)。

## 参数参考

<!--@include: ../../../../spec/network/dnsmasq.md#params-->

## 受管资源与生效机制

### 受管资源

<!--@include: ../../../../spec/network/dnsmasq.md#resources-->

### 校验与生效

<!--@include: ../../../../spec/network/dnsmasq.md#validation-->

[安装动作与重试](../../../ruby-api.md#action)

[文件落盘前校验](../../../ruby-api.md#file-validation)

## 常见场景与协作

### 给本机应用使用 DNS 缓存

部署前运行 `dotm ports --host lab`，核对 `dnsmasq` 及其他服务登记的端口。

先用 `dig @127.0.0.1 printer.home.arpa A` 和 `dig @127.0.0.1 printer.home.arpa AAAA` 核对本地记录，再查询内部域与外部域。当系统解析器指向本机 DNS 服务时，用 `upstreams:` 或 `resolv_file:` 指定独立的上游，避免解析回环。

### 在两个直连网段分配地址

为两个 LAN 分别声明与实际接口地址匹配的 `subnet:` 和动态范围。两池都省略 `interface:` 时，dnsmasq 依据请求到达的网段选择地址池。若 DNS 和 DHCP 都应限于 LAN，为每个池填写实际接口名。端口与包转发策略由网关配置提供；按需组合系统内核设置和防火墙。[内核参数](../system/base.md) · [网关防火墙](./nftables.md)

### 选择固定或动态 IPv6 前缀

若要把固定前缀的通告限于 `br0`，给每个池都写上 `interface: "br0"`，包括仅提供 IPv4 的池。要在多个接口分别通告各自的前缀，可给每个具名池使用 `prefix: :interface`。

站点使用固定前缀时，可声明 `ipv6: { prefix: "fd40:1::/64", mode: :stateful, start: "fd40:1::100", end: "fd40:1::1ff" }`。上级路由器委派的前缀会变化时，改用 `prefix: :interface` 和 `"::100"`、`"::1ff"` 偏移，并让网络管理器把委派前缀配置到 LAN。前缀更新后，从 LAN 客户端检查新通告和租约。

### 在主机上撤回 feature 提供的记录

若办公网 feature 设置了 `hosts: { "printer.home.arpa" => "192.168.40.10" }`，主机可用 `use_module "network/dnsmasq", hosts: { "printer.home.arpa" => nil }` 撤回。其他 feature 的记录继续合并到同一份配置中。

## 安全边界、迁移与撤回

> [!WARNING]
> 通配池会让直连 WAN 邻居也能使用 DNS。接管远程网关前，核对各接口上的 DNS、DHCP 与 RA 服务范围，并保留独立于新地址池和域名解析的管理入口。

### 备份、撤回与恢复

<!--@include: ../../../../spec/network/dnsmasq.md#withdrawal-->

## 相关页面

- [内置配置单元总览](../../index.md)
- [主机内核设置](../system/base.md) · [网关防火墙](./nftables.md)
- [PPPoE 动态上游](./pppoe.md)
- [软件包、服务和动作的组合示例](../../../examples.md)
- [dnsmasq 内置模块规范](https://github.com/xingjianxu/dotm/blob/master/docs/spec/network/dnsmasq.md)

## 实际系统操作与产出文件

该模块（`scope :system`）安装 `dnsmasq`，接管主配置 `/etc/dnsmasq.conf`（支持 `:dns` 与 `:router` 两种角色），启用 `dnsmasq.service` 并在配置变更时重启服务。

### 实际配置操作

- **软件包管理**：`package:` 非 `nil`（默认 `"dnsmasq"`）时声明 `packages params[:package]`；传入 `package: nil` 时省略。无 AUR 包声明。
- **端口声明**：始终声明 `port(:dnsmasq, fixed: 53)`。
- **目录与文件写入**：不显式创建目录或符号链接，始终以 `root:root`、`0644` 写入 `/etc/dnsmasq.conf`（首行 `# Managed by dotm (builtin/network/dnsmasq)`，固定含 `bind-dynamic`，按角色输出监听接口、上游 DNS/转发域、静态主机记录、DHCP/RA 地址池及受控 `extra_config`）。
- **服务与系统命令 / 动作**：
  - `systemd.enable "dnsmasq.service"`；
  - `action "restart-dnsmasq"`（`watch: ["/etc/dnsmasq.conf"]`，`on_install: :skip`），执行 `/usr/bin/systemctl restart dnsmasq.service`（使用 `restart` 而非 `try-restart`）。
- **校验动作**：落盘前执行 `/usr/bin/dnsmasq --test -C %s` 检查语法与语义。

### 产出文件与目录

| 路径 | 类型与权限 | 生成条件 | 用途与内容来源 |
| --- | --- | --- | --- |
| `/etc/dnsmasq.conf` | 文件，`root:root`，`0644` | 始终 | dnsmasq 完整主配置（DNS 与可选 DHCP/IPv6 RA 地址池） |

运行时副作用：`systemd.enable` 维护 `dnsmasq.service` 启用符号链接；开启 DHCP 后 `dnsmasq` 会在运行期按自身默认路径维护租约文件（如 `/var/lib/misc/dnsmasq.leases`）；首次覆盖已有 `/etc/dnsmasq.conf` 时 dotm 会留存 `.bak` 备份。
