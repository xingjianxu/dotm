# `network/easytier` {#builtin-network-easytier}

用 EasyTier 将 Arch 主机加入私有 VPN。每台主机可以固定虚拟 IPv4 地址，也可以让 EasyTier 分配地址。

<BuiltinMeta
  kind="Module"
  scope="system"
  call='use_module "network/easytier", ...'
  path="builtin/modules/network/easytier/module.rb"
  pkg="easytier-core"
  pkg-source="official"
  validate="easytier-core --check-config"
  targets="/etc/easytier/dotm.toml · /etc/systemd/system/easytier.service.d/50-dotm-config.conf"
/>

> [!NOTE]
> 用 `use_module "network/easytier"` 引用内置模块。工作区的同名模块通过 `use_module "@/network/easytier"` 引用。

## 快速示例

::: code-group

~~~ruby [hosts/office.rb]
use_module "network/easytier",
  network_name: "office-mesh",
  network_key_secret: "@/secrets/easytier.office.age",
  ipv4: "10.144.144.10/24",
  listeners: "tcp://192.0.2.10:11010"
~~~

~~~ruby [hosts/laptop.rb]
use_module "network/easytier",
  network_name: "office-mesh",
  network_key_secret: "@/secrets/easytier.office.age",
  ipv4: "10.144.144.11/24",
  peers: "tcp://192.0.2.10:11010"
~~~

:::

把 `192.0.2.10` 换成 `office` 主机上可供对等节点连接的地址。两个条目分别为目标机加密，录入相同的组网密钥。

## 参数参考

<!--@include: ../../../../spec/network/easytier.md#params-->

## 受管资源与生效机制

### 受管资源

<!--@include: ../../../../spec/network/easytier.md#resources-->

### 校验与生效

<!--@include: ../../../../spec/network/easytier.md#validation-->

[安装动作与重试](../../../ruby-api.md#action)

可用 `dotm plan --host office --sudo` 预览文件和服务变更，再用 `dotm apply --host office --sudo` 应用。[落盘前校验](../../../ruby-api.md#file-validation)

## 常见场景与协作

### 录入组网密钥

[初始化工作区 age 密钥](../../../secrets.md)后，录入一份组网密钥供 `office` 与 `laptop` 引用。

~~~bash
dotm secret edit secrets/easytier.office.age
~~~

[敏感配置与密钥初始化](../../../secrets.md)

### 让 EasyTier 分配地址

在接入侧省略 `ipv4:`，保留已确认可用的 `peers:`。应用后用 `ip -4 address` 核对虚拟网卡获得的地址，再从组网内的另一台主机验证连通。

## 安全边界、迁移与撤回

> [!WARNING]
> 接管或撤回 EasyTier 前保留独立 SSH 或控制台入口。先核对原有服务参数、监听地址、端口和管理路由，再重启服务。

### 备份、撤回与恢复

<!--@include: ../../../../spec/network/easytier.md#withdrawal-->

## 相关页面

- [内置配置单元总览](../../index.md)
- [核心机制与安全保护](../../../how-it-works.md)
- [软件包、服务和动作的组合示例](../../../examples.md)
- [EasyTier 内置模块规范](https://github.com/xingjianxu/dotm/blob/master/docs/spec/network/easytier.md)

## 实际系统操作与产出文件

该模块（`scope :system`）安装 `easytier-core`，以 `root:easytier`、`0640` 写入含网络密钥的 `/etc/easytier/dotm.toml`，并写入 systemd drop-in（直接读取配置并隔离日志/环境/RPC），启用并在变更时 `try-restart` `easytier.service`。

### 实际配置操作

- **软件包管理**：`package:` 非 `nil`（默认 `"easytier-core"`）时声明 `packages params[:package]`；传入 `package: nil` 时省略（目标机须预置 `easytier` 组）。无 AUR 包声明。
- **端口声明**：始终预留 `port(:easytier_rpc, reserve: 15888..15899)`；配置了 `listeners` 时额外声明 `port(:easytier, claim: ...)`。
- **目录与文件写入**：不显式创建目录或符号链接，始终以 `root:easytier`、`0640` 写入 `/etc/easytier/dotm.toml`（首行 `# Managed by dotm (builtin/network/easytier)`，含解密后的 `network_secret`、节点/监听、`[flags]` 与受控 `extra_config`），并通过 `systemd.dropin` 写入 `/etc/systemd/system/easytier.service.d/50-dotm-config.conf`（配置 `LimitCORE=0`、`StandardOutput=null`、`StandardError=null`、`ExecStartPre` 静默校验，以及用 `env -i` 清空环境变量后直接以 `--config-file /etc/easytier/dotm.toml` 启动 `easytier-core` 的 `ExecStart`）。
- **服务与系统命令 / 动作**：
  - `systemd.enable "easytier.service"`；
  - `action "restart-easytier"`（`watch: ["/etc/easytier/dotm.toml", "/etc/systemd/system/easytier.service.d/50-dotm-config.conf"]`，`on_install: :skip`），执行 `/usr/bin/systemctl try-restart easytier.service`。
- **校验动作**：落盘前与 `ExecStartPre` 均运行 `/bin/sh -ec` 拒绝空 `network_secret = ""` 并执行 `/usr/bin/easytier-core --check-config --config-file "$1"`（服务启动前重定向输出以防泄漏）。

### 产出文件与目录

| 路径 | 类型与权限 | 生成条件 | 用途与内容来源 |
| --- | --- | --- | --- |
| `/etc/easytier/dotm.toml` | 文件，`root:easytier`，`0640` | 始终 | EasyTier TOML 配置（含解密后的 `network_secret`，由 `easytier.service` 直接读取） |
| `/etc/systemd/system/easytier.service.d/50-dotm-config.conf` | 文件（systemd drop-in） | 始终 | 禁用日志/core dump/RPC、前置校验与 `env -i` 直接读配置的启动命令 |

运行时副作用：`systemd.enable` 维护 `easytier.service` 启用符号链接；首次覆盖已有 `/etc/easytier/dotm.toml` 时 dotm 会留存加密备份。
