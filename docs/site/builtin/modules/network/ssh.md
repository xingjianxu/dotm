# `network/ssh` {#builtin-network-ssh}

为 Arch 主机安装 OpenSSH，并配置所有本地用户可使用的 SSH 客户端别名和默认选项。

<BuiltinMeta
  kind="Module"
  scope="system"
  call='use_module "network/ssh", ...'
  path="builtin/modules/network/ssh/module.rb"
  pkg="openssh"
  pkg-source="official"
  validate="ssh -G -F"
  targets="/etc/ssh/ssh_config.d/50-dotm.conf"
/>

## 快速示例

::: code-group

```ruby [hosts/workstation.rb]
use_module "network/ssh",
  hosts: { build: { hostname: "build.example.org", user: "ci", port: 2222 } },
  extra_config: ["Host *", "  ServerAliveInterval 60"]
```

```ssh-config [系统配置片段]
# Managed by dotm (builtin/network/ssh)
Match originalhost build
  HostName build.example.org
  User ci
  Port 2222

Match all
Host *
  ServerAliveInterval 60

Match all
```

:::

## 参数参考

<!--@include: ../../../../spec/network/ssh.md#params-->

## 受管资源与生效机制

### 受管资源

<!--@include: ../../../../spec/network/ssh.md#resources-->

### 校验与生效

<!--@include: ../../../../spec/network/ssh.md#validation-->

## 常见场景与协作

### 安装客户端

仅写 `use_module "network/ssh"` 即可声明安装 OpenSSH。指定 `hosts:` 或 `extra_config:` 后生成系统配置片段。

### 为账号部署密钥

在工作区加密私钥后，用账号 DSL 引用密文。

```sh
dotm secret encrypt secrets/alice.age --from-file ~/.ssh/id_rsa
```

```ruby
default_user "alice", identity_secret: "@/secrets/alice.age"
```

默认写入 `~/.ssh/id_rsa`。部署到自定义路径时可在账号声明指定 `identity_file:`，并在相应系统别名中引用该路径。给其他账号部署密钥可用 [Ruby 账号 DSL](../../../ruby-api.md#account) 或 [`system/users`](../system/users.md)。

## 安全边界、迁移与撤回

> [!WARNING]
> 迁移管理连接前保留已有会话。旧版管理的 `~/.ssh/config` 会在撤回时进入删除候选。继续管理单个账号的配置时，在用户上下文用 `file` 声明该路径。将别名迁到系统模块后，先核对整机配置生效，再决定是否删除旧文件。

### 备份、撤回与恢复

<!--@include: ../../../../spec/network/ssh.md#withdrawal-->

## 相关页面

- [内置配置单元总览](../../index.md)
- [SSH 服务端](sshd.md) · [账号配置](../system/users.md) · [敏感配置](../../../secrets.md)
- [OpenSSH 组合示例](../../../examples.md#openssh-modules)
- [权威规范](https://github.com/xingjianxu/dotm/blob/master/docs/spec/network/ssh.md)
