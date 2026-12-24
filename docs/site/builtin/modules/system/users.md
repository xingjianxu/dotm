# `system/users` {#builtin-system-users}

在同一处声明 Arch 主机的本地账号、附加组、登录 shell、linger 和免密 sudo。可直接传入 Linux `crypt(3)` 密码哈希。

<BuiltinMeta
  kind="Module"
  scope="system"
  call='use_module "system/users", users: { ... }'
  path="builtin/modules/system/users/module.rb"
  pkg="无"
  pkg-source="none"
  validate="本地账号库、组存在性、UID 冲突与 crypt 哈希"
  targets="~/.ssh/id_rsa · ~/.ssh/authorized_keys"
/>


## 快速示例

::: code-group

```ruby [管理员账号]
use_module "system/users", users: {
  "alice" => { comment: "Alice", groups: "wheel", shell: "/usr/bin/bash" }
}
```

```ruby [免密 sudo]
use_module "system/users", users: {
  "ops" => { nopasswd: true }
}
```

```ruby [服务系统账号]
use_module "system/users", users: {
  "reportd" => { system: true, home: "/var/lib/reportd", shell: :nologin }
}
```

```ruby [设置密码哈希]
use_module "system/users", users: {
  "alice" => { password_hash: '$y$j9T$...' }
}
```

:::

## 参数参考

<!--@include: ../../../../spec/system/users.md#params-->

## 受管资源与生效机制

### 受管资源

<!--@include: ../../../../spec/system/users.md#resources-->

### 校验与生效

<!--@include: ../../../../spec/system/users.md#validation-->

先用 `dotm plan --host lab` 核对待创建的账号和属性差异，再用 `dotm apply --host lab` 部署。[预览与应用](../../../usage.md)

## 常见场景与协作

### 部署账号 SSH 密钥

```ruby
use_module "system/users", users: {
  "alice" => { identity_secret: "@/secrets/alice.age", authorized_keys_files: "keys/ssh/alice.pub" }
}
```

私钥默认部署到 `~/.ssh/id_rsa`。声明前用 `dotm secret encrypt` 录入密文。[敏感配置](../../../secrets.md) · [账号 DSL](../../../ruby-api.md#account)

### 生成并填写密码哈希

在发起端用参数参考中的命令生成不含尾部换行的 `crypt(3)` 哈希，用单引号填入账号条目的 `password_hash:`。运行预览，检查 `alice` 的密码是否列为待更新（输出保持脱敏）。公开仓库直接保存密码哈希存在离线破解风险，请妥善控制仓库访问权限。

### 让多个 feature 管理账号，由主机裁决

例如终端 feature 声明 `alice`，报表 feature 声明 `reportd`，两条用户记录可并存。以下主机入口为 Alice 只保留 `wheel` 附加组，并撤回报表账号的继承声明。若要让手工添加的组继续保留，改用 `:append`，用 `remove_groups:` 点名移除项。

```ruby
use_feature "workstation"
use_feature "reports"

use_module "system/users", users: {
  "alice" => { comment: "Alice", groups_mode: :exact, groups: ["wheel"] },
  "reportd" => nil
}
```

### 为管理员配置 Fish 与 sudo

把 Alice 加入 `wheel`，由 Fish 模块安装并设置登录 shell，由 sudo 模块授予该组权限。先为 Alice 准备登录凭据，并在新会话中验证 sudo。

```ruby
use_module "system/users", users: { "alice" => { groups: "wheel" } }
for_user("alice") do
  use_module "shell/fish", as_login_shell: true
end
use_module "system/sudo", rules: {
  wheel: { group: "wheel", commands: :all }
}
```

## 安全边界、迁移与撤回

> [!WARNING]
> 更改管理员的登录 shell、密码或附加组时，保留当前管理会话和另一条可用的控制台或 sudo 通道。

### 备份、撤回与恢复

<!--@include: ../../../../spec/system/users.md#withdrawal-->

## 相关页面

- [内置配置单元](../../index.md)
- [`system/sudo`](./sudo.md)
- [`shell/fish`](../shell/fish.md)
- [Ruby DSL 参考](../../../ruby-api.md#account)
- [权威规范](https://github.com/xingjianxu/dotm/blob/master/docs/spec/system/users.md)

## 实际系统操作与产出文件

该模块（`scope :system`）通过 dotm 内置的 `account` 与 `login_shell` 资源原语管理账号与登录属性。账号免密规则由 `account` 统一管理。默认 `users: {}` 时不产生任何操作。

### 实际配置操作

- **软件包管理**：账号免密授权由 `account` 声明官方 `sudo` 软件包。
- **文件与目录写入**：不直接声明任何配置文件、目录或符号链接。
- **账号与登录 shell 操作**：对 `users` 中每个非 `nil` 条目（按用户名排序）：
  - 声明 `account(name, ...)`，转交账号属性、`password_hash:` 与 `nopasswd:`。当 `shell: :nologin` 时设置 `nologin: true`。
  - 当条目显式包含 `shell:` 键且值不是 `:nologin` 时，额外声明 `for_user(name) { login_shell(shell, on_withdrawal: withdrawal) }`（显式传 `shell: nil` 也会调用 `login_shell(nil)`）。
- **服务与系统命令 / 动作**：模块自身不直接声明 `systemd` 或 `action`；底层账号管理与登录 shell 变更由目标端执行器通过系统账号工具完成。
- **校验动作**：无文件级 `validate:`。

### 产出文件与目录

该模块不直接写入任何受管配置文件或目录。目标端执行 `account` 与 `login_shell` 原语时，会按系统机制产生以下副作用变更：

- 系统账号与组数据库更新（如 `/etc/passwd`、`/etc/shadow`、`/etc/group`、`/etc/gshadow` 中对应条目）；
- 启用 `create_home` 或 `move_home` 时由系统创建或迁移对应家目录（默认 `/home/<name>`）；
- 启用 `linger` 时由 systemd-logind 在 `/var/lib/systemd/linger/<name>` 维护对应状态标记。
