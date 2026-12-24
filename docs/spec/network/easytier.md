# `network/easytier` 内置模块

## 定位与作用域

`network/easytier` 声明 `scope :system`，每台主机合并为一个私有组网实例。需要主动连接还是接受连接，由对等地址与监听地址共同决定。主机入口可裁决 feature 提供的参数。[内置模块解析与合并](../declarations.md#builtin) · [Arch 软件包](https://archlinux.org/packages/extra/x86_64/easytier-core/)

~~~ruby
use_module "network/easytier",
  network_name: "office-mesh",
  network_key_secret: "@/secrets/easytier.office.age",
  ipv4: "10.144.144.10/24",
  listeners: "tcp://192.0.2.10:11010"
~~~

## 参数与逃生舱

<!-- #region params -->

| 参数 | 类型 | 默认值 | 说明 |
| --- | --- | --- | --- |
| `network_name:` | `String` | **必填** | 组网名称。接受 1–64 个 ASCII 字母、数字、点、下划线或连字符，首字符须为字母或数字。 |
| `network_key_secret:` | `String` | **必填** | 组网密钥的密文路径，支持相对 `.age` 路径或 `@/` 工作区路径。组网成员使用相同的密钥，由目标机解密为 TOML 的 `network_secret`。 |
| `interface:` | `String \| nil` | `nil` | 可选的虚拟 TUN 网卡名（1–15 个 ASCII 字母、数字、点、下划线或连字符，排除 `.`、`..` 和 `lo`），写入 `[flags]` 的 `dev_name`。设置后导出模块输出 `:interface`。 |
| `ipv4:` | `String \| nil` | `nil` | 虚拟网卡的静态 IPv4 地址，支持 `/1` 至 `/31`，省略前缀按 `/24`。设置后导出模块输出 `:ipv4` 与 `:subnet`。 |
| `dhcp:` | `Boolean` | 由 `ipv4:` 决定 | 省略静态地址时默认由 EasyTier 分配地址。显式传 `false` 时须提供静态地址。静态地址与 `true` 互斥。 |
| `peers:` | `String \| Array<String> \| nil` | `nil` | 初始对等节点，按首见顺序去重。可用 `nil` 清空继承值。 |
| `listeners:` | `String \| Array<String> \| nil` | `nil` | 模块配置的数据监听，去重后按地址字符串排序。可用 `nil` 清空继承值。 |
| `proxy_networks:` | `String \| Array<String> \| nil` | `nil` | 将本节点可访问的 IPv4 网段共享给组网成员。接受单个 CIDR 或非空数组，按集合去重排序。主机可替换继承的整组网段，传 `nil` 清空。 |
| `package:` | `String \| nil` | `"easytier-core"` | 接受官方包名 `"easytier-core"`。非 `nil` 时同时安装 `easytier-core` 与 `easytier-cli`。传 `nil` 跳过安装，由目标机提供兼容的 `/usr/bin/easytier-core`、`/usr/bin/easytier-cli` 和 `easytier.service`，并准备该单元所用的账号和组。自备单元的 `ExecStart` 应省略 `--rpc-portal` 和 `--rpc-portal-whitelist`，使模块注入的环境变量生效。验收基线为 Arch `easytier-core 2.6.4-9` 与对应的 `easytier-cli`。 |
| `extra_config:` | `String \| Array<String> \| nil` | `nil` | TOML `[flags]` 末尾的白名单项。支持空行、整行注释、布尔与十进制整数赋值。 |

### 对等节点和监听地址

- 至少提供一个对等节点或监听地址。接受 `tcp://主机:端口` 与 `udp://主机:端口`，端口范围为 1–65535。对等节点可用 DNS 名或 IP，监听地址须为字面 IP，IPv6 地址用方括号包裹。URL 须省略凭据、路径、查询和片段。
- TCP 15888–15899 保留给 EasyTier 的本机管理监听。EasyTier 2.6.4 在监听 `0.0.0.0` 时会尝试添加同端口的 IPv6 通配监听。需要限定物理接口时，请指定该接口的具体 IP，并检查两种地址族的防火墙规则。
- 私有组网启用加密及 EasyTier 私有模式，中继白名单限于当前组网，关闭出口节点功能。应用前确认所选地址和宿主防火墙策略允许预期的节点互访。

### 代理网段

- 在能访问目标网段的节点上设置 `proxy_networks:`。IPv4 CIDR 须填写网络地址及 `/1` 至 `/32` 的前缀，例如 `192.168.1.0/24` 或 `192.168.2.10/32`。
- 同层声明的相同集合可以合并，不同集合须由主机裁决。每个网段生成一条原生 `[[proxy_network]]` 配置，沿用 EasyTier 内置 NAT 和对等节点路由同步。
- 组网成员可经本节点访问声明的网段。应用前确认共享范围，避开对等节点已有的局域网、组网地址和管理路由。

### `extra_config:` 约束

允许 `mtu`（整数 1280–9000）、`latency_first`、`disable_tcp_hole_punching` 和 `disable_udp_hole_punching`（后三项为布尔值）。发起端检查键、行边界和 MTU 数值范围，目标端检查最终配置的类型。每个键只能出现一次，受管字段与其它 TOML 表均超出白名单。

<!-- #endregion params -->

## 受管资源与生效机制

### 受管资源

<!-- #region resources -->

| 资源 | 属主与权限 | 触发条件 | 说明 |
| --- | --- | --- | --- |
| 官方包 `easytier-core`、`easytier-cli` | — | `package:` 非 `nil` | 分别提供核心程序/服务账号与 CLI 管理工具；`easytier.service` 由 `easytier-core` 提供。 |
| `/etc/easytier/config.toml` | 继承目标机属性 | 始终声明 | 完整组网配置，关联选定的 `easytier-core` 包与 `easytier.service`，含目标端解密的密钥。 |
| `/etc/systemd/system/easytier.service.d/50-dotm-config.conf` | `root:root`，`0644` | 始终声明 | 仅设置 `ET_RPC_PORTAL=127.0.0.1:0` 与 `ET_RPC_PORTAL_WHITELIST=::1/128`，沿用软件包原生 `ExecStart` 与日志设置。 |
| `easytier.service` | Arch 包提供的 `easytier` 账号 | 始终声明 | 启用包单元开机自启并确保运行。通过 `try_restart_on:` 监听 `/etc/easytier/config.toml` 与 `/etc/systemd/system/easytier.service.d/50-dotm-config.conf` 的内容变更，自动执行 `systemctl try-restart`。 |

<!-- #endregion resources -->

### 校验与生效

<!-- #region validation -->

- 模块始终以 `:easytier_rpc` 保留 `15888..15899`，即使仅配置 `peers:` 也会检查整段。`listeners:` 中实际监听的 TCP、UDP 端口去重升序后以 `:easytier` 登记占用，`peers:` 的远端端口不计入。保留段及监听端口均按端口号参与整机冲突检查。
- **构建与解密**。Ruby 求值检查参数并生成确定性配置，保持 `reusable: true`。目标机用 age 解密密钥，检查 UTF-8、移除尾随 CR/LF，再以 TOML 基本字符串转义。空密钥会被拒绝。
- **落盘与启动**。目标端拒绝空的 `network_secret`，并运行 `easytier-core --check-config --config-file <路径>` 离线检查配置。落盘前校验失败时，当前配置和服务继续生效，本次跳过备份。软件包自带的 `easytier.service` 直接读取 `/etc/easytier/config.toml`。目标机尚未安装软件包时，预览列出待安装包和待确定属性。应用在安装后读取原生配置属性，校验并加密备份原配置后，发布新配置并启动服务。端口占用、TUN 可用性及节点连通性在实际启动和组网时确认。
- **管理边界**。EasyTier 2.6.4 与 2.7.2 始终创建进程级 TCP 管理监听。`rpc_portal` 与 `rpc_portal_whitelist` 仅由 CLI 参数或环境变量 `ET_RPC_PORTAL` 与 `ET_RPC_PORTAL_WHITELIST` 控制，TOML 中的同名键会被静默忽略。Arch 原生 `easytier.service` 未传入管理参数，因此模块通过 `/etc/systemd/system/easytier.service.d/50-dotm-config.conf` 仅注入 `Environment=ET_RPC_PORTAL=127.0.0.1:0` 和 `Environment=ET_RPC_PORTAL_WHITELIST=::1/128`，沿用原生 `ExecStart` 与日志行为。RPC 绑定到 IPv4 回环的 `15888..15899` 空闲端口，白名单仅含 IPv6 回环，因而拒绝客户端请求。用 systemd 服务状态、TUN 地址及节点连通性核验部署。
- **诊断**。敏感文件的预览和落盘前校验结果隐藏明文。运行时日志与诊断沿用软件包自带的 `easytier.service` 默认行为，可通过 systemd 查看服务状态与日志。
- Arch LiveCD 安装时调用原生配置检查，写入 drop-in 并持久化服务设置。重启动作记为跳过，服务开机加载配置与 drop-in。

<!-- #endregion validation -->

[落盘前校验](../target.md#writes) · [上游校验及启动实现](https://github.com/EasyTier/EasyTier/blob/v2.6.4/easytier/src/core.rs) · [上游配置结构](https://github.com/EasyTier/EasyTier/blob/v2.6.4/easytier/src/common/config.rs) · [上游管理端口](https://github.com/EasyTier/EasyTier/blob/v2.6.4/easytier/src/rpc_service/api.rs)

## 安全边界、备份与撤回

<!-- #region withdrawal -->

应用前检查已有 EasyTier 单元、启动参数、监听和路由。模块直接管理 Arch 包自带路径 `/etc/easytier/config.toml`。首次覆盖已有的 `config.toml` 时，dotm 按组网密钥条目的授权公钥加密备份，并在应用结果中报告实际路径。

1. **撤回单项**。从 `peers:` 或 `listeners:` 列表移除对应地址，或传 `nil` 清空其中一项。剩余配置仍须提供对等节点或监听。预览后应用，服务重启时会短暂中断组网。
   撤回代理网段时从 `proxy_networks:` 中移除该网段，或传 `nil` 清空整组。应用后在对等节点上检查代理路由已撤回。
2. **撤回模块**。保留独立管理连接，移除模块调用，显式声明 `systemd.disable "easytier.service", scope: :system` 并应用。服务停止后，从预览处理 `/etc/easytier/config.toml` 与 `/etc/systemd/system/easytier.service.d/50-dotm-config.conf` 两个删除候选。删除 drop-in 后，dotm 让 systemd 重载单元配置。
3. **恢复备份或原先配置**。需要恢复加密备份时，用 `dotm secret decrypt` 写入仅管理员可访问的临时路径，校验通过后按旧服务要求恢复 `/etc/easytier/config.toml` 与权限，再重新加载 systemd。
4. **实机核验**。应用或恢复后核对管理通道、`systemctl status easytier.service`、实际 TUN 地址和节点互通，再结束旧管理连接。

<!-- #endregion withdrawal -->

[敏感配置与备份](../secrets.md#secrets) · [删除候选](../target.md#withdrawal)
