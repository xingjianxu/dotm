# `system/sudo` {#builtin-system-sudo}

`sudo` 是系统级 sudoers 规则管理模块，负责安装 Arch 官方 `sudo` 软件包并管理 `/etc/sudoers.d/50-<dropin>` 规则文件。多个 `feature` 可各自声明所需权限与默认项，由主机入口汇总、覆盖或撤回，并在落盘前用目标机 `visudo -cf` 校验。

<BuiltinMeta
  kind="Module"
  scope="system"
  call='use_module "system/sudo", ...'
  path="builtin/modules/system/sudo/module.rb"
  pkg="sudo"
  pkg-source="official"
  validate="visudo -cf %s"
  targets="/etc/sudoers.d、/etc/sudoers.d/50-<dropin>"
/>

> [!NOTE]
> 用 `use_module "system/sudo"` 启用内置模块。用 `use_module "@/system/sudo"` 引用工作区里的同名模块。

## 快速示例

::: code-group

```ruby [wheel 组免密（hosts/lab.rb）]
default_user "alice"

use_module "system/sudo",
           extra_config: "Defaults lecture=never",
           rules: {
             wheel: { group: "wheel", nopasswd: true, commands: :all }
           }
```

```text [生成的 /etc/sudoers.d/50-dotm]
# Managed by dotm (builtin/system/sudo)
%wheel ALL=(ALL:ALL) NOPASSWD: ALL
Defaults lecture=never
```

```ruby [自定义文件名并限定命令]
use_module "system/sudo",
           dropin: "admin",
           rules: {
             ssh_status: {
               group: "ops",
               run_as: "root",
               commands: { path: "/usr/bin/systemctl", args: ["status", "sshd.service"] }
             }
           }
```

:::

> [!TIP]
> 规则作用于目标机上已属于对应用户组的账号，用户及其组成员关系（例如 `wheel`、`ops`）需另行配置。

## 参数参考

<!--@include: ../../../../spec/system/sudo.md#params-->

## 受管资源与生效机制

### 受管资源

<!--@include: ../../../../spec/system/sudo.md#resources-->

### 生成配置示例

模块按固定确定性顺序生成 `/etc/sudoers.d/50-<dropin>`：首行为注释头 `# Managed by dotm (builtin/system/sudo)`，随后依次输出按小写键名排序的 `defaults:`、按 `[priority, 小写规则键]` 升序排列的 `rules:`，最后追加 `extra_config:`：

```text
# Managed by dotm (builtin/system/sudo)
Defaults env_keep += "EDITOR"
Defaults timestamp_timeout=5
Defaults use_pty
%ops ALL=(root) /usr/bin/systemctl status sshd.service
Defaults lecture=never
```

### 校验与生效

<!--@include: ../../../../spec/system/sudo.md#validation-->

落盘前校验机制详见 [Ruby DSL：落盘前校验参数](../../../ruby-api.md#file-validation)，远程提权与 AUR 构建账号准备见 [安装与部署](../../../usage.md)。

## 常见场景与协作

### 1. 多个 Feature 协作与主机裁决

为每条授权选择稳定的规则键，不同 feature 提供的规则和默认项可自动并存；在主机入口覆盖或取消继承项时，沿用原声明的键类型与拼写：

```ruby
# features/ssh-ops.rb
use_module "system/sudo", rules: {
  ssh_status: {
    group: "ops",
    run_as: "root",
    commands: [{ path: "/usr/bin/systemctl", args: ["status", "sshd.service"] }]
  }
}

# features/maintenance.rb
use_module "system/sudo", defaults: { use_pty: true, timestamp_timeout: 10 }

# hosts/lab.rb
use_feature "ssh-ops"
use_feature "maintenance"
use_module "system/sudo",
           rules: { ssh_status: nil },
           defaults: { timestamp_timeout: 5 }
```

该主机取消了 `ssh_status`，保留 `use_pty`，并将 `timestamp_timeout` 调整为 `5`。规则全部取消后，规则文件仍由模块继续接管。

### 2. 远程预览、应用与核验

从管理机预览并应用到远程主机：

```bash
dotm plan --host lab --sudo
dotm apply --host lab --sudo
```

应用完成后，可在目标机用目标账号运行 `sudo -n -l` 检查当前生效授权。若同一主机同时声明了 `aur_packages`，请另行准备 `paru` 与非 root 构建账号，并确认其具备所需的包安装授权。

## 安全边界、迁移与撤回

> [!WARNING]
> 远程变更 sudo 规则或修改 `dropin:` 前，请务必保留主机控制台或独立的提权授权，确保更新后仍可执行 `dotm apply --sudo`。另请确认目标机 `/etc/sudoers` 已启用 `@includedir /etc/sudoers.d`。

### 备份、撤回与恢复

<!--@include: ../../../../spec/system/sudo.md#withdrawal-->

首次覆盖备份与受管文件撤回机制详见 [核心机制与安全保护](../../../how-it-works.md)。

## 相关页面

- [内置配置单元总览](../../index.md)
- [安装与部署（远程提权与 AUR 构建账号）](../../../usage.md)
- [Ruby DSL：落盘前校验参数](../../../ruby-api.md#file-validation)
- [常见场景与示例：为运维组声明 sudo 权限](../../../examples.md#sudo-module)
- [`sudo` 内置模块规范（GitHub）](https://github.com/xingjianxu/dotm/blob/master/docs/spec/system/sudo.md)
