# 网络声明 DSL（`networks`）

`networks` 提供与 `disks`、`boot` 同级的高级声明式网络配置。它把接口拓扑、地址、DHCP/DNS/RA、PPPoE、动态 DNS、EasyTier、防火墙与透明代理统一编译为现有内置模块调用，同时保留主机侧 `use_module` 覆盖能力。

本页示例使用当前版本的网络语法。计划中的[网络声明与软件配置分工](https://github.com/xingjianxu/dotm/blob/master/docs/spec/top-level-dsl.md#network)将分阶段交付。

## 在网络块内读取配置

`networks` 及其子块可以读取 `host_id`、`params`、`param_provided?` 和 `port`。共享端口在块外声明，服务和防火墙就能使用相同的值。

```ruby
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
networks do
  ddns :home, token_secret: "@/secrets/cloudflare.home.age",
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
```

这个配置通过 HTTPS 查询公网 IPv4 来更新 A 记录，通过 `:internet` 的 PPPoE 拨号接口取 IPv6 来更新 AAAA 记录。逻辑名可以引用后面或其他文件中声明的网络。需要直接指定网卡时传入接口名字符串。需要自定义查询端点时使用 `urls:`。域名和 Token 规则见 [`network/ddns-go`](./builtin/modules/network/ddns-go.md)。

当共享配置来自 feature 时，主机可以调用 `use_module "network/ddns-go"`，在 `updates:` 中用 `home:` 替换整条配置，或用 `updates: {home: nil}` 撤回这条更新。

这里的 `dhcp 50..200` 包含 .200，写成 `dhcp 50...200` 时最后一个地址是 .199。空区间会报错。只需本地解析时可以单独写 `dns { hosts "nas.home.arpa" => "192.168.10.20" }` 或 `forward_zones`。`domain` 和 `search` 需要 DHCP 或 RA 地址池。

查询上例时，`net(:internet).interface` 返回承载接口 `enp1s0`，`net(:internet).ifname` 返回拨号接口 `ppp0`。独立声明 PPPoE 后也遵循这一规则。请在读 `addresses.to_a` 前补齐所有地址。只需一个命名地址时，可以用 `addresses[:main]`，随后仍能追加匿名地址。

## IPv6 转发

IPv4 的 `forward` 只按接口对放行。IPv6 要限制服务时，请同时写目的地址、协议和端口。例如下面两条规则使用不同的 `name:`，可同时保留，并允许主机按键单独覆盖。

```ruby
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

省略三项条件会放行这个方向的 IPv6 新连接。同键不同内容会报错。即使主机随后撤回该规则，地址、协议和端口也必须合法。`allow_input` 和 `port_forward` 的名字写在第一个位置参数。主机角色固定使用入站丢弃策略，转发策略和 `mss_clamp` 只用于网关。`networks --json` 展示网络块生成的规则，主机另外传给模块的覆盖值以最终配置文件为准。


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

在 `networks` 块外（以及 ERB 模板中）通过 `net(:lan)` 查询已声明网络与端点：

```ruby
iface = net(:lan).interface
subnet = net(:lan).ipv4.subnet
```

## 离线查看与解释

```bash
dotm networks --host lab
dotm networks --host lab --explain
dotm networks --host lab --json
dotm networks get lan.ipv4.subnet --host lab
```

`--explain` 和 `--json` 可查看 DDNS 条目的声明位置、各地址族的取址方式及推导出的接口。主机覆盖后的配置以构建产物为准。快照与 CLI 输出会隐藏密文路径和凭据。完整规范见仓库 `docs/spec/networks.md`。
