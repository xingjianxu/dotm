# `xray` {#builtin-xray}

`xray` 在 Arch Linux 上部署 VLESS + TCP + Reality 配置，默认启用 XTLS Vision。它可作为服务端、本机 SOCKS 和 HTTP 代理，或提供 TPROXY 入站的网关客户端。

## 模块概览

| 项目 | 说明 |
| --- | --- |
| 单元类型 | 内置 Module |
| 调用方式 | `use_module "xray", ...` |
| 固有作用域 | `scope :system`。已设置 `default_user` 的主机可直接调用。显式写在 `for_user` 内会收到构建告警，仍按系统作用域生效。 |
| 逻辑路径 | `builtin/modules/xray/module.rb` |
| 软件包 | 默认 AUR 的 `xray-bin`。可选 `xray` 或 `nil`。 |
| 受管资源 | `/etc/xray/config.json`（`root:root`、`0600`）、`xray.service.d/50-dotm-config.conf`、`systemd.enable "xray.service"`、`action "restart-xray"` |

每台主机只展开一个系统实例，可从 feature 和主机入口分别提供参数。工作区存在同名模块时，可加 `builtin/` 前缀指定内置定义。[调用方式与查找优先级](../index.md#调用方式与查找优先级)

## 快速示例

示例中的 `ops` 是目标机已有的非 root 构建账号。补装缺失的 AUR 包时，目标机需要 `paru`、构建环境及该账号非交互执行 `pacman` 的权限。也可通过机器配置的 `aur_user` 指定构建账号。应用前，先按[下文步骤](#xray-age)录入各主机的敏感项。

### 服务端

```ruby
# hosts/edge.rb
default_user "ops"
age_key

use_module "xray", role: :server,
  uuid_secret: "xray.uuid",
  private_key_secret: "xray.private_key"
```

服务端监听 `0.0.0.0:443`，默认接受空 short ID。客户端使用相同的 UUID，并提供与服务端私钥配对的 Reality 公钥。

### 普通客户端

将远端节点放在 feature 中，供桌面和网关复用。

```ruby
# features/xray-client.rb
use_module "xray", role: :client, server: "example.com",
  uuid_secret: "xray.uuid",
  public_key_secret: "xray.public_key"
```

```ruby
# hosts/desktop.rb
default_user "ops"
age_key
use_feature "xray-client"
```

桌面主机默认监听 `127.0.0.1:6464`（SOCKS，启用 UDP）和 `127.0.0.1:6465`（HTTP）。

### 网关 TPROXY 客户端

```ruby
# hosts/ros.rb
default_user "ops"
age_key
use_feature "xray-client"
use_module "xray", listen: "10.0.0.1", tproxy_port: 5200, tproxy_network: :tcp_udp
```

模块将网关参数与 feature 的节点参数合并。HTTP 和 SOCKS 监听地址及 SOCKS UDP 的 `ip` 均改为 `10.0.0.1`。新入口使用 `dokodemo-door`，监听 `0.0.0.0:5200`，标签为 `all-in`，接收 TCP 和 UDP，设置 `followRedirect: true` 和 `streamSettings.sockopt.tproxy: "tproxy"`。网关的防火墙、转发和策略路由由系统配置管理。HTTP 和 SOCKS 入口无认证，监听局域网地址时由防火墙限制可访问的来源。

## 参数参考

### 通用参数

| 参数 | 默认值 | 说明 |
| --- | --- | --- |
| `role:` | 必填 | `:server` 或 `:client`，网关也使用 `:client`。 |
| `profile:` | `:vless_reality` | 目前仅支持此值。 |
| `port:` | `443` | 服务端的 VLESS 端口或客户端连接的远端端口。表中所有端口均为 `1..65535` 的整数。 |
| `listen:` | 服务端 `"0.0.0.0"`，客户端 `"127.0.0.1"` | VLESS 或本地 HTTP、SOCKS 的监听地址。IP 参数和 `dest:` 的方括号内地址均须为 `IPAddr` 可解析的 IPv4 或 IPv6 字面量。禁止空白、控制字符、`/` 和带 `%` 的 IPv6 区域标识，例如 `fe80::1%eth0`。 |
| `log_level:` | `:warning` | 接受 `:debug`、`:info`、`:warning`、`:error`、`:none`。 |
| `sniffing:` | `true` | 各入站默认识别 HTTP、TLS、QUIC。`false` 关闭，也可传 `:http`、`:tls`、`:quic`、`:fakedns` 中的单个 Symbol 或非空 Symbol 数组，按首次出现去重。 |
| `package:` | `"xray-bin"` | 接受 `"xray-bin"` 或 `"xray"`，通过 `aur_packages` 安装。传 `nil` 时省略包声明，目标机须已有 `/usr/bin/xray` 与 `xray.service`。 |
| `extra_config:` | `{}` | JSON 兼容的 Hash。不同 feature 按顶层键协作，最终递归合并到生成的 JSON。 |

例如 `extra_config: {stats: {}, log: {dnsLog: false}}` 添加 `stats` 和 `log.dnsLog`，同时保留默认的 `log.loglevel`。顶层 `log` 必须使用小写，值须为 Hash。扩展配置拒绝 `inbounds`、`outbounds` 的任意大小写变体，也拒绝大小写折叠后同名的顶层键，例如同时提供 `dns` 和 `DNS`。

`extra_config:` 使用 `merge: :by_key`。要覆盖或取消 feature 提供的顶层段，主机须沿用同类型、同拼写的键。赋值为 `nil` 可取消，例如 `extra_config: {stats: nil}`。最终合并时递归合并 Hash，其他值整项替换。

### 客户端本地入口

| 参数 | 默认值 | 说明 |
| --- | --- | --- |
| `socks_port:` | `6464` | SOCKS 监听端口，传 `nil` 关闭。 |
| `http_port:` | `socks_port + 1`，SOCKS 关闭时为 `nil` | HTTP 监听端口。传 `nil` 关闭，也可在关闭 SOCKS 时单独开启。SOCKS 端口为 `65535` 时须显式指定 HTTP 端口或传 `nil`。 |
| `socks_udp:` | SOCKS 开启时为 `true` | 接受 `true` 或 `false`，仅 SOCKS 开启时可传。 |
| `socks_udp_ip:` | SOCKS UDP 开启时取 `listen` | 写入 SOCKS 的 UDP `ip` 字段。仅 SOCKS 与 SOCKS UDP 均开启时可传 IP 字面量。 |
| `tproxy_port:` | `nil` | 指定端口后开启 TPROXY。传 `nil` 关闭。 |
| `tproxy_listen:` | TPROXY 开启时为 `"0.0.0.0"` | TPROXY 监听 IP，仅 TPROXY 开启时可传。 |
| `tproxy_network:` | TPROXY 开启时为 `:tcp_udp` | 接受 `:tcp`、`:udp`、`:tcp_udp`，仅 TPROXY 开启时可传。分别生成 JSON 字符串 `"tcp"`、`"udp"`、`"tcp,udp"`。 |
| `tproxy_tag:` | TPROXY 开启时为 `"all-in"` | 非空且不含空白或控制字符的字符串，仅 TPROXY 开启时可传。 |

客户端须开启至少一个入口。端口相同且 IP 相同或重叠时，构建报错。IPv4 映射的 IPv6 地址按对应的 IPv4 地址比较，例如 `::ffff:127.0.0.1` 与 `127.0.0.1` 占用同一地址。通配地址 `0.0.0.0`、`::ffff:0.0.0.0` 与 `::` 均按双栈通配与任意地址重叠。关闭入口后，依赖该入口的参数必须省略，显式传 `nil` 也会报错。服务端不接受表中任何参数。

### `:vless_reality`

| 参数 | 适用角色 | 默认值 | 说明 |
| --- | --- | --- | --- |
| `server:` | 客户端 | 必填 | 远端主机名或 IP。主机名须符合 `server_name:` 的域名规则。IPv6 须为无方括号和区域标识的字面量。远端端口另用 `port:` 指定。 |
| `server_name:` | 两者 | `["www.iqiyi.com", "iqiyi.com"]` | 单个域名或非空域名数组。点分标签由 ASCII 字母或数字起止，内部可含连字符。服务端用全部域名，客户端只用首项。 |
| `dest:` | 服务端 | `server_name` 首项加 `:443` | Reality 回落目标，接受 `主机:端口` 或 `[IP]:端口`。主机须符合域名规则，方括号内须为 IP 字面量。端口为无前导零的十进制 `1..65535`，省略 `dest:` 时固定使用 `443`。 |
| `uuid:` | 两者 | 与 `uuid_secret:` 二选一，必填 | 十六进制 `8-4-4-4-12` 格式的 UUID。服务端可用单个字符串或非空数组，客户端只用单个字符串。 |
| `uuid_secret:` | 两者 | 与 `uuid:` 二选一，必填 | UUID 对应的主机级敏感项。服务端可用单个名称或非空数组，客户端只用单个名称。 |
| `private_key_secret:` | 服务端 | 必填 | Reality 私钥对应的单个主机级敏感项名称。 |
| `public_key:` | 客户端 | 与 `public_key_secret:` 二选一，必填 | 规范的无填充 Base64URL，长度为 43 个字符，解码后为 32 字节。末字符的低两位必须为零。带 `=` 的值会被拒绝。 |
| `public_key_secret:` | 客户端 | 与 `public_key:` 二选一，必填 | Reality 公钥对应的单个主机级敏感项名称。 |
| `short_id:` | 两者 | 未指定任何 short ID 时，服务端 `[""]`，客户端 `""` | 长度为 0 至 16 的偶数个十六进制字符。服务端可用单个字符串或非空数组，客户端只用单个字符串。 |
| `short_id_secret:` | 两者 | 未声明 | 与 `short_id:` 互斥。服务端可用单个主机级敏感项名称或非空数组，客户端只用单个名称。 |
| `fingerprint:` | 客户端 | `"chrome"` | Reality 客户端指纹。须为非空且不含空白或控制字符的字符串。 |
| `flow:` | 两者 | `:xtls_rprx_vision` | `:xtls_rprx_vision` 在 JSON 中写入 `"flow": "xtls-rprx-vision"`。`:none` 省略用户配置中的 `flow` 字段。 |

只适用于一个角色的参数，在另一角色传入时会报错，包括显式传 `nil`。判断 UUID、公钥和 short ID 的明文与敏感项互斥时，`nil` 视为省略。数组按首次出现去重。敏感项名称只能是一个非空路径分量，禁止 `/`、NUL、`.` 和 `..`。构建时检查名称和授权，实际凭据由目标端的 Xray 校验。

## 生成效果

模块管理完整的 `/etc/xray/config.json`，属主、属组及权限为 `root:root 0600`。以下是服务端默认配置的关键字段，凭据为占位值。`log_level:` 和嗅探类型在 JSON 中以字符串表示。

```json
{
  "log": { "loglevel": "warning" },
  "inbounds": [{
    "listen": "0.0.0.0",
    "port": 443,
    "protocol": "vless",
    "settings": {
      "clients": [{ "id": "<UUID>", "flow": "xtls-rprx-vision" }],
      "decryption": "none"
    },
    "streamSettings": {
      "network": "tcp",
      "security": "reality",
      "realitySettings": {
        "serverNames": ["www.iqiyi.com", "iqiyi.com"],
        "dest": "www.iqiyi.com:443",
        "privateKey": "<Reality 私钥>",
        "shortIds": [""]
      }
    },
    "sniffing": { "enabled": true, "destOverride": ["http", "tls", "quic"] }
  }],
  "outbounds": [{ "protocol": "freedom", "settings": {}, "tag": "direct" }]
}
```

客户端的 HTTP 和 SOCKS 入站使用 `noauth`，HTTP 的 `udp` 为 `false`。VLESS 出站标签为 `proxy`，其 `vnext` 记录远端、端口和单个用户，用户的 `encryption` 为 `"none"`。Reality 出站使用 `server_name` 首项和配置的公钥、指纹及 short ID。

模块生成 `/etc/systemd/system/xray.service.d/50-dotm-config.conf`。

```ini
[Service]
ExecStart=
ExecStart=/usr/bin/xray run -config %d/config.json
ExecStartPre=/bin/sh -ec '/usr/bin/xray run -test -config "$1" >/dev/null 2>&1 || { echo "xray configuration test failed (details redacted)" >&2; exit 1; }' sh %d/config.json
LoadCredential=config.json:/etc/xray/config.json
```

`LoadCredential` 将配置交给服务，`%d` 指向该服务的凭据目录。`systemd.enable "xray.service"` 确保服务自启并运行，`ExecStartPre` 在每次启动前校验服务将读取的凭据文件，包括首次启动。`restart-xray` 监听 JSON 和 drop-in 的内容变化，先校验 `/etc/xray/config.json`，通过后才重启服务。

替换 JSON 前，dotm 对暂存文件执行 `validate: ["/bin/sh", "-ec", 'exec /usr/bin/xray run -test -format json -c stdin: < "$1"', "sh", "%s"]`（经标准输入读取暂存文件，避免扩展名限制且不复制明文）。失败时保留原文件，包含敏感项时自动隐藏校验器的标准输出和标准错误。[落盘前校验参数](../../ruby-api.md#file-validation)

`ExecStartPre` 和 `restart-xray` 的校验会丢弃 Xray 的原始标准输出和标准错误。失败时只输出 `xray configuration test failed (details redacted)` 并阻止启动或重启。校验中的解密凭据不会进入应用错误、SQLite 或 systemd 日志。动作失败后，修正配置再应用可重试。

## 录入 age 敏感项 {#xray-age}

在每台使用敏感项的目标机上初始化主机 age 密钥。把命令输出的公钥放入配置仓库的 `hosts/<host>/keys/host.pub`，并在对应主机入口保留 `age_key`。私钥留在目标机。

```bash
sudo dotm key init --system
```

准备 Xray 生成的 UUID 和一对 Reality 密钥。以下路径代指含单个实际值的本机文件，位于配置仓库之外。将同一个 UUID 分别加密给使用它的主机，私钥只录入服务端，配对公钥录入客户端。

```bash
dotm secret set --host edge --system xray.uuid --from-file /path/to/uuid.txt
dotm secret set --host edge --system xray.private_key --from-file /path/to/reality-private.txt
dotm secret set --host desktop --system xray.uuid --from-file /path/to/uuid.txt
dotm secret set --host desktop --system xray.public_key --from-file /path/to/reality-public.txt
dotm secret set --host ros --system xray.uuid --from-file /path/to/uuid.txt
dotm secret set --host ros --system xray.public_key --from-file /path/to/reality-public.txt
```

模块内部使用 `secret(..., format: :json_string)`。目标端解密后检查 UTF-8、移除末尾连续的 `\r` 和 `\n`，再把带双引号和转义的 JSON 字符串填入配置。构建包中保存密文，预览与敏感项格式错误隐藏明文。可先运行 `dotm plan --host edge --host desktop --host ros --sudo` 预览，再改用 `apply` 部署。[敏感配置与密钥管理](../../secrets.md) · [Ruby API](../../ruby-api.md#json-string-secret)

## 迁移与撤回

- 应用前检查已有 JSON 和 service drop-in。模块按整份 JSON 接管，预览可确认将替换的文件及备份路径。
- 首次替换未受管文件的内容时，dotm 在原目录留下 `.bak` 或顺延编号的备份。新配置使用敏感项时，原 JSON 由所有片段的共同接收方加密。没有共同接收方时，需备份的覆盖会在预检停止。drop-in 按普通文件备份。新建文件、原内容相同、只改属性或更新已受管文件时不会生成首次覆盖备份。
- 移除最后一条声明后，已接管的 JSON 和 drop-in 可保留、确认删除或延期。移除模块同时撤回动作，现有软件包、自启和运行状态仍需按需处理。恢复接管前配置时，先从备份恢复文件并校验，再重载 systemd 并重启服务。[原位备份与撤回](../../how-it-works.md)

## 相关页面

- [内置配置单元总览](../index.md)
- [服务端、桌面和网关组合示例](../../examples.md#xray-module)
