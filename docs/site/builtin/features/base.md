# `base` {#builtin-base}

为 Arch 主机配置主机名、时区和语言，为主账号配置 Fish 与 SSH 公钥登录。适合用同一套设置初始化多台主机。

<BuiltinMeta
  kind="Feature"
  scope="user"
  call='use_feature "builtin/base", hostname: ..., authorized_keys: ...'
  path="builtin/features/base/feature.rb"
  pkg="fish、openssh"
  pkg-source="official"
  validate="sshd -t · zoneinfo 与 glibc locale 校验"
  targets="主机名 · 时区与语言 · 主账号 · Fish · SSH 公钥与登录名单"
/>

> [!NOTE]
> 用 `use_feature "builtin/base"` 显式引用内置 feature。

## 快速示例

将公钥放在 `hosts/wks-lab/keys/ssh/xingjian.pub`，从主机入口读取。

::: code-group

```ruby [hosts/wks-lab.rb]
default_user "xingjian"

use_feature "builtin/base",
            hostname: "wks-lab",
            authorized_keys: resource_text("keys/ssh/xingjian.pub").strip
```

```text [生成的 SSH 服务端配置节选]
Port 22
AuthenticationMethods publickey
PasswordAuthentication no
AuthorizedKeysFile .ssh/authorized_keys
PermitRootLogin no
AllowUsers xingjian dotm-deploy
```

:::

## 参数参考

<!--@include: ../../../spec/base.md#params-->

## 受管资源与生效机制

### 受管资源

<!--@include: ../../../spec/base.md#resources-->

### 校验与生效

<!--@include: ../../../spec/base.md#validation-->

[系统设置模块](../modules/system/base.md) · [账号模块](../modules/system/users.md) · [SSH 服务端模块](../modules/network/sshd.md)

## 常见场景与协作

### 为另一台主机调整账号与语言

为 `alice` 使用不同的家目录、语言和端口，只允许该账号通过 SSH 登录。目录 `/srv/home` 由目标机事先提供。

```ruby
default_user "alice"

use_feature "builtin/base",
            hostname: "wks-dev",
            timezone: "Europe/Berlin",
            locale: "de_DE.UTF-8",
            uid: 1001,
            home: "/srv/home/alice",
            groups: "wheel",
            authorized_keys: [
              resource_text("keys/ssh/alice-laptop.pub").strip,
              resource_text("keys/ssh/alice-backup.pub").strip
            ],
            ssh_ports: 2222,
            ssh_extra_users: []
```

### 与 Shell feature 共用 Fish

`builtin/base` 可以和 `builtin/shell` 一起启用。它们为同一个用户汇总 Fish 配置。若两者提供不同的登录 shell 选项，可在主机入口裁决，同时补充需要的启动设置。

```ruby
default_user "alice"

use_feature "builtin/base",
            hostname: "wks-dev",
            authorized_keys: resource_text("keys/ssh/alice.pub").strip
use_feature "builtin/shell"
use_module "shell/fish", as_login_shell: false, env: { EDITOR: "nvim" }
```

### 让防火墙与 SSH 使用相同端口

在主机入口先声明 `port :sshd, 2222`，并在 feature 调用中省略 `ssh_ports:`。防火墙可用 `port(:sshd)` 引用同一个值。若 dotm 经 SSH 连接此主机，确认新端口可连接后同步调整发起端的 SSH 连接配置。

## 安全边界、迁移与撤回

> [!WARNING]
> 此 feature 接管完整的 `sshd_config` 和主账号的公钥文件，并限制允许登录的账号。远程应用前用 `dotm plan` 核对变更，确认管理通道所用账号在白名单中且有有效公钥，保留当前会话或控制台。默认放行的 `dotm-deploy` 也需要事先具备可用的账号和公钥。

### 备份、撤回与恢复

<!--@include: ../../../spec/base.md#withdrawal-->

## 相关页面

- [内置配置单元总览](../index.md)
- [系统设置](../modules/system/base.md)、[账号](../modules/system/users.md)、[Fish](../modules/shell/fish.md)、[SSH 用户配置](../modules/network/ssh.md)与 [SSH 服务端](../modules/network/sshd.md)
- [配置组合示例](../../examples.md)
- [Base feature 权威规范](https://github.com/xingjianxu/dotm/blob/master/docs/spec/base.md)
