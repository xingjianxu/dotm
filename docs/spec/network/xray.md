# `network/xray` 内置模块

## 定位与作用域

`network/xray` 声明 `scope :system`，每台主机合并为一个系统级实例，负责在 Arch Linux 上部署 VLESS + TCP + Reality（默认启用 XTLS Vision）配置、管理 `age` 凭据注入的 `/etc/xray/config.json`，并沿用软件包自带的 `xray.service` 维护自启及变更后安全重启。已设置 `default_user` 的主机可直接调用而无需包裹 `for_system`；显式置于 `for_user` 块内时输出构建告警并仍在系统作用域求值。普通客户端与透明代理网关共用 `role: :client`，设置 `tproxy_port:` 后自动启用透明代理入口。[内置模块解析与合并](../declarations.md#builtin) · [敏感项格式与授权](../secrets.md#secrets)

```ruby

use_module "network/xray",
  role: :server,
  uuid_secret: "@/secrets/xray.uuid.age",
  private_key_secret: "@/secrets/xray.private_key.age"
```

## 参数与逃生舱

<!-- #region params -->

### 通用参数

| 参数 | 类型 | 默认值 | 说明 |
| --- | --- | --- | --- |
| `role:` | `:server \| :client` | **必填** | 运行角色；普通代理与透明代理网关均使用 `:client`。 |
| `profile:` | `:vless_reality` | `:vless_reality` | 协议方案，当前仅支持 `:vless_reality`。 |
| `port:` | `Integer` | 服务端取 `:xray_server`，默认 `443`；客户端为 `443` | 服务端占用本机 VLESS 监听端口。客户端仅用该参数连接远端。本表所有端口均须为 `1..65535` 整数。 |
| `listen:` | `String` | 服务端 `"0.0.0.0"`，客户端 `"127.0.0.1"` | 服务端 VLESS 或客户端 HTTP/SOCKS 的监听地址；所有 IP 字面量须可由 `IPAddr` 解析，禁止空白、控制字符、`/` 及带 `%` 的 IPv6 区域标识。 |
| `log_level:` | `Symbol` | `:warning` | 接受 `:debug`、`:info`、`:warning`、`:error`、`:none`，序列化为 JSON 字符串。 |
| `sniffing:` | `Boolean \| Symbol \| Array<Symbol>` | `true` | `true` 启用 `http`、`tls`、`quic` 嗅探；`false` 关闭；也可传 `:http`、`:tls`、`:quic`、`:fakedns` 中的单个 Symbol 或非空数组（按首次出现去重）。 |
| `package:` | `String \| nil` | `"xray-bin"` | 接受 `"xray-bin"`、`"xray"`（经 `aur_packages` 安装）或 `nil`；传 `nil` 省略包声明，目标机须已有 `/usr/bin/xray`、`xray.service` 及其实际使用的账号和组。 |
| `extra_config:` | `Hash` | `{}` | **`by_key`** JSON 兼容 Hash 逃生舱；跨层按顶层键合并，顶层 `nil` 取消继承项，最终递归深合并至生成 JSON。 |

`extra_config:` 边界约束：

- 跨层覆盖或取消顶层段须沿用原声明的键类型与拼写（如 `extra_config: { stats: nil }`）。
- 对剩余顶层键做 Unicode 大小写折叠查重，拒绝折叠后同名的键，以及 `inbounds`、`outbounds` 的任意大小写变体。
- 若提供 `log`，键名必须为小写 `"log"` / `:log` 且值须为 Hash（例如 `extra_config: { stats: {}, log: { dnsLog: false } }` 会保留默认的 `log.loglevel`）；深合并时 Hash 递归合并，其余类型整项替换。

### 客户端本地入口（仅 `role: :client`）

| 参数 | 类型 | 默认值 | 说明 |
| --- | --- | --- | --- |
| `socks_port:` | `Integer \| nil` | 端口表 `:xray_socks`，默认 `6464` | SOCKS 入站端口。传 `nil` 关闭。 |
| `http_port:` | `Integer \| nil` | SOCKS 开启时独立取 `:xray_http`，默认 `6465` | 修改 SOCKS 端口不会改变 HTTP 端口。SOCKS 关闭时省略此项也会关闭 HTTP。显式传入整数可独立开启，传 `nil` 关闭。 |
| `socks_udp:` | `Boolean` | SOCKS 开启时为 `true` | 是否开启 SOCKS UDP；仅 SOCKS 开启时可传。 |
| `socks_udp_ip:` | `String` | SOCKS UDP 开启时取 `listen` | 写入 SOCKS 的 UDP `ip` 字段；仅 SOCKS 与 `socks_udp: true` 同时开启时可传 IP 字面量。 |
| `tproxy_port:` | `Integer \| nil` | `nil` | 指定端口开启 `dokodemo-door` 透明代理入口并占用 `:xray_tproxy`。传 `nil` 关闭。 |
| `tproxy_listen:` | `String` | TPROXY 开启时为 `"0.0.0.0"` | TPROXY 监听 IP；仅 TPROXY 开启时可传。 |
| `tproxy_network:` | `:tcp \| :udp \| :tcp_udp` | TPROXY 开启时为 `:tcp_udp` | 仅 TPROXY 开启时可传，分别输出 `"tcp"`、`"udp"`、`"tcp,udp"`。 |
| `tproxy_tag:` | `String` | TPROXY 开启时为 `"all-in"` | 非空且不含空白或控制字符的字符串；仅 TPROXY 开启时可传。 |

客户端入口约束：

- 必须开启至少一个入站（`http_port`、`socks_port` 或 `tproxy_port`）。
- 端口相同且监听地址重叠时构建报错：比较前将 IPv4 映射的 IPv6 地址归一化为 IPv4（如 `::ffff:127.0.0.1` 与 `127.0.0.1` 视为同址），通配地址 `0.0.0.0`、`::ffff:0.0.0.0`、`::` 与任意地址均视为重叠。
- 关闭某入口后，依赖该入口的参数必须省略（显式传 `nil` 也报错）；`role: :server` 拒绝本表所有参数。
- HTTP 与 SOCKS 入站均无认证（`noauth`），HTTP 的 `udp` 固定为 `false`；TPROXY 入站启用 `followRedirect: true` 与 `streamSettings.sockopt.tproxy: "tproxy"`，网关转发、防火墙与策略路由须由系统配置另行管理。

### `:vless_reality` 协议参数

| 参数 | 类型 | 默认值 | 说明 |
| --- | --- | --- | --- |
| `server:` | `String` | **必填** | `[客户端]` 远端主机名或 IP（域名遵循 `server_name:` 规则，IPv6 不带方括号与区域标识）；远端端口由 `port:` 指定。 |
| `server_name:` | `String \| Array<String>` | `["www.iqiyi.com", "iqiyi.com"]` | 单个域名或非空域名数组（点分标签由 ASCII 字母/数字起止，内部可含 `-`）；服务端写入全部 `serverNames`，客户端取首项写入 `serverName`。 |
| `dest:` | `String` | `server_name` 首项 + `:443` | `[服务端]` Reality 回落目标，格式为 `主机:端口` 或 `[IP]:端口`（端口为无前导零十进制 `1..65535`）；默认值端口固定为 `443`，不随 `port:` 变化。 |
| `uuid:` | `String \| Array<String>` | 与 `uuid_secret:` 二选一**必填** | 明文十六进制 `8-4-4-4-12` UUID；服务端接受单个或非空数组，客户端仅接受单个字符串。 |
| `uuid_secret:` | `String \| Array<String>` | 与 `uuid:` 二选一**必填** | UUID 的 `.age` 密文路径。服务端接受单个或非空数组（每项生成一个用户），客户端仅接受单个路径。 |
| `private_key_secret:` | `String` | **必填** | `[服务端]` Reality 私钥对应的单个 `.age` 密文路径（禁止明文）。 |
| `public_key:` | `String` | 与 `public_key_secret:` 二选一**必填** | `[客户端]` 规范无填充 43 字符 Base64URL（解码 32 字节，末字符低两位为零，拒绝 `=`）。 |
| `public_key_secret:` | `String` | 与 `public_key:` 二选一**必填** | `[客户端]` Reality 公钥对应的单个 `.age` 密文路径。 |
| `short_id:` | `String \| Array<String>` | 未指定时：服务端 `[""]`，客户端 `""` | 长度 `0..16` 的偶数个十六进制字符；服务端接受单个或非空数组，客户端仅接受单个字符串。 |
| `short_id_secret:` | `String \| Array<String>` | 省略 | 与 `short_id:` 互斥的 `.age` 密文路径。服务端接受单个或非空数组，客户端仅接受单个路径。 |
| `fingerprint:` | `String` | `"chrome"` | `[客户端]` Reality 客户端指纹，非空且不含空白或控制字符。 |
| `flow:` | `:xtls_rprx_vision \| :none` | `:xtls_rprx_vision` | `:xtls_rprx_vision` 输出 `"flow": "xtls-rprx-vision"`；`:none` 省略服务端用户条目或客户端出站 `settings` 中的 `flow` 字段。 |

角色与凭据校验规则：

- 标有 `[服务端]` 或 `[客户端]` 的专属参数在非所属角色下严格拒绝，显式传 `nil` 也按非法传入报错。
- 判断明文与敏感项（`uuid` / `public_key` / `short_id`）互斥时，显式 `nil` 视为省略；接受数组的参数均按首次出现顺序去重。
- 密文参数支持相对 `.age` 路径和 `@/` 工作区路径。密文路径按解析后的路径去重。
- 模块通过 `secret(..., format: :json_string)` 引用仓库密文。构建期检查密文路径和 age 格式。目标端解密后校验 UTF-8、移除末尾连续 `\r`/`\n` 并转义写入 JSON，由 Xray 校验实际凭据。

<!-- #endregion params -->

## 受管资源与生效机制

### 受管资源

<!-- #region resources -->

| 资源 | 属主与权限 | 触发条件 | 说明 |
| --- | --- | --- | --- |
| `aur_packages` | — | `package:` 非 `nil`（默认 `"xray-bin"`） | 通过 AUR 安装 `xray-bin` 或 `xray`。 |
| `/etc/xray/config.json` | 继承目标机属性 | 始终声明 | 整份确定性 JSON 配置，关联选定的 Xray 包与 `xray.service`。包含敏感片段时预览隐藏内容。 |
| `systemd.enable "xray.service", restart_on: ["/etc/xray/config.json"]` | — | 始终声明 | 确保软件包自带的 `xray.service` 开机自启并运行；`/etc/xray/config.json` 内容变更后自动触发 `systemctl restart xray.service`。 |

普通客户端与 TPROXY 网关共用标签为 `proxy` 的 VLESS 出站。其 `outbounds[].settings` 直接包含远端 `address`、`port`、单个用户的 UUID `id` 和 `encryption: "none"`。默认添加 `flow: "xtls-rprx-vision"`，`flow: :none` 时省略该字段。Reality 出站使用 `server_name:` 首项和配置的公钥、指纹与 short ID。

<!-- #endregion resources -->

### 校验与生效

<!-- #region validation -->

- 服务端只登记 `:xray_server`。客户端只登记实际开启的本地入站，连接远端的 `port:` 不占用本机端口。显式指定的本地端口须与端口表的生效覆写和此前读取的值一致。
- 客户端的多个入站使用同号端口时，须先通过监听地址重叠检查。地址互不重叠时，这些入站均以 `shared: true` 登记。其他未声明共享的服务仍会与之冲突。
- **目标端落盘前校验（`validate:`）**：替换 `/etc/xray/config.json` 前，dotm 对同目录暂存文件执行 `["/bin/sh", "-ec", 'exec /usr/bin/xray run -test -format json -c stdin: < "$1"', "sh", "%s"]`（通过标准输入读取，绕过无 `.json` 后缀限制且不复制明文）。校验失败时原文件保持不变且不创建备份；含敏感片段时目标端自动屏蔽校验器的 stdout/stderr。
- **直接沿用包单元**：软件包自带的 `xray.service` 直接读取 `/etc/xray/config.json`。`xray-bin` 安装原始配置，当前打包权限为 `0644`。`xray` 未附带文件，缺少现成配置时按 `xray.service` 的有效身份推导。该包的单元默认使用 `-confdir /etc/xray/`，须避免在此目录内保留其他多余配置。
- **Arch 回归矩阵**固定为 `xray-bin 26.12.22-1` 与 `xray 26.11.9-1`。使用其他版本或 `package: nil` 自备程序时，目标机的 Xray 须支持平铺的 VLESS 出站 `settings`。上游 `v25.10.15` 的解析器已支持该格式。[`v25.10.15` 解析器源码](https://github.com/XTLS/Xray-core/blob/v25.10.15/infra/conf/vless.go#L199)
- **升级已有客户端**时沿用原 Ruby 声明和凭据执行 `dotm plan`、`dotm apply`，生成平铺配置。若当前 Xray 已支持平铺格式，先用新版 dotm 应用配置，再升级 Xray。若已升级到拒绝旧 `settings.vnext` 的 Xray，直接用新版 dotm 和原声明重新应用。预览将含凭据的配置更新标记为敏感变更。
- **敏感信息防泄漏红线**：含敏感片段时目标端自动屏蔽落盘前 `validate:` 校验器的原始 stdout/stderr，确保解密凭据与原始诊断绝不进入应用错误输出或 SQLite 状态库；重启动作通过 `systemd.enable` 内建 `restart_on:` 触发，不再执行重启前二次 `xray run -test`。失败后修正配置重新 `apply` 即可重试。
- Arch LiveCD 安装时仍用 `xray run -test` 检查暂存配置并屏蔽含凭据诊断。`restart_on:` 重启记为跳过，`xray.service` 开机加载。

<!-- #endregion validation -->

[落盘前校验](../target.md#writes) · [变更动作](../system-resources.md#actions) · [systemd 启停](../system-resources.md#systemd)

## 安全边界、备份与撤回

<!-- #region withdrawal -->

- **首次覆盖与敏感备份**：首次替换未受管文件时，dotm 在原目录留存 `.bak`（或顺延编号）备份。当生成的 `/etc/xray/config.json` 引用敏感项时，原 JSON 备份使用工作区 age 公钥加密。新建文件、内容未变、仅改属性或更新已受管文件均不产生首次覆盖备份。
- **撤回与恢复步骤**：
  1. **单项调整与取消**：修改节点或入站参数、或通过 `extra_config: { <key>: nil }` 取消继承的扩展段后重新 `apply`，将经落盘前校验后原子更新并重启服务。
  2. **撤回整个模块**：移除最后一条 `xray` 声明后，`/etc/xray/config.json` 进入受管文件删除候选（可保留、确认删除或延期），同时移除 `restart_on:` 变更触发；已有软件包与 `xray.service` 启用/运行状态需按需处理。
  3. **恢复接管前配置**：保留原目录 `.bak` 或编号备份。若备份已加密，用对应私钥通过 `dotm secret decrypt` 解密到受限的临时文件。用目标机现有的 Xray 运行 `/usr/bin/xray run -test -format json -c stdin:`，通过标准输入校验待恢复的 JSON。结束对应文件管理并校验通过后，再恢复配置及接管前的属主、属组与权限。
  4. **校验并重启服务**：使用 `/usr/bin/xray run -test -config /etc/xray/config.json` 校验无误后，执行 `systemctl restart xray.service` 验证运行状态。

<!-- #endregion withdrawal -->

[AUR `xray-bin` 打包脚本](https://github.com/archlinux/aur/blob/xray-bin/PKGBUILD) · [AUR `xray` 打包脚本](https://github.com/archlinux/aur/blob/xray/PKGBUILD) · [首次覆盖备份](../target.md#backups) · [受管文件撤回](../target.md#withdrawal) · [变更动作](../system-resources.md#actions)
