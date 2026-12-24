# `network/networkmanager` 内置模块

## 定位与作用域

`scope :system`，每台 Arch 主机一个实例。以原生 keyfile 管理有线、Wi-Fi、Bond、VLAN 和网桥连接，通过 NetworkManager 配置双栈地址、DNS 与路由。多个 feature 可以分别声明连接，主机按名称裁决。模块复用发行版服务。连接可沿用现有解析器，也可为整台主机声明静态 nameserver。

~~~ruby
use_module "network/networkmanager", connections: {
  uplink: { type: :ethernet, interface: "enp1s0" }
}
~~~

[内置配置单元设计与实现原则](../builtin.md) · [NetworkManager keyfile 手册](https://networkmanager.dev/docs/api/latest/nm-settings-keyfile.html) · [nmcli 手册](https://networkmanager.dev/docs/api/latest/nmcli.html) · [NetworkManager 全局配置手册](https://networkmanager.dev/docs/api/latest/NetworkManager.conf.html) · [Issue #273](https://github.com/xingjianxu/dotm/issues/273) · [Issue #201](https://github.com/xingjianxu/dotm/issues/201)

## 参数与逃生舱

<!-- #region params -->

| 参数 | 类型 | 默认值 | 说明 |
| --- | --- | --- | --- |
| `package:` | String / nil | `"networkmanager"` | Arch 官方包。传 `nil` 跳过安装，目标机须已有兼容的 `/usr/bin/nmcli` 和 `NetworkManager.service`。静态 DNS 另需 `/usr/bin/NetworkManager`。 |
| `connections:` | Hash | `{}` | **`by_key`** 按逻辑名称合并连接。同键整体替换，不合并连接内部属性。 |
| `static_nameservers:` | String / `Array<String>` / nil | `nil` | 主机解析器使用的 1–3 个不同的 IPv4 或 IPv6 地址。按声明顺序去重并接管 `/etc/resolv.conf`。 |
| `extra_config:` | String / `Array<String>` / nil | `nil` | 为所有连接提供受控的 `[connection]` 扩展键。 |

连接名决定 NetworkManager 显示的 ID、稳定 UUID 和文件名。名称以 ASCII 字母或数字开头，长度为 1–64，可包含 ASCII 字母、数字、点、下划线和连字符。主机可用同键 `nil` 取消继承的连接。合并按原键的类型和拼写处理，禁止同名的 String/Symbol 或大小写变体共存。模块同时导出非敏感的已配置物理/逻辑接口名排序列表 `:interfaces`。

### 主机解析器

`static_nameservers:` 配置 glibc 主机解析器。可以混用两种地址族，不能带网段前缀、端口或接口作用域。声明中的等价地址规范化后合并，最多保留 3 个不同的地址。配置启用时，NetworkManager 停止接管解析文件，也停止将连接 DNS 推送给 systemd-resolved。使用的 nameserver 应由管理员确认可达。主机可传 `nil` 取消继承的设置，再按下文完成撤回。

并用 PPPoE 时，让对端 DNS 写入专用文件供局部服务使用。若 `/etc/nsswitch.conf` 使用 systemd-resolved 的 `resolve`，按下文迁移并验证 NSS 实际查询路径。

### 连接

| 参数 | 类型 | 默认值 | 说明 |
| --- | --- | --- | --- |
| `type:` | Symbol | **必填** | `:ethernet`、`:wifi`、`:bond`、`:vlan` 或 `:bridge`。 |
| `interface:` | String | Wi-Fi 可省略，其余必填 | Linux 接口名。含 1–15 个 ASCII 字母、数字、点、下划线或连字符，排除 `.`、`..` 和 `lo`。Wi-Fi 省略时可连接到兼容的无线设备。 |
| `autoconnect:` | Boolean | `true` | NetworkManager 可在启动后或设备空闲时独立启动此连接。控制器和上层依赖的行为见下文。 |
| `autoconnect_priority:` | Integer | `0` | 范围 `-999..999`。同一设备有多个候选时，较高的值优先。 |
| `activate:` | Boolean | `false` | 应用时在此连接或其依赖配置变化后主动激活。 |
| `ipv4:`、`ipv6:` | Hash | 见说明 | 双栈按地址族独立设置。连接默认使用自动地址，为 VLAN 提供承载的连接默认关闭两种地址族。控制器端口须省略这两个参数。 |
| `extra_config:` | String / `Array<String>` / nil | `nil` | 覆盖同名模块级扩展键，或为当前连接增加扩展键。 |

同一接口可声明多个 Wi-Fi 候选，其他类型的接口须唯一。绑定同一接口的 Wi-Fi 候选中，最多一个可启用 `activate:`。未指定接口且启用 `activate:` 的 Wi-Fi 连接须是主机唯一主动激活的 Wi-Fi 连接。

### Wi-Fi

| 参数 | 类型 | 默认值 | 说明 |
| --- | --- | --- | --- |
| `ssid:` | String | **必填** | `[:wifi]` 1–32 字节的 UTF-8 SSID，禁止控制字符。 |
| `security:` | Symbol | `:wpa_psk` | `[:wifi]` 个人 WPA-PSK，使用 RSN 协议。开放网络须显式声明 `:open`。 |
| `psk_secret:` | String | WPA-PSK 必填 | `[:wifi]` Wi-Fi 口令的密文路径，支持相对 `.age` 路径或 `@/` 工作区路径。开放网络须省略此项。 |
| `hidden:` | Boolean | `false` | `[:wifi]` 主动扫描隐藏 SSID。 |

Wi-Fi 口令通过 `psk_secret:` 引用。普通构建和安装脚本生成使用同一条解析后的密文路径。目标端移除敏感项尾随的 CR/LF 后，接受 8–63 字节的可打印 ASCII 口令或 64 字节十六进制密钥。企业级 802.1X、热点和 VPN 由调用方使用其他配置管理。

### Bond、VLAN 与网桥

| 参数 | 类型 | 默认值 | 说明 |
| --- | --- | --- | --- |
| `ports:` | String / Symbol / Array | Bond 必填，网桥可省略 | `[:bond]`、`[:bridge]` 受管端口的逻辑名称。可传一个名称或非空列表。 |
| `mode:` | Symbol | `:active_backup` | `[:bond]` 主备模式或 `:lacp`（802.3ad）。使用 100 ms MII 链路监测。 |
| `parent:` | String / Symbol | **必填** | `[:vlan]` 承载 VLAN 的受管连接名称。 |
| `vlan_id:` | Integer | **必填** | `[:vlan]` 802.1Q 标签，范围 `1..4094`。 |
| `stp:` | Boolean | `true` | `[:bridge]` 启用生成树协议。 |

Bond 接受以太网端口。网桥接受以太网、Bond 和 VLAN 端口。VLAN 可以使用以太网、Bond 或网桥作为父连接。同一父连接下的 VLAN ID 须唯一。父连接不可同时成为控制器端口。引用须使用已声明的连接名称及原拼写，每个端口只可归一个控制器，拓扑不可包含循环。其他类型使用专属参数会报错，显式传入 `nil` 也一样。

声明了端口的控制器使用 `autoconnect-ports=1`。控制器启动时会拉起所声明的端口，端口的 `autoconnect: false` 只关闭它独立自动连接的能力。激活上层连接也可带起依赖。分步迁移时，须一起检查成员、控制器及上层连接的 `autoconnect:` 和 `activate:`。

### 单个地址族的配置

在 `ipv4:` 和 `ipv6:` 内设置当前地址族的参数，例如 `ipv6: { method: :disabled }`。

| 参数 | 类型 | 默认值 | 说明 |
| --- | --- | --- | --- |
| `method:` | Symbol | 普通连接 `:auto`，VLAN 父连接 `:disabled` | `:auto` 使用 DHCPv4 或 IPv6 路由通告及 DHCPv6。可选 `:manual` 或 `:disabled`。禁用时只声明 `method:`。 |
| `addresses:` | String / `Array<String>` | 静态配置必填 | 单个或非空列表。每项为同族 IP 地址和前缀长度，例如 `"2001:db8:10::20/64"`。 |
| `gateway:` | String | 省略 | 同族默认网关，用于静态配置。与 `never_default: true` 互斥。 |
| `dns:` | String / `Array<String>` | 省略 | 一个或多个同族 DNS 服务器地址。 |
| `ignore_auto_dns:` | Boolean | `false` | 自动地址配置时忽略上游下发的 DNS。 |
| `route_metric:` | Integer | 省略 | 当前族路由的默认优先级。未配置时由 NetworkManager 选择。 |
| `never_default:` | Boolean | `false` | 当前族不使用此连接作为默认路由。 |
| `routes:` | Hash / `Array<Hash>` | 省略 | 一条或多条普通静态路由，每条接受 `to:`、`via:`、`metric:`。 |
| `to:` | String | 路由必填 | 目的网络 CIDR，主机位必须为零。 |
| `via:` | String | 省略 | 同族下一跳。省略时为直连路由。 |
| `metric:` | Integer | 省略 | 此条路由的优先级。 |

地址的前缀长度为 IPv4 的 1–32 或 IPv6 的 1–128。路由目的前缀可使用 0，此时须省略 `gateway:` 且不能设置 `never_default: true`。显式路由优先级为 `0..4294967295`，值越低优先级越高。Linux 会把 IPv6 优先级 0 当作 1024。策略路由和多路由表由调用方使用其他配置管理。

### 扩展键

`extra_config:` 接受空行、`#` 注释和 `key=value` 行。允许 `metered=0`（自动）、`metered=1`（按流量计费）、`metered=2`（不按流量计费）和整数 `autoconnect-retries=-1..2147483647`（`-1` 采用全局默认，`0` 无限重试）。空行和注释会略过。同一层重复设置一个键会报错，连接级值覆盖模块级同键。扩展键合并后加在生成文件的 `[connection]` 段末尾。连接身份、拓扑、地址、安全设置和额外配置段由结构化接口管理。

<!-- #endregion params -->

## 受管资源与生效机制

### 受管资源

<!-- #region resources -->

| 资源 | 属主与权限 | 触发条件 | 说明 |
| --- | --- | --- | --- |
| `networkmanager` 软件包 | pacman 管理 | `package: "networkmanager"` | 提供守护进程、`nmcli` 和原生服务。 |
| `/etc/NetworkManager/system-connections/50-dotm-<name>.nmconnection` | root:root，0600 | 每个有效连接 | 系统级原生 keyfile，连接标识由逻辑名称确定。 |
| `/etc/NetworkManager/conf.d/50-dotm-static-dns.conf` | root:root，0644 | 设置 `static_nameservers:` | 停止 NetworkManager 对主机解析器和 systemd-resolved 的 DNS 管理。 |
| `/etc/resolv.conf` | root:root，0644 | 设置 `static_nameservers:` | 系统 nameserver 列表。接管时可用属性明确的普通文件替换运行时符号链接。 |
| `NetworkManager.service` | Arch 软件包管理 | 引用模块 | 设置开机启动并确保运行。 |

<!-- #endregion resources -->

### 校验与生效

<!-- #region validation -->

- 构建期核对参数结构、地址族、CIDR、引用和端口归属，按固定顺序生成稳定的文件内容与 UUID。发起端无需安装 NetworkManager，正常构建可复用缓存。
- 应用写入前，用 `nmcli --offline connection modify` 从标准输入读取暂存文件。错误保留原文件，不产生本轮备份。WPA-PSK 在目标端解密、校验和转义。离线校验输出被丢弃，动作诊断隐藏凭据。
- 使用发行版的 `NetworkManager.service`。dotm 预检检测 `systemd-networkd.service`、`dhcpcd.service`、`connman.service` 和 `netctl.service`。对配置中具名接口，还检查相应的 `dhcpcd@`、`netctl-auto@` 和 `netctl-ifplugd@` 服务实例。已有冲突时拒绝应用，管理员须先完成迁移。自定义单元、未列入检查的实例或手工运行的进程需要另行核对。
- 连接文件变动后，dotm 合并执行一次 `nmcli connection reload`。重读仍在管理的连接文件时，dotm 不主动重连，NetworkManager 仍可为闲置设备选择自动连接。更新当前连接的地址和路由需要另行激活。仅修正权限或归属不会触发重读或激活动作。若 NetworkManager 曾因权限忽略该文件，修复后运行 `sudo nmcli connection reload`，再按需激活。
- `activate: true` 允许 dotm 在本连接或依赖变化后按拓扑顺序使用 UUID 激活。受影响的 VLAN 父连接也可先行重新激活。首次启用此参数会触发动作，未发生变更的重复应用不会重新连接。失败按 dotm 动作状态重试。主动激活可能切换地址或路由，模块不提供自动回滚。
- 静态 DNS 片段写入前，用 `NetworkManager --print-config` 单独读取暂存文件并核对两个 DNS 设置。普通应用在相关内容变更后检查磁盘上的合并配置，执行 `nmcli general reload conf`，核对 NetworkManager 已切换至 `none` 模式且 `/etc/resolv.conf` 内容符合声明。旧进程在接管期间改写文件会使动作失败。确认写入来源后重新预览并应用。
- Arch LiveCD 安装时分别检查暂存连接文件和静态 DNS 片段。连接文件依旧隐藏含凭据诊断。连接和静态 DNS 重载以及所有 `activate:` 动作均记为跳过。目标启动后的自动连接由 `autoconnect:` 控制。

<!-- #endregion validation -->

## 安全边界、备份与撤回

<!-- #region withdrawal -->

首次覆盖同路径原件时，dotm 将备份保存为 `.50-dotm-<name>.nmconnection.bak`，名称冲突时顺延编号。NetworkManager 跳过目录中的点文件，以免把备份加载成连接。dotm 在预览和应用结果中隐藏旧文件内容。敏感文件使用工作区公钥加密备份，普通隐藏备份以受限权限保存原始字节。若旧文件含凭据且会产生普通备份，请先单独保存加密副本并迁移旧文件。用 `nmcli -f NAME,UUID,DEVICE,FILENAME connection show` 核对现有连接，记录原有的网络管理器和服务状态。

1. 单项撤回时将原键设为 `nil`，移除其他连接中对它的引用，预览并处理删除候选。确认删除后 dotm 重读连接。若直接删除连接声明而省略 `nil`，确认删除后应自行执行 `sudo nmcli connection reload`。撤回当前正在使用的配置可能影响连通性。
2. 整模块撤回时移除模块调用，预览并处理删除候选。NetworkManager 仍运行时，手动执行 `sudo nmcli connection reload`。已安装软件及服务状态由管理员按迁移方案另行处理。
3. 恢复接管前的配置时，根据应用记录定位隐藏备份。对密文备份使用 `dotm secret decrypt <备份> -o <新文件>`，在仅 root 可访问的目录操作。核对恢复文件的内容、原路径、`root:root` 归属和 `0600` 权限，再移回原处。按原网络管理方案恢复服务状态和连接，必要时从控制台手动激活。
4. 首次接管、设置 `activate: true` 或撤回管理网络前保留独立控制台及现有会话。应用后用 `nmcli connection show --active`、`ip address`、`ip route` 和 `ip -6 route` 核对状态，从管理端建立新的 SSH 连接确认可达，再退出原会话。

接管静态 DNS 时，按以下顺序迁移和验证。

1. 接管前记录 `/etc/resolv.conf` 的原状态。普通文件按预览所示备份。现有符号链接会被普通文件替换，提前用 `readlink /etc/resolv.conf` 记录链接的原始目标，目标文件保留。检查 NetworkManager 主配置和后续片段中覆盖 `dns` 或 `systemd-resolved` 的设置，并停止 PPP 对端钩子、独立 DHCP 客户端等其他 DNS 管理器对该路径的写入。
2. 记录 systemd-resolved 的启用、运行状态以及 NSS 的 `hosts` 顺序。迁移到直接读取 `/etc/resolv.conf` 时，单独处理该服务及 NSS 设置，保证 `dns` 可接管原先的 `resolve` 查询。应用后用 `getent hosts <测试域名>` 验证系统解析，从独立管理链路确认连接可用。
3. 撤回时移除 `static_nameservers:` 或设为 `nil`，预览 DNS 片段和解析文件的删除候选。按原方案处理两个路径，再运行 `sudo nmcli general reload conf`。恢复原普通文件或重建原符号链接，按记录恢复原 DNS 服务及 NSS 顺序。由 NetworkManager 重新写入动态配置时，再运行 `sudo nmcli general reload dns-rc`。重新验证解析和 SSH 管理连接。

<!-- #endregion withdrawal -->

[目标端备份规则](../target.md#backups) · [age 敏感配置与密钥](../secrets.md#secrets)
