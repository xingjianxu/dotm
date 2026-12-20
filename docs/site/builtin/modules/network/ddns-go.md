# `network/ddns-go` {#builtin-network-ddns-go}

在 Arch 主机上运行 ddns-go，将公网 IPv4 或 IPv6 地址同步到 Cloudflare。域名和取址方式由工作区声明。

<BuiltinMeta
  kind="Module"
  scope="system"
  call='use_module "network/ddns-go", updates: ...'
  path="builtin/modules/network/ddns-go/module.rb"
  pkg="ddns-go"
  pkg-source="aur"
  validate="jq"
  targets="/etc/ddns-go/config.yml · /etc/systemd/system/ddns-go.service.d/50-dotm-config.conf"
/>

> [!NOTE]
> 用 `use_module "network/ddns-go"` 引用内置模块。工作区的同名模块用 `use_module "@/network/ddns-go"` 引用。

## 快速示例

::: code-group

~~~ruby [hosts/home.rb]
use_module "network/ddns-go", updates: {
  home: {
    token_secret: "@/secrets/cloudflare.home.age",
    ipv4: { domains: "home.example.net" },
    ipv6: { domains: "home.example.net", interface: "wan0" }
  }
}
~~~

~~~json [生成配置节选]
{
  "name": "home",
  "ipv4": {
    "domains": ["home.example.net"],
    "enable": true,
    "gettype": "url",
    "url": "https://ip.3322.net/,https://myip.ipip.net/"
  },
  "ipv6": {
    "domains": ["home.example.net"],
    "enable": true,
    "gettype": "netInterface",
    "netinterface": "wan0"
  }
}
~~~

:::

## 参数参考

<!--@include: ../../../../spec/network/ddns-go.md#params-->

## 受管资源与生效机制

### 受管资源

<!--@include: ../../../../spec/network/ddns-go.md#resources-->

### 校验与生效

<!--@include: ../../../../spec/network/ddns-go.md#validation-->

[安装动作与重试](../../../ruby-api.md#action)

[落盘前校验](../../../ruby-api.md#file-validation) · [Arch 软件包管理](../../../troubleshooting.md#软件包与-aur-安装)

## 常见场景与协作

### 录入 Cloudflare Token

先为目标主机准备 age 密钥。在提示时输入 Token，随后预览并应用。

~~~bash
dotm secret edit secrets/cloudflare.home.age
dotm plan --host home --sudo
dotm apply --host home --sudo
~~~

[敏感配置与密钥初始化](../../../secrets.md)

### 指定自定义公网查询

在地址族配置中设置 `urls:` 可覆盖该地址族的默认列表。令自建 HTTPS 接口返回该地址族的公网 IP。设置多个地址时，ddns-go 按声明顺序查询。

### 多个 feature 协作

让每个 feature 声明独立的 `updates:` 条目。主机可替换其中一条，例如部署到只有 IPv4 的网络时移除该条目的 `ipv6:`，并保留原 Token 和 IPv4 声明。

## 安全边界、迁移与撤回

> [!WARNING]
> 检查是否有其他客户端在更新同一记录。若管理连接依赖该域名，应用前记录可直接连接的管理地址。

### 备份、撤回与恢复

<!--@include: ../../../../spec/network/ddns-go.md#withdrawal-->

## 相关页面

- [内置配置单元总览](../../index.md)
- [核心机制与安全保护](../../../how-it-works.md)
- [软件包、服务和动作的组合示例](../../../examples.md)
- [ddns-go 内置模块规范](https://github.com/xingjianxu/dotm/blob/master/docs/spec/network/ddns-go.md)

## 实际系统操作与产出文件

该模块（`scope :system`）安装 `ddns-go`（AUR）与 `jq`，以 `root:ddns-go`、`0640` 写入受管的 Cloudflare DDNS 配置 `/etc/ddns-go/config.yml`（JSON 格式，作为 YAML 1.2 子集由 ddns-go 解析），并写入 systemd drop-in（清除 `EnvironmentFile=`、强制非 root 运行并直接读取配置），启用并在变更时 `try-restart` `ddns-go.service`。

### 实际配置操作

- **软件包管理**：`package: "ddns-go"`（默认）时声明 `aur_packages "ddns-go"` 和 `packages "jq"`；传入 `package: nil` 时同时省略这两个包声明，并且 drop-in 中不再写入 `User=ddns-go`/`Group=ddns-go`（但 `validate:` 与 `ExecStartPre` 仍需要 `/usr/bin/jq`，运行账号必须非 root 且须属于 `ddns-go` 组以读取配置）。
- **目录与文件写入**：不显式创建目录或符号链接，始终以 `root:ddns-go`、`0640` 写入 `/etc/ddns-go/config.yml`（含解密后的 Cloudflare `secret` 与 `notallowwanaccess: true`；上游 `tmpfiles.d` 可能将其权限重置为 `0664`），并通过 `systemd.dropin` 写入 `/etc/systemd/system/ddns-go.service.d/50-dotm-config.conf`（清空 `EnvironmentFile=`，配置 `LimitCORE=0`、`StandardOutput=null`、`StandardError=null`，通过 `ExecStartPre` 检查非 root 与 `jq` 结构，并重写 `ExecStart=/usr/bin/ddns-go -noweb -f <interval> -c /etc/ddns-go/config.yml`）。
- **服务与系统命令 / 动作**：
  - `systemd.enable "ddns-go.service", try_restart_on: ["/etc/ddns-go/config.yml", "/etc/systemd/system/ddns-go.service.d/50-dotm-config.conf"]`：配置或 drop-in 内容变更后自动执行 `systemctl try-restart ddns-go.service`。
- **校验动作**：落盘前与服务启动前（`ExecStartPre`）均运行 `/usr/bin/jq --exit-status --raw-input --slurp <validate.jq>` 检查 JSON 体积（≤ 1 MiB）、字段白名单、`notallowwanaccess == true`、Cloudflare 密钥格式及 IPv4/IPv6 参数合法性。

### 产出文件与目录

| 路径 | 类型与权限 | 生成条件 | 用途与内容来源 |
| --- | --- | --- | --- |
| `/etc/ddns-go/config.yml` | 文件，`root:ddns-go`，`0640`（上游 `tmpfiles.d` 可能重置为 `0664`） | 始终 | Cloudflare DDNS 配置 JSON（YAML 1.2 子集，无注释头，由 `json_content` 生成，由服务直接读取） |
| `/etc/systemd/system/ddns-go.service.d/50-dotm-config.conf` | 文件（systemd drop-in） | 始终 | 绑定运行账号（默认包模式）、清除 `EnvironmentFile=`、脱敏限制、前置校验与 `-noweb` 启动命令 |

运行时副作用：`systemd.enable` 维护 `ddns-go.service` 启用符号链接；首次覆盖已有 `/etc/ddns-go/config.yml` 时 dotm 会留存加密备份。
