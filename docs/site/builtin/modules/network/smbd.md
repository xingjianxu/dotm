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
  targets="/etc/samba/smb.conf · /etc/samba/dotm-smbd-interfaces.sh · /etc/systemd/system/smb.service.d/50-dotm-config.conf · /etc/systemd/system/nmb.service.d/50-dotm-config.conf · /etc/systemd/system/wsdd.service.d/50-dotm-config.conf"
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

## 实际系统操作与产出文件

该模块（`scope :system`）安装 `samba`（启用 WSD 发现时追加 `wsdd`），接管 `/etc/samba/smb.conf` 及相关 systemd drop-in，按参数启停 `smb.service`、`nmb.service`、`wsdd.service` 并在配置变更时校验并 `try-restart` 对应服务。

### 实际配置操作

- **软件包管理**：`package:` 非 `nil`（默认 `"samba"`）时声明 `packages "samba"`，且 `discovery` 包含 `:wsd` 时追加 `packages "wsdd"`；传入 `package: nil` 时同时省略两者。
- **端口声明**：始终声明 `port(:smb, fixed: 445)`；包含 `:netbios` 时声明 `port(:smb_netbios, fixed: [137, 138, 139])`；包含 `:wsd` 时声明 `port(:smb_wsd, fixed: [3702, 5357])`。
- **目录与文件写入**：不显式创建目录或符号链接，始终以 `root:root`、`0644` 写入 `/etc/samba/smb.conf` 与 `/etc/systemd/system/smb.service.d/50-dotm-config.conf`（`interfaces` 为空时也写入空 `[Service]` 以清理旧覆盖）；`interfaces` 非空时写入接口地址解析启动脚本 `/etc/samba/dotm-smbd-interfaces.sh`；按 `discovery` 选项分别写入 `nmb.service.d` 和 `wsdd.service.d` 的 drop-in。
- **服务与系统命令 / 动作**：
  - 始终启用 `smb.service`；包含 `:netbios` 时启用 `nmb.service`，否则禁用；包含 `:wsd` 时启用 `wsdd.service`，否则禁用；
  - 声明 `action "restart-smbd"`（`watch:` 覆盖 `smb.conf`、启动脚本及 `smb`/`nmb` drop-in，`on_install: :skip`），执行 `/usr/bin/testparm -s /etc/samba/smb.conf >/dev/null` 后 `systemctl try-restart smb.service [nmb.service]`；
  - 包含 `:wsd` 时声明 `action "restart-wsdd"`（`watch: wsdd drop-in`，`on_install: :skip`），执行 `/usr/bin/systemctl try-restart wsdd.service`。
- **校验动作**：`/etc/samba/smb.conf` 落盘前及 `restart-smbd` 执行前均调用 `/usr/bin/testparm -s`。

### 产出文件与目录

| 路径 | 类型与权限 | 生成条件 | 用途与内容来源 |
| --- | --- | --- | --- |
| `/etc/samba/smb.conf` | 文件，`root:root`，`0644` | 始终 | Samba 全局配置、共享定义及受控 `extra_config` |
| `/etc/samba/dotm-smbd-interfaces.sh` | 文件，`root:root`，`0644` | `interfaces` 非空 | 启动前通过 `ip -o address` 解析网卡地址并传入 `--option="interfaces=..."` 的包装脚本 |
| `/etc/systemd/system/smb.service.d/50-dotm-config.conf` | 文件，`root:root`，`0644` | 始终 | `interfaces` 非空时改写 `ExecStart` 调用包装脚本；为空时为空 `[Service]` |
| `/etc/systemd/system/nmb.service.d/50-dotm-config.conf` | 文件，`root:root`，`0644` | `discovery` 包含 `:netbios` | 同上，作用于 `/usr/bin/nmbd` |
| `/etc/systemd/system/wsdd.service.d/50-dotm-config.conf` | 文件，`root:root`，`0644` | `discovery` 包含 `:wsd` | 改写 `ExecStart` 传入 `--workgroup`、可选 `--hostname` 与 `--interface` |

运行时副作用：`systemd.enable` / `disable` 在 `/etc/systemd/system/` 下维护服务启用符号链接；Samba 服务运行期会自行在 `/var/lib/samba/`、`/var/log/samba/` 与 `/run/samba/` 维护状态与日志。首次覆盖已有受管文件时 dotm 会留存 `.bak` 备份。
