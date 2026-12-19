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
  targets="50-dotm-sshd.local、fail2ban.service、reload-fail2ban"
/>

> [!NOTE]
> 用 `use_module "network/fail2ban"` 引用内置模块，用 `use_module "@/network/fail2ban"` 引用工作区的同名模块。

## 快速示例

::: code-group

```ruby [自动探测 SSH 端口]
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

### 使用固定 SSH 端口

SSH 用自定义配置文件或服务启动参数时，用 `sshd: { enabled: true, ports: 2222 }` 指定实际端口。显式端口会使用 Fail2Ban 包提供的服务启动和重载命令。变更时同时更新 SSH 监听声明与 jail 端口。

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
