# `network/imnulogin` {#builtin-network-imnulogin}

在 Arch 主机上定时登录内蒙古师范大学校园网。任意用户也可直接运行 `imnulogin`，账号和站点配置由系统服务读取。

<BuiltinMeta
  kind="Module"
  scope="system"
  call='use_module "network/imnulogin", credentials_secret: ..., site_secret: ...'
  path="builtin/modules/network/imnulogin/module.rb"
  pkg="python、polkit"
  pkg-source="official"
  validate="Python 凭据与站点配置校验器"
  targets="/etc/imnulogin/、imnulogin.service、imnulogin.timer"
/>

> [!NOTE]
> 用 `use_module "network/imnulogin"` 引用内置模块。工作区的同名模块用 `use_module "@/network/imnulogin"` 引用。

## 快速示例

::: code-group

~~~ruby [hosts/campus.rb]
use_module "network/imnulogin",
  credentials_secret: "@/secrets/imnu.credentials.age",
  site_secret: "@/secrets/imnu.site.age"
~~~

~~~ini [生成的 imnulogin.timer 节选]
[Timer]
OnBootSec=1min
OnUnitActiveSec=1h
Persistent=true
~~~

:::

## 参数参考

<!--@include: ../../../../spec/network/imnulogin.md#params-->

## 受管资源与生效机制

### 受管资源

<!--@include: ../../../../spec/network/imnulogin.md#resources-->

### 校验与生效

<!--@include: ../../../../spec/network/imnulogin.md#validation-->

[系统服务与定时器](../../../ruby-api.md#systemd-与变更动作) · [落盘前校验](../../../ruby-api.md#file-validation)

## 常见场景与协作

### 迁移旧客户端的两份配置

先为工作区和目标机准备 age 密钥。用 `dotm secret edit secrets/imnu.credentials.age` 输入原凭据的两行内容，再用 `dotm secret edit secrets/imnu.site.age` 写入站点 JSON。下面的门户地址和字段值为虚构示例，部署前替换为实际站点的值。

~~~json
{
  "origin": "http://portal.example.org:8080",
  "authorization": "example-authorization",
  "query": {
    "nasip": "192.0.2.10",
    "url": "http://example.org/",
    "wlanacname": "example-controller",
    "ssid": "example-network",
    "mac": "020000000001"
  },
  "form": {
    "nasip": "example-form-nasip",
    "url": "example-form-url",
    "wlanacname": "example-form-controller",
    "ssid": "example-form-network",
    "mac": "example-form-mac"
  },
  "referer_url": "http://example.org/generate_204"
}
~~~

从旧客户端的初始化请求提取 `origin` 和 `query`，从登录请求的 JSON 取 `form`，从登录请求头取 `authorization`，并把 `Referer` 查询字符串的 `url` 填入 `referer_url`。查询参数先按 URL 规则解码一次，登录 JSON 中的站点字段原样录入。完成后在工作区预览并应用。

~~~bash
dotm plan --host campus --sudo
dotm apply --host campus --sudo
~~~

[初始化密钥与录入敏感项](../../../secrets.md)

### 手动登录

在目标机直接运行 `imnulogin`。命令等待本次服务启动的结果。有日志读取权限的管理员可用 `journalctl -u imnulogin.service -n 20` 查看失败阶段。

### 暂停自动登录

在主机声明中设定 `enabled: false` 并应用，暂停定时触发和快速重试。恢复时将 `enabled:` 改回 `true`。

## 安全边界、迁移与撤回

> [!WARNING]
> 当前门户通过 HTTP 传输登录数据。确认目标网络可信，并核对现有客户端和定时器再启用模块。若远程维护依赖校园网，先保留本地控制台或备用连接。

### 备份、撤回与恢复

<!--@include: ../../../../spec/network/imnulogin.md#withdrawal-->

## 相关页面

- [内置配置单元总览](../../index.md)
- [NetworkManager 内置模块](./networkmanager.md)
- [软件包、服务和动作的组合示例](../../../examples.md)
- [imnulogin 内置模块规范](https://github.com/xingjianxu/dotm/blob/master/docs/spec/network/imnulogin.md)
