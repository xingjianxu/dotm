# `network/caddy` {#builtin-network-caddy}

通过 `web` 或显式模块调用管理反向代理、静态站点和 HTTPS。支持选择编入了 Cloudflare DNS 插件的 Arch 软件包。

<BuiltinMeta
  kind="Module"
  scope="system"
  call='use_module "network/caddy"'
  path="builtin/modules/network/caddy/module.rb"
  pkg="caddy"
  pkg-source="official"
  validate="caddy validate --adapter caddyfile"
  targets="/etc/caddy/Caddyfile"
/>


## 快速示例

目标机缺少 Caddy 时，应用先安装官方包，再接管 Caddyfile。

::: code-group

~~~ruby [新版主机]
dsl 2

web do
  site "api.example.com" do
    reverse_proxy "127.0.0.1:3000"
  end
  site "docs.example.com" do
    file_server "/srv/docs"
  end
end
~~~

~~~ruby [无版本标记的主机]
caddy.host "api.example.com", reverse_proxy: "127.0.0.1:3000"
caddy.host "docs.example.com", file_server: "/srv/docs"
~~~

~~~text [Caddyfile]
# Managed by dotm (builtin/network/caddy)
{
	admin unix//run/caddy/admin.socket
}
api.example.com {
	reverse_proxy 127.0.0.1:3000
}
docs.example.com {
	root * "/srv/docs"
	file_server
}
~~~

:::

## 参数参考

<!--@include: ../../../../spec/network/caddy.md#params-->

## 受管资源与生效机制

### 受管资源

<!--@include: ../../../../spec/network/caddy.md#resources-->

### 校验与生效

<!--@include: ../../../../spec/network/caddy.md#validation-->

[安装动作与重试](../../../ruby-api.md#action)

[落盘前校验](../../../ruby-api.md#file-validation)

## 常见场景与协作

### 保留已有 Caddyfile

把文件放到主机入口对应的资源目录，再写 `use_module "network/caddy", caddyfile: resource_text("Caddyfile")`。可通过 `web` 附加站点。内网临时站点可声明地址 `http://docs.internal:8080`。

### 多个 feature 声明站点

应用 feature 可用 `web` 分别添加自己的站点。同一地址有不同配置时，主机用 `use_module "network/caddy", hosts: { "api.example.com" => { reverse_proxy: "127.0.0.1:8080" } }` 确定该地址的配置。把同键的值写成 `nil` 可撤回该地址，其他站点继续生效。

### 用 Cloudflare DNS-01 签发证书

按校验说明准备凭据文件，再应用以下声明。应用后可用 `caddy list-modules` 核对 `dns.providers.cloudflare`。

~~~ruby
site_body = <<~CADDY
  tls {
    dns cloudflare {env.CF_API_TOKEN}
  }
  reverse_proxy 127.0.0.1:3000
CADDY
use_module "network/caddy", package: "caddy-cloudflare",
  hosts: { "app.example.com" => { body: site_body } }
~~~

其他插件可在构建机用 [xcaddy](https://github.com/caddyserver/xcaddy#custom-builds) 固定核心和插件版本后制成兼容 Arch 包，目标端安装后使用 `package: nil`。

## 安全边界、迁移与撤回

> [!WARNING]
> 接管前检查既有站点与管理端点。管理域名承载运维入口时保留独立访问通道。

### 备份、撤回与恢复

<!--@include: ../../../../spec/network/caddy.md#withdrawal-->

## 相关页面

- [内置配置单元总览](../../index.md)
- [核心机制与安全保护](../../../how-it-works.md)
- [软件包、服务和动作的组合示例](../../../examples.md)
- [Caddy 内置模块规范](https://github.com/xingjianxu/dotm/blob/master/docs/spec/network/caddy.md)
