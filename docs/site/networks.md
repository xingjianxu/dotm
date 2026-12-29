# 网络声明 DSL（`networks`）

`networks` 描述接口拓扑、地址、DHCP/DNS/RA、PPPoE、动态 DNS、组网、防火墙和透明代理。dotm 为 Arch Linux 选择实现，主机可通过 `use_module` 配置软件或裁决生成的选项。

在主机入口的首条有效语句写 `dsl 2` 即可使用新版。无版本标记的主机沿用原有入口。详见[网络声明与 Arch 实现](https://github.com/xingjianxu/dotm/blob/master/docs/spec/top-level-dsl.md#network)。

## 在网络块内读取配置

`networks` 及其子块可以读取 `host_id`、`params`、`param_provided?` 和 `port`。共享端口在块外声明，服务和防火墙就能使用相同的值。

```ruby
dsl 2

port :sshd, 2222
use_module "network/sshd"
networks do
  firewall do
    allow_input :ssh, protocol: :tcp, ports: port(:sshd)
  end
end
```

## 工作站示例

```ruby
dsl 2

networks do
  ethernet :eth0, interface: "enp3s0" do
    ipv4 :dhcp, ignore_auto_dns: true
    ipv6 :auto
  end

  dns do
    nameservers "223.5.5.5", "114.114.114.114"
  end
end
```

## 家庭路由器示例

```ruby
dsl 2

networks do
  ddns :home,
    ipv4: { domains: "home.example.net" },
    ipv6: { domains: "home.example.net", interface: :internet }

  lan :lan, interface: "enp2s0" do
    address "192.168.10.1/24"
    dhcp 50..200, lease: "24h"
    ra :stateless
    internet_via :internet
  end

  wan :internet, interface: "enp1s0" do
    pppoe do
      username "example@isp"
      password_secret "isp/pass.age"
      delegate :lan, subnet_id: 0
    end
  end
end

use_module "network/ddns-go", credentials: { home: "@/secrets/cloudflare.home.age" }
```

这个配置通过 HTTPS 查询公网 IPv4 来更新 A 记录，通过 `:internet` 的 PPPoE 拨号接口取 IPv6 来更新 AAAA 记录。逻辑名可以引用后面或其他文件中声明的网络。需要直接指定网卡时传入接口名字符串。需要自定义查询端点时使用 `urls:`。域名和 Token 规则见 [`network/ddns-go`](./builtin/modules/network/ddns-go.md)。

当共享配置来自 feature 时，主机可以调用 `use_module "network/ddns-go"`，在 `updates:` 中按 `home:` 替换整条配置。撤回时同时设置 `updates: {home: nil}, credentials: {home: nil}`。

这里的 `dhcp 50..200` 包含 .200，写成 `dhcp 50...200` 时最后一个地址是 .199。空区间会报错。只需本地解析时可以单独写 `dns { hosts "nas.home.arpa" => "192.168.10.20" }` 或 `forward_zones`。`domain` 和 `search` 需要 DHCP 或 RA 地址池。

查询上例时，`net(:internet).interface` 返回承载接口 `enp1s0`，`net(:internet).ifname` 返回拨号接口 `ppp0`。独立声明 PPPoE 后也遵循这一规则。请在读 `addresses.to_a` 前补齐所有地址。只需一个命名地址时，可以用 `addresses[:main]`，随后仍能追加匿名地址。

## IPv6 转发

IPv4 的 `forward` 只按接口对放行。IPv6 要限制服务时，请同时写目的地址、协议和端口。例如下面两条规则使用不同的 `name:`，可同时保留，并允许主机按键单独覆盖。

```ruby
dsl 2

networks do
  wan :wan, interface: "enp1s0"
  lan :lan, interface: "enp2s0"
  firewall do
    forward :wan, to: :lan, ipv6: true, name: :web,
      destination: "2001:db8::a", protocol: :tcp, ports: 443
    forward :wan, to: :lan, ipv6: true, name: :admin,
      destination: "2001:db8::b", protocol: :tcp, ports: 8443
  end
end
```

省略三项条件会放行这个方向的 IPv6 新连接。主机可通过 module 按键裁决不同 feature 生成的规则。裁决后仍有同键冲突时会报错。即使主机随后撤回该规则，地址、协议和端口也必须合法。`allow_input` 和 `port_forward` 的名字写在第一个位置参数。主机角色固定使用入站丢弃策略，转发策略和 `mss_clamp` 只用于网关。`networks --json` 展示网络块生成的规则，最终效果以构建内容和目标预览为准。


上面的家庭路由器示例通过 `internet_via` 生成从 LAN 到拨号接口的 IPv6 白名单。省略策略时，有 IPv6 转发规则就使用 `:drop`，否则使用 `:unmanaged`。

如果希望所有可路由接口间都能双向发起 IPv6 连接，可在 `networks` 中声明以下策略。

```ruby
networks do
  firewall do
    ipv6_forward_policy :accept
  end
end
```

> [!WARNING]
> 这会跳过 `internet_via` 自动生成的 IPv6 白名单。路由可达且其他防火墙允许时，公网也能主动访问内网设备。仅需公开个别服务时，保留 `:drop` 并按目标地址、协议和端口放行。详见 [nftables 网关示例](./builtin/modules/network/nftables.md)。

## `net()` 查询

在 `networks` 块外或 ERB 模板中，可以通过 `net(:lan)` 查询已声明的网络和端点。

```ruby
iface = net(:lan).interface
subnet = net(:lan).ipv4.subnet
```

## 组网与透明代理

```ruby
dsl 2

networks do
  mesh :office do
    interface "office0"
    address "10.144.144.10/24"
    remote_subnet "10.88.0.0/16"
  end

  proxy :outbound do
    wan :auto
    direct :office
  end
end

use_module "network/easytier", network_name: "office-mesh",
  network_key_secret: "@/secrets/office.age", peers: "tcp://peer.example.net:11010"
use_module "network/dae", subscription_secrets: "@/secrets/outbound.age"
```

`:office` 和 `:outbound` 是逻辑名。Arch 选择 EasyTier 和 dae，代理根据 `:office` 的已声明网段生成直连规则。模块分别接收组网凭据和代理订阅。换用自定义 module 时可通过 `net(:office).interface` 等查询传入拓扑值。[EasyTier 模块](./builtin/modules/network/easytier.md) · [dae 模块](./builtin/modules/network/dae.md)

## 离线查看与解释

```bash
dotm networks --host lab
dotm networks --host lab --explain
dotm networks --host lab --json
dotm networks get lan.ipv4.subnet --host lab
dotm networks get lan.interface -H lab --json
```

在 `networks --json` 的 `hosts[].networks.properties` 中查找可用的属性路径。读取命名地址时可用 `lan.addresses.main.cidr`，其中 `main` 来自 `address` 的 `name: :main`。查询数组时，文本模式每行一个值，JSON 模式保留数组。

`get` 一次只查一台主机。把 `--host` 和 `--json` 放在 `get` 后面。属性未定义时返回 `1`，路径格式或选项位置错误时返回 `2`。

`--explain` 和 `--json` 可查看生成模块、来源、DDNS 的取址方式及推导出的接口。在 DSL 2 主机上，`--explain` 会另列主机裁决，`--json` 快照在 `overrides` 中给出对应位置。所有领域的实现选择见 `dotm build --json`。快照和解释输出隐藏密文路径和凭据。完整规范见[网络声明](https://github.com/xingjianxu/dotm/blob/master/docs/spec/networks.md)。
