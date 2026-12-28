# `network/ddns-go` 内置模块

## 定位与作用域

`network/ddns-go` 声明 `scope :system`。每台主机合并为一个 ddns-go 服务，服务内可用不同 Cloudflare Token 更新不同的域名。A 和 AAAA 记录分别声明取址方式。[内置模块解析与合并](../declarations.md#builtin) · [ddns-go](https://github.com/jeessy2/ddns-go)

~~~ruby
use_module "network/ddns-go", updates: {
  home: {
    token_secret: "@/secrets/cloudflare.home.age",
    ipv4: { domains: "home.example.net" },
    ipv6: { domains: "home.example.net", interface: "wan0" }
  }
}
~~~

## 参数与逃生舱

<!-- #region params -->

| 参数 | 类型 | 默认值 | 说明 |
| --- | --- | --- | --- |
| `updates:` | `Hash` | **必填** | **`by_key`** 按名称合并。多个 feature 可以添加不同条目。主机按同名整条覆盖，或沿用原键的拼写和类型以 `nil` 撤回。运行服务至少需要一条活动配置。 |
| `credentials:` | `Hash` | `{}` | **`by_key`** 将更新键映射为 API Token 密文路径。与 `updates:` 中对应键的拼写和类型须一致。可用 `nil` 撤回继承值。 |
| `package:` | `String \| nil` | `"ddns-go"` | 接受安装自 AUR 的 `"ddns-go"`。传 `nil` 跳过包声明，目标机须另行提供兼容的 `/usr/bin/ddns-go`、`ddns-go.service` 及其实际使用的账号和组，并提供 `/usr/bin/jq`。 |
| `extra_config:` | `Hash` | `{}` | **`by_key`** 仅开放 ddns-go 原生 `lang` 字段，值为语言标签字符串，例如 `"zh"`。同键 `nil` 撤回继承项。通过 `json_content` 合并到原生配置。 |

### 更新条目

条目名接受 1–64 个 ASCII 字母、数字、点、下划线或连字符，必须以字母或数字开头。大小写变体及同名的 String、Symbol 键不能同时出现。一个活动条目至少启用一个地址族，并从 `token_secret:` 或 `credentials:` 获得一个凭据。孤立的凭据和重复来源会报错。

| 参数 | 类型 | 默认值 | 说明 |
| --- | --- | --- | --- |
| `token_secret:` | `String` | 由 `credentials:` 提供 | API Token 的密文路径，支持相对 `.age` 路径或 `@/` 工作区路径。需限定 Token 至相关 zone 并授予 Zone Read 和 DNS Edit 权限。`credentials:` 的值遵循同一规则。 |
| `ipv4:` | `Hash \| nil` | `nil` | 启用 A 记录更新，子键见下。 |
| `ipv6:` | `Hash \| nil` | `nil` | 启用 AAAA 记录更新，子键见下。 |
| `ttl:` | `Symbol \| Integer` | `:auto` | Cloudflare TTL。指定整数时范围为 60–86400 秒。Cloudflare 代理记录使用 `:auto`。ddns-go 在创建记录或更新地址时发送 TTL。 |

### 地址族配置

| 参数 | 类型 | 默认值 | 说明 |
| --- | --- | --- | --- |
| `domains:` | `String \| Array<String>` | **必填** | 完整 ASCII 域名。国际化域名使用 Punycode。按首见顺序忽略大小写去重。同一地址族内，每个域名只能由一条更新配置管理。 |
| `urls:` | `String \| Array<String> \| nil` | 按地址族选择默认列表 | 使用一个或多个 HTTPS 地址获取 IP，按首见顺序去重并依次尝试。URL 不带凭据、片段或逗号。IPv4 默认先用公云 3322（`https://ip.3322.net/`），再用 IPIP.NET（`https://myip.ipip.net/`）。IPv6 默认 `https://api6.ipify.org`。 |
| `interface:` | `String \| nil` | `nil` | 改用本机网卡取址。接受最多 15 个 ASCII 字母、数字、点、下划线或连字符，必须以字母、数字或下划线开头。与 `urls:` 互斥。 |

公云 3322 要求同一出口 IP 的两次查询至少间隔 60 秒。多个更新条目或主机共用出口时，可通过 `urls:` 指定适合查询频率的端点，或改用网卡取址。[公云查询说明](https://www.pubyun.com/products/dyndns/api/)

使用自建查询服务时，确保端点及其重定向全程使用 HTTPS。ddns-go 使用上游 HTTP 客户端的默认重定向行为。

使用网卡时，ddns-go 按其取址规则选取地址。经 NAT 上网的 IPv4 主机通常应使用公网查询。当主机有多个 IPv6 地址时，部署前核对网卡上游选择的地址是否可从目标网络访问。ddns-go 根据公共后缀推断 zone，配置委派的子域时需核对这一结果。

<!-- #endregion params -->

## 受管资源与生效机制

### 受管资源

<!-- #region resources -->

| 资源 | 属主与权限 | 触发条件 | 说明 |
| --- | --- | --- | --- |
| AUR 包 `ddns-go` 与官方包 `jq` | — | 有活动更新且 `package:` 非 `nil` | 提供程序、非 root 单元和离线校验器。参考包为 `ddns-go 6.18.2-1`。 |
| `/etc/ddns-go/config.yml` | 继承目标机属性 | 有活动更新 | 原生配置采用 JSON 格式（YAML 1.2 子集），关联选定的 AUR 包及 `ddns-go.service`，含目标端解密的 Token 与 `notallowwanaccess: true`。 |
| `ddns-go.service` | AUR 包提供的 `ddns-go` 账号 | 有活动更新时启用，`dsl 2` 中显式撤回最后一条时停用 | 沿用包单元。启用时用 `try_restart_on:` 监听配置内容变更，触发 `systemctl try-restart`。 |

<!-- #endregion resources -->

### 校验与生效

<!-- #region validation -->

- **发起端**。Ruby 校验域名、来源、时间值、合并冲突及敏感项路径，使用 Core DSL 生成确定性配置。字段通过 feature 转发时保留密文来源。构建保持 `reusable: true`。
- **落盘前**。ddns-go 无离线校验参数。目标端使用 `jq` 检查最终结构、启用的地址族及 Bearer Token 字符串，并限制配置文件不超过 1 MiB。解密时按 JSON 字符串转义并移除尾随 CR/LF。失败时旧文件继续保留，本次不生成备份。Token 的权限和实际 DNS 更新须在运行时核验。
- **服务启动**。模块不再生成 `ddns-go.service.d` drop-in，完全沿用 AUR 软件包自带的 `ddns-go.service` 读取 `/etc/ddns-go/config.yml`（同步间隔、Web 监听与 `EnvironmentFile` 等均沿用包单元默认行为）。配置文件内固定写入 `notallowwanaccess: true` 拒绝外网访问 Web UI。AUR 包使用 `tmpfiles.d` 生成配置，当前规则设置 `root:ddns-go` 和 `0664`，允许其他本机用户读取文件。首次接管时应用继承实际属性。
- **应用与诊断**。敏感预览和落盘校验输出隐藏明文。运行期日志与诊断沿用包单元默认行为，可通过 systemd 查看服务状态与日志，并在 Cloudflare 核对记录实际地址。
- Arch LiveCD 安装时仍用 jq 校验暂存配置并持久化服务设置。重启动作记为跳过，服务开机读取配置。

<!-- #endregion validation -->

[落盘前校验](../target.md#writes) · [AUR 服务单元](https://raw.githubusercontent.com/archlinux/aur/ddns-go/ddns-go.service) · [AUR tmpfiles 规则](https://github.com/archlinux/aur/blob/ddns-go/ddns-go.tmpfiles) · [Cloudflare API](https://developers.cloudflare.com/api/dns/records/)

## 安全边界、备份与撤回

<!-- #region withdrawal -->

接管前检查系统和用户范围内是否有其他 ddns-go 实例在更新同一记录。用 `systemctl cat ddns-go.service` 检查实际加载的主单元和 drop-in，记录原服务参数和配置位置。首次覆盖已有的 `/etc/ddns-go/config.yml` 时，dotm 用工作区 age 公钥加密备份，并在应用结果报告路径。

1. **撤回单项**。删除对应条目和独立凭据，或以同键 `nil` 覆盖继承的更新和凭据，预览后应用。撤回一个地址族时替换整个条目，只保留所需的地址族。
2. **撤回模块**。在 `dsl 2` 中按同键撤回最后一条更新和凭据时，模块会停用服务。若直接移除整个调用，可在系统级 module 中声明 `systemd.disable "ddns-go.service"`，并应用停用计划。确认服务停止后，再接受配置文件的删除候选。包和 Cloudflare 的现有记录由管理员管理。
3. **恢复配置**。需要取回原文件时，用 `dotm secret decrypt` 写入受限的临时路径。核对原先的配置路径、文件权限和服务账号，再恢复配置与旧启动方式。若凭据仍用于服务，检查旧配置文件及目录权限后再启动。
4. **实机核验**。确认旧实例只运行一份，并在 Cloudflare 核对 A 和 AAAA 记录的实际值。通过动态域名连接目标机时，变更前保留可以直接访问的管理地址。

<!-- #endregion withdrawal -->

[敏感配置与备份](../secrets.md#secrets) · [删除候选](../target.md#withdrawal)
