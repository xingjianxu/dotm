# `network/smbd` {#builtin-network-smbd}

`smbd` 在 Arch Linux 上配置 Samba 文件共享。你可以在同一台服务器上提供团队的认证共享和访客共享，并启用 Windows 网络邻居或 NetBIOS 发现。

<BuiltinMeta
  kind="Module"
  scope="system"
  call='use_module "network/smbd", ...'
  path="builtin/modules/network/smbd/module.rb"
  pkg="samba，启用 WSD 时另装 wsdd"
  pkg-source="official"
  validate="testparm -s"
  targets="/etc/samba/smb.conf、smb.service、可选的 nmb.service 和 wsdd.service"
/>

> [!NOTE]
> 用 `use_module "network/smbd"` 启用内置模块。用 `use_module "@/network/smbd"` 引用工作区里的同名模块。

## 快速示例

::: code-group

```ruby [hosts/files.rb]
use_module "network/smbd",
  discovery: :wsd,
  shares: {
    team: { path: "/srv/samba/team", groups: "staff", writable: true },
    public: { path: "/srv/samba/public", access: :guest }
  }
```

```ini [smb.conf 中的共享节]
[public]
path = /srv/samba/public
browseable = yes
read only = yes
guest ok = yes
guest only = yes

[team]
path = /srv/samba/team
browseable = yes
read only = no
guest ok = no
valid users = +staff
```

:::

这台服务器使用目标机的系统主机名和默认监听范围。如果只想在局域网提供文件服务和 WSD 发现，可加上 `interfaces: "br-lan"`，并将网卡名换成目标机的实际名称。

## 参数参考

<!--@include: ../../../../spec/network/smbd.md#params-->

## 受管资源与生效机制

### 受管资源

<!--@include: ../../../../spec/network/smbd.md#resources-->

### 校验与生效

<!--@include: ../../../../spec/network/smbd.md#validation-->

[安装动作与重试](../../../ruby-api.md#action)

可用 `dotm plan --host files --sudo` 核对文件、服务和备份变化，再运行 `dotm apply --host files --sudo`。[Ruby DSL 的落盘前校验](../../../ruby-api.md#file-validation)

## 常见场景与协作

### 在固定地址提供文件服务

使用 `listen_addresses: ["192.0.2.20", "2001:db8::20"]` 绑定目标机上已有的 IPv4 和 IPv6 地址。将示例地址替换为服务器的实际地址，省略 `discovery:` 和 `interfaces:`；如果此前继承了这两项，传 `nil` 撤回。应用后用 `ss -ltn 'sport = :445'` 核对实际监听。

### 给团队成员开通共享

在目标机准备共享目录，并按所需读写权限设置组权限或 ACL。将 Unix 账号加入相应组，应用模块后为已有账号交互录入 Samba 密码：

```bash
sudo smbpasswd -a alice
```

Windows 文件资源管理器可通过 `\\files\team` 打开共享。Arch 客户端可以用 `smbclient //files/team -U alice` 核对，也可用服务器 IP 代替名称。

### 从局域网访问访客共享

访客共享以 `nobody` 访问目录。先检查该账号具有所需的搜索和读取权限，再用 `smbclient //files/public -N -U '%'` 验证。需要上传文件时，再为专用目录配置写权限并设置 `writable: true`。Windows 客户端在要求 SMB 签名或禁止访客登录时应使用认证共享。[Microsoft 访客登录说明](https://learn.microsoft.com/en-us/windows-server/storage/file-server/enable-insecure-guest-logons-smb2-and-smb3)

### 从主机覆盖 feature 分配的共享

多个 feature 可为同一服务器添加不同共享。主机若只需要撤回其中一个，用与下层声明相同的键移除它：

```ruby
use_module "network/smbd", shares: { public: nil }
```

要修改继承的共享，按该共享补齐全部所需属性。同名定义按整条共享替换。

## 安全边界、迁移与撤回

> [!WARNING]
> 默认监听所有网卡。接管前请核对目标机的防火墙、原有共享和配置覆盖，保留可用的管理连接。可通过 `interfaces:` 指定文件服务与发现使用的网卡，或通过 `listen_addresses:` 限定 SMB 地址。

### 备份、撤回与恢复

<!--@include: ../../../../spec/network/smbd.md#withdrawal-->

## 相关页面

- [内置配置单元总览](../../index.md)
- [核心机制与安全保护](../../../how-it-works.md)
- [软件包、服务和动作的组合示例](../../../examples.md)
- [`smbd` 内置模块规范（GitHub）](https://github.com/xingjianxu/dotm/blob/master/docs/spec/network/smbd.md)
