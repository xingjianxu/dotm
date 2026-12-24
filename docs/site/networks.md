# 网络声明 DSL（`networks`）

`networks` 提供与 `disks`、`boot` 同级的高级声明式网络配置。它把接口拓扑、地址、DHCP/DNS/RA、PPPoE、EasyTier、防火墙与透明代理统一编译为现有内置模块调用，同时保留主机侧 `use_module` 覆盖能力。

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

所有快照与 CLI 输出均严格脱敏，不包含任何密文路径或凭据。完整规范见仓库 `docs/spec/networks.md`。
