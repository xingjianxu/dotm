# `network/pppoe` 内置模块

## 定位与作用域

`scope :system`。每台 Arch 主机的有效声明合并为一个实例，管理一条 PPPoE 宽带线路。模块复用 Arch `ppp` 包的 PPPoE 插件和 systemd 模板服务，使用独立的拨号配置。支持 IPv4、IPv6 和为一个已有 LAN 接口分配委派前缀。

~~~ruby
use_module "network/pppoe",
  interface: "enp1s0",
  username: "example@isp",
  password_secret: "broadband.password"
~~~

[内置配置单元设计与实现原则](../builtin.md) · [Arch ppp 软件包](https://archlinux.org/packages/core/x86_64/ppp/) · [pppd 手册](https://man.archlinux.org/man/pppd.8.en) · [dhcpcd.conf 手册](https://man.archlinux.org/man/dhcpcd.conf.5.en) · [Issue #260](https://github.com/xingjianxu/dotm/issues/260)

## 参数与逃生舱

<!-- #region params -->

| 参数 | 类型 | 默认值 | 说明 |
| --- | --- | --- | --- |
| `package:` | String / nil | `"ppp"` | Arch 官方包。传 `nil` 跳过整组包声明，目标机须已有兼容的 `pppd`、插件、原生 systemd 服务和校验工具。启用 IPv6 时还需 `dhcpcd`。 |
| `interface:` | String | **必填** | 承载 PPPoE 的已有以太网或 VLAN 接口，如 `"enp1s0"` 或 `"enp1s0.35"`。 |
| `ifname:` | String | `"ppp0"` | PPP 虚拟接口名，不可与承载接口或已有接口重名。 |
| `username:` | String / nil | 与 `username_secret:` 二选一 | 运营商提供的账号，写入 `user` 指令。 |
| `username_secret:` | String / nil | 与 `username:` 二选一 | 账号的 age 敏感项名称。 |
| `password_secret:` | String | **必填** | 密码的 age 敏感项名称，写入 `password` 指令。 |
| `enabled:` | Boolean | `true` | 开机自动拨号并在普通应用时确保服务运行。设为 `false` 后停止服务并关闭自启，保留配置供手动启动。 |
| `restart_on_change:` | Boolean | `false` | 拨号配置变化时主动重拨。默认由服务下次启动时读取配置。 |
| `mtu:` / `mru:` | Integer | `1492` | PPP 发包上限和接收协商上限，范围 `128..1500`。启用 IPv6 时须至少为 1280。使用 1500 还需承载链路及运营商支持。 |
| `auth:` | Symbol | `:auto` | 由接入端协商，或显式选用 `:pap`、`:chap`、`:mschap`、`:mschap_v2`。此处控制本机向接入端认证的协议。 |
| `persist:` | Boolean | `true` | 连接失败或断开后由 pppd 重拨。 |
| `holdoff:` | Integer | `10` | pppd 重拨等待时间，单位为秒。 |
| `maxfail:` | Integer | `0` | pppd 连续拨号失败退出的阈值，`0` 表示不限次数。 |
| `lcp_echo_interval:` | Integer | `30` | LCP Echo 探测间隔，单位为秒。 |
| `lcp_echo_failure:` | Integer | `4` | 连续未收到响应后判定掉线的次数。 |
| `lcp_echo_adaptive:` | Boolean | `true` | 已收到对端流量时减少 LCP Echo 探测。 |
| `service_name:` | String / nil | `nil` | 按运营商要求填写 PPPoE 服务名。省略时允许通配服务。 |
| `ac_name:` | String / nil | `nil` | 按运营商要求指定接入集中器名称。 |
| `padi_timeout:` | Integer | `5` | PPPoE 发现的初始超时，范围 `1..60` 秒。 |
| `padi_attempts:` | Integer | `3` | PPPoE 发现的尝试次数，范围 `1..5`。 |
| `default_route:` | Boolean | `true` | 拨号后申请 IPv4 默认路由。 |
| `route_metric:` | Integer | `600` | PPP 默认路由的优先级，值越小越优先。已有路由保留，默认不抢占同优先级路由。仅在 `default_route: true` 时生效。 |
| `use_peer_dns:` | Boolean | `false` | 向 IPv4 对端请求 DNS 并交给 Arch 的 PPP 脚本处理。按目标机解析器配置，脚本可能调用 `resolvconf` 或改写 `/etc/resolv.conf`。 |
| `ipv6:` | Boolean | `true` | 启用 IPv6CP 和链路的 IPv6 地址获取。设为 `false` 后停止专用 IPv6 客户端，pppd 下次启动时关闭 IPv6CP。 |
| `prefix_delegation:` | Hash / nil | `nil` | 声明后请求 DHCPv6-PD，并给一个 LAN 接口分配 `/64`。要求 `ipv6: true`。 |
| `extra_config:` | String / `Array<String>` / nil | `nil` | 采用普通参数覆盖规则。单行或多行文本按声明顺序追加到拨号配置末尾，具体范围见下文。 |

账号和密码使用 UTF-8，长度为 1–255 字节，禁止控制字符。敏感项在目标端去除尾随 CR/LF 后检查并转义。密码和按敏感项录入的账号在工作区保存为密文，声明引用条目名称。`holdoff:`、`maxfail:`、两项 LCP 探测整数和 `route_metric:` 的范围均为 `0..2147483647`。非零的 `lcp_echo_failure:` 要求正的探测间隔。将两项均设为 0 可关闭探测。正间隔配合 `lcp_echo_failure: 0` 时仍会探测，无响应不会触发断线。

接口名为 1–15 个 ASCII 字节，仅含字母、数字、点、下划线或连字符，排除 `.`、`..` 和 `lo`。服务名和接入集中器名均为 1–255 字节且没有控制字符的 UTF-8 文本，由模块转义为字面值。设备类型、接口管理归属及实际协商报文长度需在目标机核对。

`:auto` 使用 pppd 原生协商。显式指定协议时只允许所选协议，仍按 PPPoE 客户端方式向对端认证。非 ASCII 账号或密码能否通过认证取决于运营商接入端和所用协议，请在实际线路上核验。

### DHCPv6-PD

| 参数 | 类型 | 默认值 | 说明 |
| --- | --- | --- | --- |
| `interface:` | String | **必填** | 已存在的 LAN 网卡或网桥。须与承载接口和 PPP 接口不同，并启用 IPv6。 |
| `prefix_length:` | Integer / nil | `nil` | 可选的委派长度提示，范围 `8..64`。运营商可以分配其他长度。 |
| `subnet_id:` | Integer | `0` | 从委派前缀中选择的 `/64` 序号，范围 `0..4294967295`，须能放入请求长度及实际委派长度留下的位数。若实际委派 `/64`，序号只能为 0。 |

`prefix_delegation:` 按普通参数规则整项覆盖。主机可以用 `prefix_delegation: nil` 取消继承的委派配置。网关使用选中 `/64` 中后缀为 `::1` 的地址。LAN 的 RA 由现有 RA 服务发送。使用 dnsmasq 时，为该接口声明 `ipv6: { prefix: :interface, mode: :ra_only }`，使终端按获得的前缀进行 SLAAC。管理员另行配置 IPv6 转发和防火墙。

### 扩展指令

每个有效行接受单条指令。可写空行、`#` 注释、`noipdefault`、`noccp`、`novj`、`nopcomp` 和 `noaccomp`。对 `lcp`、`ipcp` 和 `ipv6cp`，可用 `-restart`、`-max-configure`、`-max-terminate` 和 `-max-failure` 后缀设置协商时限或次数，值为 `1..2147483647` 的十进制整数，单位与语义沿用 pppd。`ipv6cp-` 指令要求启用 IPv6。可用 `extra_config: ["lcp-restart 3", "ipcp-max-configure 20", "noipdefault", "noccp"]` 调整协商行为。接口、凭据、路由、IPv6 客户端及服务生命周期使用上表的参数。模块拒绝重复指令、续行，以及加载插件、读取其他配置、执行脚本或输出敏感调试信息的指令。

<!-- #endregion params -->

## 受管资源与生效机制

### 受管资源

<!-- #region resources -->

| 资源 | 属主与权限 | 触发条件 | 说明 |
| --- | --- | --- | --- |
| `ppp`、`iproute2`、`util-linux` 软件包 | pacman 管理 | `package: "ppp"` | 提供 pppd、PPPoE 插件、原生服务和隔离校验所需工具。启用 IPv6 时同时安装 `dhcpcd`。 |
| `/etc/ppp/peers/dotm_pppoe` | `root:root 0600` | 引用模块 | 独立拨号配置，包含目标端解密后的凭据。 |
| `ppp@dotm_pppoe.service` | Arch 软件包模板 | 引用模块 | 使用原生 `call dotm_pppoe` 启动。 |
| `/etc/systemd/system/ppp@dotm_pppoe.service.d/50-dotm-pppoe.conf` | `root:root 0644` | 引用模块 | 等待承载接口并将其置为启用，限制启动等待，设置 `Type=exec`。 |
| `/etc/ppp/dotm-ipv6.conf` | `root:root 0644` | `ipv6: true` | 专用 dhcpcd 配置，将 IPv6 管理限制在 PPP 接口和指定 LAN。 |
| `/etc/ppp/dotm-ipv6-check.sh` | `root:root 0644` | `ipv6: true` | 启动专用客户端前，检查全局或相关接口的发行版 dhcpcd 单元。 |
| `/etc/ppp/ipv6-up.d/50-dotm-pppoe.sh` 和 `/etc/ppp/ipv6-down.d/50-dotm-pppoe.sh` | `root:root 0755` | `ipv6: true` | 通过 Arch 原生钩子随本线路的 IPv6CP 启停专用客户端。 |
| `/etc/systemd/system/dotm-pppoe-ipv6.service` | `root:root 0644` | `ipv6: true` | 运行专用 IPv6 客户端。钩子触发，随线路撤回。 |
| `/run/dotm-pppoe-ipv6`、`/var/lib/dotm-pppoe-ipv6` | `root:root 0750` | 专用客户端运行 | systemd 创建的专用运行目录与租约、DUID 状态目录。 |

<!-- #endregion resources -->

### 校验与生效

<!-- #region validation -->

- 发起端检查参数类型、范围、名称、认证方式和扩展指令，生成确定性配置。发起端无需安装 pppd 或 dhcpcd，正常构建可复用缓存。
- 目标端用 `pppd dryrun` 检查待写入的拨号配置。校验在隔离网络和挂载命名空间内进行，以同名临时以太网设备代替承载接口，并隔离系统日志套接字。目标内核须支持 PPPoE。应用报告隐藏含凭据的诊断。专用 dhcpcd 配置用 `dhcpcd --variables` 检查，校验不发起 DHCP 请求。校验报错时保留相应的原文件，本轮不为该文件生成备份。
- 普通应用默认启用并启动服务。实例 drop-in 将原生的 `Type=notify` 改为 `Type=exec`，使启动任务在 pppd 执行成功后完成，由 pppd 自行处理运营商未就绪和重拨。启动任务最长等待 60 秒。服务处于 `active` 时仍应核对 PPP 链路及地址。已运行服务和 pppd 在同一进程内的自动重拨继续使用进程启动时读取的配置。`enabled: true` 和 `restart_on_change: true` 同时生效时，拨号文件、实例 drop-in 或 IPv6 受管文件的内容变化触发重拨。仅切换该开关或修正文件权限不触发动作。服务已在本轮启动并读取新版配置时跳过重复重拨。Arch LiveCD 安装校验暂存文件及持久化启用状态，跳过在线拨号和重拨。
- IPv6CP 成功后，专用 dhcpcd 处理上游 RA 和 DHCPv6 地址。有委派配置时，它还处理前缀分配、续租和撤回。运营商未下发 IPv6 地址或足够的前缀时，IPv4 仍可使用。用 `systemctl status dotm-pppoe-ipv6.service`、`journalctl -u dotm-pppoe-ipv6.service` 及 `ip -6 address` 和 `ip -6 route` 核对客户端与地址状态。
- 普通应用遇到 `ipv6: false` 时，显式关闭 `dotm-pppoe-ipv6.service` 的自启并停止专用客户端，即使保留相关删除候选或未启用主动重拨。若保留 IPv6 上行钩子，钩子仍会检查当前拨号文件中的 `+ipv6` 指令，确认 IPv6 已启用后才启动客户端。已运行的 pppd 在服务下次启动时读取 `noipv6`。
- 专用客户端只处理 IPv6，保留现有 IPv4 地址与 DNS 管理。NetworkManager 可以继续管理其他网卡，也可配置承载链路和 LAN 的 IPv4。专用客户端启动时检查 `dhcpcd.service` 及 PPP、LAN 对应的 `dhcpcd@.service` 实例，若已有活跃单元则停止启动。使用自定义单元或手动运行其他 IPv6 客户端时，由管理员核对接口管理范围。同一 LAN 仅保留计划使用的 RA 服务。
- IPv4 默认路由由 pppd 随链路增加或撤回。应用前核对当前路由及解析器，选择明确的 route metric。启用 `use_peer_dns: true` 前记录现有解析器配置和符号链接，并确认系统接受 Arch PPP 脚本的更新方式。
- 用 `systemctl status ppp@dotm_pppoe.service`、`ip link show dev ppp0`、`ip -4 route` 和实际连通性验证拨号。密码明文保存在受权限保护的拨号文件，由 pppd 从文件读取。实例屏蔽 pppd 的标准输出、标准错误和系统日志套接字，并禁用 core 转储。

<!-- #endregion validation -->

## 安全边界、备份与撤回

<!-- #region withdrawal -->

首次覆盖已有未受管拨号文件时，dotm 在同目录创建隐藏的加密备份，如 `.dotm_pppoe.bak`，并在应用结果给出实际路径。接管前记录既有服务启用与运行状态、底层网卡和解析器配置。检查 `/etc/ppp/options` 和现有 PPP 钩子是否会影响本线路。若要保留现有 DNS，移除对本线路生效的全局 `usepeerdns`，并检查是否有旧线路遗留的解析器备份。模块独立管理拨号文件及自身钩子。

1. 撤回单项时，将参数复位到预期值，或设置 `prefix_delegation: nil` 撤回 LAN 委派。关闭链路的 IPv6 时，同时设置 `ipv6: false` 和 `prefix_delegation: nil`。在独立管理链路上应用，按需重启拨号服务以读取新设置。确认专用客户端不再为 LAN 续租，旧委派地址和路由已撤回。LAN 终端可能继续保留此前收到的地址直到相应通告寿命届满。
2. 撤回整模块时，先保留声明并用 `enabled: false` 应用，或从控制台运行 `sudo systemctl disable --now ppp@dotm_pppoe.service`，关闭拨号服务和开机启用状态。确认拨号服务和 `dotm-pppoe-ipv6.service` 已停止，再移除最后一次模块引用。预览并确认删除受管文件和实例 drop-in，随后核对默认路由及 DNS。若以后仍使用此线路，可保留专用状态目录以复用 DUID。软件包和专用状态目录由管理员按迁移方案处理。
3. 恢复接管前配置时，用 `dotm decrypt <备份路径> -o <新文件>` 在受保护的位置恢复拨号文件。核对后以 `root:root 0600` 安装到原路径。恢复原有 drop-in、启动方式和解析器配置，重新加载 systemd，再按接管前记录恢复服务状态。
4. 经本机远程管理时，首次接管、路由优先级调整、采用对端 DNS、立即重拨和撤回均应保留控制台或独立链路。验证实际 IPv4 和 IPv6 地址、路由、DNS、客户端通告及从管理端发起的新 SSH 连接。

<!-- #endregion withdrawal -->

[目标端备份规则](../target.md#backups) · [age 敏感配置与密钥](../secrets.md#secrets) · [dnsmasq 路由通告](dnsmasq.md) · [主机 sysctl](../system/base.md)
