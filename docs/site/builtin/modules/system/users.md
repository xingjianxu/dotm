# `system/users` {#builtin-system-users}

在同一处声明 Arch 主机的本地账号、附加组、登录 shell 和 linger。可用主机级 age 敏感项设置密码哈希。

<BuiltinMeta
  kind="Module"
  scope="system"
  call='use_module "system/users", users: { ... }'
  path="builtin/modules/system/users/module.rb"
  pkg="Arch 系统基线"
  pkg-source="none"
  validate="本地账号库、组存在性、UID 冲突与 crypt 哈希"
  targets="/etc/passwd · /etc/group · /etc/shadow · logind linger"
/>

> [!NOTE]
> 用 `use_module "system/users"` 启用内置模块。工作区同名模块用 `use_module "@/system/users"` 引用。

## 快速示例

::: code-group

```ruby [管理员账号]
use_module "system/users", users: {
  "alice" => { comment: "Alice", groups: "wheel", shell: "/usr/bin/bash" }
}
```

```ruby [服务系统账号]
use_module "system/users", users: {
  "reportd" => { system: true, home: "/var/lib/reportd", shell: :nologin }
}
```

```ruby [用 age 设置密码哈希]
age_key

use_module "system/users", users: {
  "alice" => { password_hash_secret: "alice.password_hash" }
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

### 用 age 录入密码哈希

先在目标机准备主机密钥，并把公钥放到 `hosts/lab/keys/host.pub`。在主机入口写入上面的 age 示例，再从工作区运行参数参考中的哈希录入命令。之后运行预览，检查 `alice` 的密码是否列为待更新。[主机密钥与敏感项](../../../secrets.md)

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
- [敏感配置与密钥管理](../../../secrets.md)
- [Ruby DSL 参考](../../../ruby-api.md#account)
- [权威规范](https://github.com/xingjianxu/dotm/blob/master/docs/spec/system/users.md)
