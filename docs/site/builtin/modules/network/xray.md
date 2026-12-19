# `network/xray` {#builtin-network-xray}

`xray` 是系统级 Xray 配置模块，在 Arch Linux 上部署 VLESS + TCP + Reality（默认启用 XTLS Vision），支持服务端、本机 SOCKS/HTTP 客户端与透明代理（TPROXY）网关三种形态，统一管理 `/etc/xray/config.json`（`root:xray`、`0640`）、`age` 凭据注入与脱敏校验重启，沿用软件包自带的 `xray.service`。

<BuiltinMeta
  kind="Module"
  scope="system"
  call='use_module "network/xray", role: :server | :client, ...'
  path="builtin/modules/network/xray/module.rb"
  pkg="xray-bin"
  pkg-source="aur"
  validate="xray run -test (stdin)"
  targets="/etc/xray/config.json、xray.service、restart-xray"
/>

> [!NOTE]
> 用 `use_module "network/xray"` 启用内置模块。用 `use_module "@/network/xray"` 引用工作区里的同名模块。

## 快速示例

::: code-group

```ruby [服务端（hosts/edge.rb）]
default_user "ops"

use_module "network/xray",
           role: :server,
           uuid_secret: "@/secrets/xray.uuid.age",
           private_key_secret: "@/secrets/xray.private_key.age"
```

```ruby [普通客户端（features/xray-client.rb + hosts/desktop.rb）]
# features/xray-client.rb
use_module "network/xray",
           role: :client,
           server: "example.com",
           uuid_secret: "@/secrets/xray.uuid.age",
           public_key_secret: "@/secrets/xray.public_key.age"

# hosts/desktop.rb
default_user "ops"
use_feature "xray-client"
```

```ruby [网关 TPROXY 客户端（hosts/ros.rb）]
default_user "ops"

use_feature "xray-client"
use_module "network/xray",
           listen: "10.0.0.1",
           tproxy_port: 5200,
           tproxy_network: :tcp_udp
```

:::

> [!IMPORTANT]
> 默认软件包 `xray-bin` 来自 AUR：补装缺失的 AUR 包时，目标机须具备 `paru`、构建环境及非 root 构建账号（如示例中的 `ops` 或机器配置的 `aur_user`）非交互执行 `pacman` 的权限。应用前请先按 [录入主机 age 密钥与敏感项](#xray-age) 完成凭据录入。

## 参数参考

<!--@include: ../../../../spec/network/xray.md#params-->

## 受管资源与生效机制

### 受管资源

<!--@include: ../../../../spec/network/xray.md#resources-->

### 生成配置示例

```json [服务端 /etc/xray/config.json]
{
  "inbounds": [
    {
      "listen": "0.0.0.0",
      "port": 443,
      "protocol": "vless",
      "settings": {
        "clients": [{ "flow": "xtls-rprx-vision", "id": "<UUID>" }],
        "decryption": "none"
      },
      "sniffing": { "destOverride": ["http", "tls", "quic"], "enabled": true },
      "streamSettings": {
        "network": "tcp",
        "realitySettings": {
          "dest": "www.iqiyi.com:443",
          "privateKey": "<Reality 私钥>",
          "serverNames": ["www.iqiyi.com", "iqiyi.com"],
          "shortIds": [""]
        },
        "security": "reality"
      }
    }
  ],
  "log": { "loglevel": "warning" },
  "outbounds": [{ "protocol": "freedom", "settings": {}, "tag": "direct" }]
}
```

客户端模式下，HTTP（`udp: false`）与 SOCKS 入站均使用 `noauth`；VLESS 出站标签为 `proxy`，其 `vnext` 写入远端地址、端口与单用户（`encryption: "none"`），Reality 出站使用 `server_name` 首项及配置的公钥、指纹与 short ID。

### 校验与生效

<!--@include: ../../../../spec/network/xray.md#validation-->

[安装动作与重试](../../../ruby-api.md#action)

落盘前校验与 JSON 字符串敏感占位详见 [落盘前校验参数](../../../ruby-api.md#file-validation) · [JSON 字符串敏感项](../../../ruby-api.md#json-string-secret)。

## 常见场景与协作

### 1. 录入工作区敏感项 {#xray-age}

[初始化工作区 age 密钥](../../../secrets.md)后，在管理机录入 Xray UUID 及一对 Reality 密钥。各主机按名称引用同一条 UUID。服务端引用 Reality 私钥，客户端引用配对公钥。

```bash
dotm secret set secrets/xray.uuid.age --from-file /path/to/uuid.txt
dotm secret set secrets/xray.private_key.age --from-file /path/to/reality-private.txt
dotm secret set secrets/xray.public_key.age --from-file /path/to/reality-public.txt
```

随后可从管理机批量预览与部署：

```bash
dotm plan --host edge --host desktop --host ros --sudo
dotm apply --host edge --host desktop --host ros --sudo
```

完整密钥轮换与解密流程见 [敏感配置与密钥管理](../../../secrets.md)。

### 2. Feature 复用与 `extra_config:` 增量扩展

将公共节点声明放在 `features/xray-client.rb` 后，桌面主机直接复用（默认监听 `127.0.0.1:6464` SOCKS 与 `127.0.0.1:6465` HTTP）；网关主机只需补充监听地址与 TPROXY 参数，或通过 `extra_config:` 追加统计与日志选项：

```ruby
# hosts/ros.rb
default_user "ops"

use_feature "xray-client"
use_module "network/xray",
           listen: "10.0.0.1",
           tproxy_port: 5200,
           tproxy_network: :tcp_udp,
           extra_config: { stats: {}, log: { dnsLog: false } }
```

## 安全边界、迁移与撤回

> [!WARNING]
> HTTP 与 SOCKS 入站不设认证：当 `listen:` 指向局域网地址（如网关 `10.0.0.1`）时，请务必配合系统防火墙限制可访问来源。首次覆盖已有 `/etc/xray/config.json` 时，核对应用结果中的原位备份路径。

### 备份、撤回与恢复

<!--@include: ../../../../spec/network/xray.md#withdrawal-->

首次覆盖备份与受管文件撤回机制详见 [核心机制与安全保护](../../../how-it-works.md)。

## 相关页面

- [内置配置单元总览](../../index.md)
- [常见场景与示例：服务端、桌面和网关组合部署](../../../examples.md#xray-module)
- [敏感配置与密钥管理](../../../secrets.md)
- [Ruby DSL：JSON 字符串敏感项](../../../ruby-api.md#json-string-secret)
- [`xray` 内置模块规范（GitHub）](https://github.com/xingjianxu/dotm/blob/master/docs/spec/network/xray.md)

## 实际系统操作与产出文件

该模块（`scope :system`）从 AUR 安装 Xray（默认 `xray-bin`），直接以 `root:xray`、`0640` 写入含 VLESS+REALITY 凭据的 `/etc/xray/config.json`，沿用软件包自带的 `xray.service`（`User=xray`），启用并在变更时脱敏校验后重启服务。

### 实际配置操作

- **软件包管理**：`package:` 非 `nil`（默认 `"xray-bin"`，可选 `"xray"`）时声明 `aur_packages params[:package]`（注意使用 AUR 而非官方 pacman 仓库）；传入 `package: nil` 时省略（目标机须已有 `/usr/bin/xray`、`xray` 组与 `xray.service`）。
- **端口声明**：`:server` 角色声明 `port(:xray_server, ...)`（默认 `443`）；`:client` 角色按需声明 `port(:xray_socks, default: 6464)`、`port(:xray_http, default: 6465)` 与 `port(:xray_tproxy, claim: ...)`。
- **目录与文件写入**：不显式创建目录、符号链接或 systemd drop-in，始终以 `root:xray`、`0640` 写入 `/etc/xray/config.json`（无注释头，由 `json_content` 生成，含 `secret(..., format: :json_string)` 嵌入的私钥/UUID/shortId 及深合并后的 `extra_config`）。若选用 `package: "xray"`（其单元默认使用 `-confdir /etc/xray/`），须避免在 `/etc/xray/` 保留其他多余的配置文件。
- **服务与系统命令 / 动作**：
  - 始终声明 `systemd.enable "xray.service"`；
  - 声明 `action "restart-xray"`（`watch: ["/etc/xray/config.json"]`，`on_install: :skip`），先静默执行 `/usr/bin/xray run -test -config /etc/xray/config.json`（失败时仅输出脱敏错误信息），通过后执行 `/usr/bin/systemctl restart xray.service`（使用 `restart`）。
- **校验动作**：落盘前运行 `/bin/sh -ec 'exec /usr/bin/xray run -test -format json -c stdin: < "$1"' sh %s`；`restart-xray` 同样执行脱敏后的配置测试，避免凭据进入日志。

### 产出文件与目录

| 路径 | 类型与权限 | 生成条件 | 用途与内容来源 |
| --- | --- | --- | --- |
| `/etc/xray/config.json` | 文件，`root:xray`，`0640` | 始终 | Xray 完整 JSON 配置（含解密后的 VLESS/REALITY 凭据，由包自带 `xray.service` 直接读取） |

运行时副作用：`systemd.enable` 维护 `xray.service` 启用符号链接；首次覆盖已有 `/etc/xray/config.json` 时 dotm 会留存加密备份。
