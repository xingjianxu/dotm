# `network/ddns-go` {#builtin-network-ddns-go}

在 Arch 主机上运行 ddns-go，将公网 IPv4 或 IPv6 地址同步到 Cloudflare。域名和取址方式由工作区声明。

<BuiltinMeta
  kind="Module"
  scope="system"
  call='use_module "network/ddns-go", updates: ...'
  path="builtin/modules/network/ddns-go/module.rb"
  pkg="ddns-go"
  pkg-source="aur"
  validate="jq"
  targets="/etc/ddns-go/config.yml"
/>


## 快速示例

::: code-group

~~~ruby [hosts/home.rb]
use_module "network/ddns-go", updates: {
  home: {
    token_secret: "@/secrets/cloudflare.home.age",
    ipv4: { domains: "home.example.net" },
    ipv6: { domains: "home.example.net", interface: "wan0" }
  }
}
~~~

~~~json [生成配置节选]
{
  "name": "home",
  "ipv4": {
    "domains": ["home.example.net"],
    "enable": true,
    "gettype": "url",
    "url": "https://ip.3322.net/,https://myip.ipip.net/"
  },
  "ipv6": {
    "domains": ["home.example.net"],
    "enable": true,
    "gettype": "netInterface",
    "netinterface": "wan0"
  }
}
~~~

:::

## 参数参考

<!--@include: ../../../../spec/network/ddns-go.md#params-->

## 受管资源与生效机制

### 受管资源

<!--@include: ../../../../spec/network/ddns-go.md#resources-->

### 校验与生效

<!--@include: ../../../../spec/network/ddns-go.md#validation-->

[安装动作与重试](../../../ruby-api.md#action)

[落盘前校验](../../../ruby-api.md#file-validation) · [Arch 软件包管理](../../../troubleshooting.md#软件包与-aur-安装)

## 常见场景与协作

### 录入 Cloudflare Token

先为目标主机准备 age 密钥。在提示时输入 Token，随后预览并应用。

~~~bash
dotm secret edit secrets/cloudflare.home.age
dotm plan --host home
dotm apply --host home
~~~

[敏感配置与密钥初始化](../../../secrets.md)

### 指定自定义公网查询

在地址族配置中设置 `urls:` 可覆盖该地址族的默认列表。令自建 HTTPS 接口返回该地址族的公网 IP。设置多个地址时，ddns-go 按声明顺序查询。

### 多个 feature 协作

在新版网络块中使用 `ddns :home, ipv4: {domains: "home.example.net"}` 声明更新，通过 `use_module "network/ddns-go", credentials: {home: "@/secrets/cloudflare.home.age"}` 提供凭据。feature 可以分别声明不同更新，主机可以按键替换更新或凭据。[新版网络示例](../../../networks.md#家庭路由器示例)

## 安全边界、迁移与撤回

> [!WARNING]
> 检查是否有其他客户端在更新同一记录。若管理连接依赖该域名，应用前记录可直接连接的管理地址。

### 备份、撤回与恢复

<!--@include: ../../../../spec/network/ddns-go.md#withdrawal-->

## 相关页面

- [内置配置单元总览](../../index.md)
- [核心机制与安全保护](../../../how-it-works.md)
- [软件包、服务和动作的组合示例](../../../examples.md)
- [ddns-go 内置模块规范](https://github.com/xingjianxu/dotm/blob/master/docs/spec/network/ddns-go.md)
