# Xray 内置模块

`xray` 声明 `scope :system`，每台主机合并为一个系统实例。已设置 `default_user` 的主机可直接调用。显式置于 `for_user` 块内时，构建输出告警并仍在系统作用域求值。默认方案 `:vless_reality` 使用 VLESS、TCP 和 Reality，默认启用 XTLS Vision。普通客户端与透明代理网关共用 `:client` 角色，设置 `tproxy_port:` 后增加透明代理入口。[内置模块解析与合并](declarations.md#builtin)

```ruby
age_key
use_module "xray", role: :server, uuid_secret: "xray.uuid", private_key_secret: "xray.private_key"
```

## 通用参数

| 参数 | 默认值 | 规则 |
| --- | --- | --- |
| `role:` | 必填 | 仅接受 `:server` 或 `:client`。 |
| `profile:` | `:vless_reality` | 目前仅支持此方案。 |
| `port:` | `443` | 服务端 VLESS 监听端口或客户端连接的远端端口。端口均须为 `1..65535` 的整数。 |
| `listen:` | 服务端 `"0.0.0.0"`，客户端 `"127.0.0.1"` | 服务端 VLESS 或客户端 HTTP、SOCKS 的监听地址。IP 参数和 `dest:` 的方括号内地址均须为 `IPAddr` 可解析的 IPv4 或 IPv6 字面量。禁止空白、控制字符、`/` 和带 `%` 的 IPv6 区域标识。 |
| `log_level:` | `:warning` | 接受 `:debug`、`:info`、`:warning`、`:error` 或 `:none`，写为 JSON 字符串。 |
| `sniffing:` | `true` | `true` 在各入站启用 HTTP、TLS、QUIC 嗅探，`false` 关闭。也可指定单个 Symbol 或非空 Symbol 数组，值取自 `:http`、`:tls`、`:quic`、`:fakedns`，按首次出现去重后写为 JSON 字符串数组。 |
| `package:` | `"xray-bin"` | `"xray-bin"` 与 `"xray"` 通过 `aur_packages` 声明。传 `nil` 时省略包声明，目标机须已有 `/usr/bin/xray` 与 `xray.service`。 |
| `extra_config:` | `{}` | JSON 兼容的 Hash，按顶层键合并，最终递归合并到生成的 JSON。 |

`extra_config:` 使用 `merge: :by_key`。不同调用方可以提供不同的顶层段，主机使用相同类型和拼写的键覆盖整段，值为 `nil` 时取消继承项。对剩余顶层键进行 Unicode 大小写折叠，拒绝折叠后同名的键以及 `inbounds`、`outbounds` 的任意大小写变体。`log` 必须使用标准小写拼写，值须为 Hash。例如 `extra_config: {stats: {}, log: {dnsLog: false}}` 增加 `stats` 并保留默认的 `log.loglevel`。合并时递归合并 Hash，其他值整项替换。

## 客户端本地入口

| 参数 | 默认值 | 规则 |
| --- | --- | --- |
| `socks_port:` | `6464` | SOCKS 入口端口。传 `nil` 关闭。 |
| `http_port:` | `socks_port + 1`，SOCKS 关闭时为 `nil` | HTTP 入口端口。传 `nil` 关闭；关闭 SOCKS 后可显式开启 HTTP。SOCKS 端口为 `65535` 时必须显式设置 HTTP 端口或传 `nil`。 |
| `socks_udp:` | SOCKS 开启时为 `true` | 仅 SOCKS 开启时可传。接受 `true` 或 `false`。 |
| `socks_udp_ip:` | SOCKS UDP 开启时取 `listen` | SOCKS 的 UDP `ip`。仅 SOCKS 与 SOCKS UDP 均开启时可传 IP 字面量。 |
| `tproxy_port:` | `nil` | 整数端口开启透明代理入口。传 `nil` 关闭。 |
| `tproxy_listen:` | TPROXY 开启时为 `"0.0.0.0"` | TPROXY 监听 IP，仅 TPROXY 开启时可传。 |
| `tproxy_network:` | TPROXY 开启时为 `:tcp_udp` | 仅 TPROXY 开启时可传。`:tcp`、`:udp`、`:tcp_udp` 分别写为 JSON 字符串 `"tcp"`、`"udp"`、`"tcp,udp"`。 |
| `tproxy_tag:` | TPROXY 开启时为 `"all-in"` | 仅 TPROXY 开启时可传。须为不含空白或控制字符的非空字符串。 |

客户端至少启用一个入口。端口相同且监听地址重叠时，构建报错。比较前将 IPv4 映射的 IPv6 地址转换为对应的 IPv4 地址，例如 `::ffff:127.0.0.1` 与 `127.0.0.1` 视为同址。相同的 IP 以及通配地址 `0.0.0.0`、`::ffff:0.0.0.0`、`::` 与任意地址的组合均按重叠处理。关闭某入口后，依赖该入口的参数必须省略，显式传 `nil` 同样报错。服务端拒绝表中所有客户端入口参数。

HTTP 与 SOCKS 使用无认证入口，HTTP 的 `udp` 为 `false`。TPROXY 生成 `dokodemo-door` 入站，设置 `followRedirect: true` 和 `streamSettings.sockopt.tproxy: "tproxy"`。模块只声明 Xray 入站，系统的包转发、防火墙和策略路由由网关配置另行管理。

## VLESS Reality 参数

| 参数 | 角色 | 默认值 | 规则 |
| --- | --- | --- | --- |
| `server:` | 客户端 | 必填 | 远端主机名或 IP。主机名须符合 `server_name:` 的域名规则。IPv6 须为无方括号和区域标识的字面量。远端端口通过 `port:` 设置。 |
| `server_name:` | 两者 | `["www.iqiyi.com", "iqiyi.com"]` | 接受域名字符串或非空域名数组。点分标签由 ASCII 字母或数字起止，内部可含连字符。保留首次出现顺序。服务端写入全部 `serverNames`，客户端只取首项写入 `serverName`。 |
| `dest:` | 服务端 | `server_name` 首项加 `:443` | Reality 回落目标。格式为 `主机:端口` 或 `[IP]:端口`，前者主机段须符合域名规则，后者须为 IP 字面量。端口用无前导零的十进制 `1..65535`。默认值中的 `443` 固定，不随 VLESS 的 `port:` 改变。 |
| `uuid:` | 两者 | 与 `uuid_secret:` 二选一，必填 | 明文 UUID，检查十六进制 `8-4-4-4-12` 格式。服务端接受一个字符串或非空数组，客户端接受一个字符串。 |
| `uuid_secret:` | 两者 | 与 `uuid:` 二选一，必填 | 主机级敏感项名称。服务端接受一个名称或非空数组，客户端接受一个名称。服务端每项生成一个用户。 |
| `private_key_secret:` | 服务端 | 必填 | Reality 私钥对应的单个主机级敏感项名称。 |
| `public_key:` | 客户端 | 与 `public_key_secret:` 二选一，必填 | 规范的无填充 Base64URL，恰好 43 个字符，解码后恰好 32 字节。末字符的低两位必须为零。 |
| `public_key_secret:` | 客户端 | 与 `public_key:` 二选一，必填 | Reality 公钥对应的单个主机级敏感项名称。 |
| `short_id:` | 两者 | 未指定任何 short ID 时，服务端 `[""]`，客户端 `""` | 接受长度为 0 至 16 的偶数个十六进制字符。服务端接受一个字符串或非空数组，客户端接受一个字符串。 |
| `short_id_secret:` | 两者 | 未声明 | 主机级敏感项名称。服务端可用一个名称或非空数组，客户端用一个名称。与 `short_id:` 互斥。 |
| `fingerprint:` | 客户端 | `"chrome"` | 写入 Reality 客户端指纹。须为不含空白或控制字符的非空字符串。 |
| `flow:` | 两者 | `:xtls_rprx_vision` | `:xtls_rprx_vision` 写入 `"flow": "xtls-rprx-vision"`，`:none` 省略用户配置中的 `flow` 字段。 |

标有单一角色的参数只允许在该角色传入，传 `nil` 也算传入。判断 `uuid`、`public_key`、`short_id` 及对应敏感参数的互斥组合时，`nil` 视为省略。接受数组的参数按输入顺序去重。敏感项名称须是非空的单个路径分量，禁止 `/`、NUL、`.` 和 `..`。构建校验敏感项名称和密文授权，Xray 处理解密后的实际凭据。模块通过 `secret(..., format: :json_string)` 引用主机级凭据，由目标端解密并按 JSON 字符串格式填入。主机入口须声明相应的 `age_key` 授权。[敏感项格式与授权](secrets.md#secrets)

服务端生成 VLESS 入站（`decryption: "none"`）和带 `direct` 标签的 `freedom` 出站。客户端把远端地址、端口和单个用户写入 VLESS 出站的 `vnext`，用户 `encryption` 为 `"none"`，出站标签为 `proxy`。

## 受管资源与撤回

| 资源 | 行为 |
| --- | --- |
| `/etc/xray/config.json` | 以 `root:root`、`0600` 管理完整 JSON。声明 `validate: ["/bin/sh", "-ec", 'exec /usr/bin/xray run -test -format json -c stdin: < "$1"', "sh", "%s"]`（通过标准输入读取暂存文件，绕过无 `.json` 后缀限制且不复制明文）。包含敏感片段时，预览隐藏内容。 |
| `/etc/systemd/system/xray.service.d/50-dotm-config.conf` | 以 `LoadCredential=config.json:/etc/xray/config.json` 向服务提供配置。`ExecStartPre` 在首次启动及后续启动前对 `%d/config.json` 执行 `xray run -test`。通过后才执行 `ExecStart=/usr/bin/xray run -config %d/config.json`。空的 `ExecStart=` 先重置原命令。 |
| `systemd.enable "xray.service"` | 设为开机自启，并确保服务运行。 |
| `action "restart-xray"` | 监听上述两个文件的内容变化。以 root 执行 `/usr/bin/xray run -test -config /etc/xray/config.json`，成功后执行 `/usr/bin/systemctl restart xray.service`。校验或重启失败时按变更动作规则记录并重试。 |

落盘前校验读取同目录的暂存 JSON。校验失败时保留原文件，本次不创建备份。包含敏感片段时，目标端自动隐藏校验器的标准输出和标准错误。[落盘前校验](target.md#writes)

`ExecStartPre` 与 `restart-xray` 都丢弃配置校验进程的标准输出和标准错误。校验失败时只输出 `xray configuration test failed (details redacted)` 并退出 1，阻止启动或重启。校验中的解密凭据和原始错误不会进入 systemd 日志、应用诊断或 SQLite。

首次替换未受管文件的内容时保留原位备份。生成的 JSON 引用敏感项时，备份由所有片段接收方公钥的交集加密。确需备份但交集为空时，预检拒绝写入。drop-in 按普通文件备份。原文件只调整权限或归属、内容相同或已经受管时，不创建首次覆盖备份。[首次覆盖备份](target.md#backups) · [变更动作](system.md#actions)

撤回最后一条声明后，已接管的配置和 drop-in 按文件撤回规则列为删除候选，可保留、确认删除或延期。移除模块声明会移除其动作，软件包和服务的启用、运行状态不会自动撤销。恢复原配置时，从备份恢复所需文件，在校验通过后重载 systemd 并重启服务。[受管文件撤回](target.md#withdrawal) · [systemd 启停](system.md#systemd)
