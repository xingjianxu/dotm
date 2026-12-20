# `network/fail2ban` {#builtin-network-fail2ban}

在 Arch Linux 安装和运行 Fail2Ban。显式启用 SSH jail 后，它读取 sshd 的 journal，并用 nftables 封禁配置的 SSH TCP 端口。

<BuiltinMeta
  kind="Module"
  scope="system"
  call='use_module "network/fail2ban", sshd: { enabled: true }'
  path="builtin/modules/network/fail2ban/module.rb"
  pkg="fail2ban，启用 SSH jail 时另装 nftables"
  pkg-source="official"
  validate="fail2ban-client -t"
  targets="/etc/fail2ban/jail.d/50-dotm-sshd.local"
/>

> [!NOTE]
> 用 `use_module "network/fail2ban"` 引用内置模块，用 `use_module "@/network/fail2ban"` 引用工作区的同名模块。

## 快速示例

::: code-group

```ruby [默认联动 :sshd 端口表]
use_module "network/fail2ban", sshd: {
  enabled: true,
  ignore_ips: ["192.0.2.10", "2001:db8:1::/64"]
}
```

```ruby [显式指定 SSH 端口]
use_module "network/fail2ban", sshd: {
  enabled: true,
  ports: [22, 2222],
  ignore_ips: "192.0.2.10"
}
```

:::

## 参数参考

<!--@include: ../../../../spec/network/fail2ban.md#params-->

## 受管资源与生效机制

### 受管资源

<!--@include: ../../../../spec/network/fail2ban.md#resources-->

### 校验与生效

<!--@include: ../../../../spec/network/fail2ban.md#validation-->

[安装动作与重试](../../../ruby-api.md#action)

查看 [落盘前校验参数](../../../ruby-api.md#file-validation)了解失败时的处理方式。

## 常见场景与协作

### 由 dotm 管理 SSH 监听

```ruby
use_module "network/sshd", ports: [22, 2222]
use_module "network/fail2ban", sshd: {
  enabled: true,
  ignore_ips: "192.0.2.10"
}
```

在目标端执行 `sudo fail2ban-client status sshd` 查看 jail 状态。触发过封禁后，可用 `sudo nft list table inet f2b-table` 核对匹配端口和被封禁的地址。

### 固定 SSH 端口或未受管的 sshd

当 SSH 服务通过未受管的配置文件或启动参数监听非 `22` 端口，或者只需保护部分端口时，用 `sshd: { enabled: true, ports: 2222 }` 指定实际端口。变更时同时更新 SSH 监听声明与 jail 端口。

### 由 feature 提供管理地址

可在 feature 中设置 `sshd: { ignore_ips: "192.0.2.10" }`，由主机用 `sshd: { enabled: true, ports: 2222 }` 启用并覆盖端口。两个引用汇总到同一个系统实例。

## 安全边界、迁移与撤回

> [!WARNING]
> 远程启用 SSH 封禁前，先豁免部署和管理地址，保留现有会话或控制台。应用后再用新会话确认连接。

### 备份、撤回与恢复

<!--@include: ../../../../spec/network/fail2ban.md#withdrawal-->

## 相关页面

- [内置配置单元](../../index.md)
- [OpenSSH 服务端](./sshd.md)
- [从声明到应用](../../../examples.md#openssh-modules)
- [Fail2Ban 权威规范](https://github.com/xingjianxu/dotm/blob/master/docs/spec/network/fail2ban.md)

## 实际系统操作与产出文件

该模块（`scope :system`）安装 `fail2ban`（启用 `sshd` 防护时同时安装 `nftables`），启用原生 `fail2ban.service`，并在显式声明 `sshd[:enabled]`（`true` 或 `false`）时写入 SSH jail 配置。仅调用默认参数（`sshd: {}`）时只安装 `fail2ban` 并启用服务，不写任何配置文件，也不激活 `:sshd` 端口。

### 实际配置操作

- **软件包管理**：`package:` 非 `nil`（默认 `"fail2ban"`）时声明 `packages "fail2ban"`，且仅当 `sshd[:enabled] == true` 时追加 `packages "nftables"`；传入 `package: nil` 时同时省略两者。
- **目录与文件写入**：不显式创建目录、systemd drop-in、辅助脚本或符号链接，仅当 `sshd[:enabled]` 非 `nil` 时以 `root:root`、`0644` 写入 `/etc/fail2ban/jail.d/50-dotm-sshd.local`。
- **服务与系统命令 / 动作**：
  - 始终声明 `systemd.enable "fail2ban.service"`（即使 `sshd: {}`）；
  - 仅当 `sshd[:enabled]` 非 `nil` 时声明 `action "reload-fail2ban"`（`on_install: :skip`），仅监听 jail 文件，内联运行 `jail.sh reload`（校验实机配置、等待 `fail2ban-client ping`、执行 `fail2ban-client reload --restart --if-exists sshd`）。
- **校验动作**：jail 文件落盘前内联运行 `jail.sh validate %s`——在临时目录 `/tmp/.dotm-fail2ban.XXXXXXXX` 复制 `/etc/fail2ban/.`，启用时要求 `/usr/bin/nft` 可执行，将候选 jail 覆盖至临时树后执行 `/usr/bin/fail2ban-client -c "$tree" -t`（退出时清理临时目录）。

### 产出文件与目录

| 路径 | 类型与权限 | 生成条件 | 用途与内容来源 |
| --- | --- | --- | --- |
| `/etc/fail2ban/jail.d/50-dotm-sshd.local` | 文件，`root:root`，`0644` | `sshd[:enabled]` 为 `true` 或 `false` | `sshd` jail 规则（使用 systemd backend 与 `nftables` action，或写入 `enabled = false`） |

运行时副作用：`systemd.enable` 维护 `fail2ban.service` 启用符号链接；Fail2Ban 自身运行期会按 nftables action 动态维护防火墙表与封禁集合。首次覆盖已有受管文件时 dotm 会留存 `.bak` 备份。
