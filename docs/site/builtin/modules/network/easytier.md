# `network/easytier` {#builtin-network-easytier}

用 EasyTier 将 Arch 主机加入私有 VPN。每台主机可以固定虚拟 IPv4 地址，也可以让 EasyTier 分配地址。

<BuiltinMeta
  kind="Module"
  scope="system"
  call='use_module "network/easytier", ...'
  path="builtin/modules/network/easytier/module.rb"
  pkg="easytier-core"
  pkg-source="official"
  validate="easytier-core --check-config"
  targets="/etc/easytier/dotm.toml、easytier.service"
/>

> [!NOTE]
> 用 `use_module "network/easytier"` 引用内置模块。工作区的同名模块通过 `use_module "@/network/easytier"` 引用。

## 快速示例

::: code-group

~~~ruby [hosts/office.rb]
use_module "network/easytier",
  network_name: "office-mesh",
  network_key_secret: "@/secrets/easytier.office.age",
  ipv4: "10.144.144.10/24",
  listeners: "tcp://192.0.2.10:11010"
~~~

~~~ruby [hosts/laptop.rb]
use_module "network/easytier",
  network_name: "office-mesh",
  network_key_secret: "@/secrets/easytier.office.age",
  ipv4: "10.144.144.11/24",
  peers: "tcp://192.0.2.10:11010"
~~~

:::

把 `192.0.2.10` 换成 `office` 主机上可供对等节点连接的地址。两个条目分别为目标机加密，录入相同的组网密钥。

## 参数参考

<!--@include: ../../../../spec/network/easytier.md#params-->

## 受管资源与生效机制

### 受管资源

<!--@include: ../../../../spec/network/easytier.md#resources-->

### 校验与生效

<!--@include: ../../../../spec/network/easytier.md#validation-->

[安装动作与重试](../../../ruby-api.md#action)

可用 `dotm plan --host office --sudo` 预览文件和服务变更，再用 `dotm apply --host office --sudo` 应用。[落盘前校验](../../../ruby-api.md#file-validation)

## 常见场景与协作

### 录入组网密钥

[初始化工作区 age 密钥](../../../secrets.md)后，录入一份组网密钥供 `office` 与 `laptop` 引用。

~~~bash
dotm secret edit secrets/easytier.office.age
~~~

[敏感配置与密钥初始化](../../../secrets.md)

### 让 EasyTier 分配地址

在接入侧省略 `ipv4:`，保留已确认可用的 `peers:`。应用后用 `ip -4 address` 核对虚拟网卡获得的地址，再从组网内的另一台主机验证连通。

## 安全边界、迁移与撤回

> [!WARNING]
> 接管或撤回 EasyTier 前保留独立 SSH 或控制台入口。先核对原有服务参数、监听地址、端口和管理路由，再重启服务。

### 备份、撤回与恢复

<!--@include: ../../../../spec/network/easytier.md#withdrawal-->

## 相关页面

- [内置配置单元总览](../../index.md)
- [核心机制与安全保护](../../../how-it-works.md)
- [软件包、服务和动作的组合示例](../../../examples.md)
- [EasyTier 内置模块规范](https://github.com/xingjianxu/dotm/blob/master/docs/spec/network/easytier.md)
