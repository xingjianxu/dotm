# `network/smbd` 内置模块

## 定位与作用域

`network/smbd` 声明 `scope :system`，每台主机合并为一个系统级实例。模块在 Arch Linux 上配置独立 Samba 文件服务器，提供认证共享、访客共享和可选的 WSD、NetBIOS 名称发现。它接管完整的 `smb.conf`，以便统一校验全局设置和所有共享。[内置模块解析与合并](../declarations.md#builtin) · [Samba 配置手册](https://www.samba.org/samba/docs/current/man-html/smb.conf.5.html)

```ruby
use_module "network/smbd",
  discovery: :wsd,
  shares: {
    team: { path: "/srv/samba/team", groups: "staff", writable: true },
    public: { path: "/srv/samba/public", access: :guest }
  }
```

## 参数与逃生舱

<!-- #region params -->

| 参数 | 类型 | 默认值 | 说明 |
| --- | --- | --- | --- |
| `package:` | `String \| nil` | `"samba"` | 仅接受 `"samba"` 或 `nil`。启用 WSD 时一并安装官方 `wsdd`。传 `nil` 省略两项包声明，由目标机提供所用程序与系统单元。 |
| `listen_addresses:` | `String \| Array<String> \| nil` | `nil` | 单个固定 IPv4 或 IPv6 地址，或非空数组。使用原生 Samba 配置限制 SMB 监听，自动保留 IPv4、IPv6 回环。与 `discovery:` 互斥。传 `nil` 取消继承的固定地址。 |
| `server_name:` | `String \| nil` | `nil` | 默认由 Samba 和 WSD 各自在目标机读取系统主机名的首段，并按协议处理大小写和长度。显式值同时用于 Samba 和 WSD。传 `nil` 恢复默认。 |
| `workgroup:` | `String` | `"WORKGROUP"` | Samba 与 WSD 共用的工作组名。 |
| `discovery:` | `:wsd \| :netbios \| Array<Symbol> \| nil` | `nil` | `:wsd` 用于 Windows 网络邻居，`:netbios` 启用 NetBIOS 名称发现。用非空数组同时开启两种，默认关闭发现。 |
| `shares:` | `Hash` | `{}` | **`by_key`**，按共享名称合并。同名覆盖替换整个共享，传同键 `nil` 撤回继承的共享。 |
| `extra_config:` | `String \| Array<String> \| nil` | `nil` | 追加在主配置末尾的全局段。只接受 `server string`、`log level`、`max log size` 及注释和空行。 |

### 监听、接口和名称

- 默认监听目标机所有网卡。需要按网卡或网段限制访问范围时，通过防火墙（如内置 `network/nftables` 模块）控制入站规则。多网卡主机启用发现服务时，`nmbd` 与 `wsdd` 仍会向其他网卡发送广播或组播通告；如需限制对外通告，可在 `output` 链按出口网卡限制 UDP `3702`、`137`、`138`。
- 固定地址接受字面单播地址，并对等价写法去重。拒绝主机名、网段、通配地址、组播、IPv4 广播、IPv4 映射 IPv6 及需指定接口作用域的 IPv6 链路本地地址。Samba 从内核获取已配置的地址；地址尚未配置时只监听仍可匹配的地址。生成的 IPv4 监听项使用主机掩码 `/32`，避免数字同名接口被解释为网卡名。
- 固定地址用于 SMB 文件服务，与 `discovery:` 互斥。Samba 的 NetBIOS 发现会打开通配 UDP 套接字，wsdd 可以把同一个 IPv4 字面量解释为地址或网卡名；这些行为超出固定地址模式的监听范围。
- 显式的 `server_name:` 和 `workgroup:` 长度为 1–15 字符，仅由 ASCII 字母、数字和连字符组成，首尾必须是字母或数字。两项显式名称忽略大小写后须不同。系统主机名超过 NetBIOS 的名称长度时，可以显式指定较短的 `server_name:`。
- 模块始终管理 TCP 445 的文件服务监听。NetBIOS 发现要求至少一个非回环的 IPv4 接口，使用 UDP 137、138，并增加 TCP 139 的文件服务监听。nmbd 可在 UDP 通配地址接收广播，并按允许的接口网段筛选来源。启用 NetBIOS 而没有可用的非回环 IPv4 地址时，目标端会报告 `nmb.service` 启动失败。WSD 使用 UDP 3702 和 TCP 5357。防火墙访问范围由主机另行配置。

### `shares:` 共享属性

| 参数 | 类型 | 默认值 | 说明 |
| --- | --- | --- | --- |
| `path:` | `String` | **必填** | 目标机上已有目录的绝对字面路径。允许内部单个空格。Samba 会折叠连续 ASCII 空格，模块拒绝这类路径，也拒绝控制字符、首尾空白、反斜杠、`..` 路径分量和 Samba 的 `%` 变量替换。 |
| `access:` | `:authenticated \| :guest` | `:authenticated` | 选择账号认证或访问权限固定为 `nobody` 的访客共享。 |
| `users:` | `String \| Array<String>` | 省略 | 允许访问的 Unix 用户，接受单值或非空数组。 |
| `groups:` | `String \| Array<String>` | 省略 | 允许访问的 Unix 组，接受单值或非空数组。 |
| `writable:` | `Boolean` | `false` | 为 `true` 时允许按 Unix 目录权限与 ACL 写入。 |
| `browseable:` | `Boolean` | `true` | 控制共享是否出现在服务器的共享列表中。 |

- 共享名允许 ASCII 字母、数字、下划线和连字符。大小写或 String/Symbol 变体冲突均报错，保留节名 `global`、`homes` 和 `printers` 禁用。跨层覆盖或撤回时沿用原声明键的类型和拼写。
- 认证共享至少声明一组有效的 `users:` 或 `groups:`，两者同时提供时取并集。管理员用 `smbpasswd -a <用户>` 为已有 Unix 用户录入 Samba 凭据。访客共享须省略 `users:` 和 `groups:`，显式传 `nil` 也会报错。
- 所有共享均应用目标目录现有的 Unix 权限与 ACL。管理员负责目录、账号和凭据的生命周期。

### `extra_config:` 约束

字符串可含换行，数组每项为单行。发起端校验行格式和允许的键，拒绝续行、额外配置节以及按大小写和内嵌空白归一化后重复的键。`log level` 限定为 0 至 10 的十进制级别。通过发起端检查的值随整份配置进入目标端校验。凭据使用目标机的 Samba 账号管理。

<!-- #endregion params -->

## 受管资源与生效机制

### 受管资源

<!-- #region resources -->

| 资源 | 属主与权限 | 触发条件 | 说明 |
| --- | --- | --- | --- |
| Arch 官方包 `samba`、`wsdd` | — | `package:` 非 `nil`，`wsdd` 还须启用 WSD | 提供 `smbd`、`nmbd`、`testparm`、`wsdd` 及所需的 systemd 单元。 |
| `/etc/samba/smb.conf` | 继承目标机属性 | 始终声明 | 原生主配置，关联选定的 `samba` 包与 `smb.service`。启用 NetBIOS 时同时关联 `nmb.service`。Arch 包未附带此文件。 |
| `/etc/conf.d/wsdd` | 继承目标机属性 | 启用 WSD | 原生配置，关联官方 `wsdd` 包与 `wsdd.service`，设置 `WSDD_PARAMS="--workgroup <workgroup>[ --hostname <server_name>]"`。 |
| `smb.service`、`nmb.service`、`wsdd.service` | — | 按模块和发现方式声明 | 直接沿用软件包原生单元（不生成 systemd drop-in），持续启用并运行文件服务，按发现配置启停相应单元；通过 `try_restart_on:` 分别监听 `/etc/samba/smb.conf`（`smb.service` 与启用时的 `nmb.service`）及 `/etc/conf.d/wsdd`（`wsdd.service`）的内容变更，自动执行 `systemctl try-restart`。 |

<!-- #endregion resources -->

### 校验与生效

<!-- #region validation -->

- 模块始终登记固定端口 `:smb`（`445`）。启用 `:netbios` 发现时额外登记 `:smb_netbios`（`137, 138, 139`），启用 `:wsd` 时登记 `:smb_wsd`（`3702, 5357`）。生效的固定端口自动参与整机冲突检查，同名覆写只接受相同端口集合。
- **发起端**在 Ruby 求值中检查参数和转义边界，稳定渲染 `/etc/samba/smb.conf` 与可选的 `/etc/conf.d/wsdd`，构建保持 `reusable: true`。运行时的默认主机名由目标机决定。
- **缺少现成配置时的文件属性**。首次接管时，若没有可继承的普通文件，按 `smb.service` 的有效身份推导。启用 NetBIOS 时，`smb.service` 与 `nmb.service` 必须推导出相同的属性。身份无法确定或推导结果不一致时，须对该路径显式声明所缺属性。
- **目标端落盘前校验**对 `/etc/samba/smb.conf` 执行 `/usr/bin/testparm -s %s`。失败时保留原文件且跳过此次备份。通过校验后再按需备份和原子发布配置。固定地址是否已配置需在目标机用 `ip address` 和 `ss -ltn` 核对。
- **服务行为**固定独立服务器角色、最低 SMB2，关闭打印和动态共享，拒绝 `root` 连接。纯认证配置要求 SMB 签名。存在访客共享时允许访客协商，将未知账号映射为访客，已知账号的错误密码仍拒绝。启用 WSD 时直接沿用 Arch 官方 `wsdd.service`（`EnvironmentFile=-/etc/conf.d/wsdd` 与 `ExecStart=/usr/bin/wsdd --shortlog --chroot=/run/wsdd $WSDD_PARAMS`），不生成 systemd drop-in。
- **重新加载服务**通过 `systemd.enable(..., try_restart_on:)` 实现：`/etc/samba/smb.conf` 内容变化后对 `smb.service`（及启用时的 `nmb.service`）执行 `systemctl try-restart`，`/etc/conf.d/wsdd` 内容变化后对 `wsdd.service` 执行 `systemctl try-restart`（重启会中断对应的已有客户连接）。不再声明额外的 `action`。关闭 WSD 或 NetBIOS 时会停用相应单元。
- **凭据和诊断**由目标机的 Samba 账号库持有密码。模块生成普通文本配置，校验失败时可返回诊断和配置片段。共享路径、说明与逃生舱参数仅填写可公开给 dotm 操作者的信息。
- Arch LiveCD 安装时用 `testparm` 校验暂存配置并持久化所选服务。Samba 与 `wsdd` 的 `try_restart_on:` 触发记为跳过，启用的服务开机读取配置。

<!-- #endregion validation -->

[落盘前校验](../target.md#writes) · [systemd 与变更动作](../system-resources.md#systemd)

## 安全边界、备份与撤回

<!-- #region withdrawal -->

首次替换未受管普通文件的内容时，校验通过后在同目录保留原位备份，例如 `/etc/samba/smb.conf.bak` 以及首次接管 Arch `wsdd` 包自带配置时生成的 `/etc/conf.d/wsdd.bak`。同名备份被占用时追加编号。接管前检查原配置的 `include`、配置路径覆盖、已有 `/etc/conf.d/wsdd` 以及历史手动或旧版留下的 systemd drop-in（若旧版曾写入 `/etc/systemd/system/wsdd.service.d/50-dotm-config.conf`，升级到本版本后可在预览中按删除候选清理）。带凭据的旧文件应由管理员先安全迁移凭据，将留给 dotm 比较和备份的配置清理为普通文本。

1. **撤回单项**。将继承的共享设为同键 `nil`，或删除它的最后一条定义，再应用。共享从 `smb.conf` 移除，目录和数据仍由管理员保管。通过 `listen_addresses: nil` 撤回固定地址后会恢复全网卡监听，可按需通过防火墙限制访问范围。关闭 `:wsd` 后可按预览处理 `/etc/conf.d/wsdd` 的删除候选或恢复备份。
2. **撤回整套配置**。先显式禁用并停止 `smb.service` 与已安装的发现服务，再移除模块调用，预览并处理 `/etc/samba/smb.conf` 与 `/etc/conf.d/wsdd` 的删除候选。软件包与账号可继续保留。
3. **恢复接管前设置**。按应用报告找到实际备份路径，将 `/etc/samba/smb.conf` 及需要保留的 `/etc/conf.d/wsdd` 恢复到原路径（若曾依赖旧 drop-in 则一并恢复）。恢复原属主、属组与权限，用 `sudo testparm -s /etc/samba/smb.conf` 核对配置，再启动原先使用的服务。
4. **核验服务**。接管和恢复期间保留可用的 SSH 或控制台管理路径。应用后从客户端验证已授权账号、读写和发现范围，再结束旧会话。

<!-- #endregion withdrawal -->

[Arch Samba 文件清单](https://archlinux.org/packages/extra/x86_64/samba/files/) · [Arch wsdd 文件清单](https://archlinux.org/packages/extra/any/wsdd/files/) · [首次覆盖备份与删除候选](../target.md#backups)
