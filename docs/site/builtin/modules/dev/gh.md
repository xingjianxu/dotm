# `dev/gh` {#builtin-dev-gh}

安装 GitHub CLI，并把目标用户的 age 令牌部署到 `gh` 的原生登录文件。

<BuiltinMeta
  kind="Module"
  scope="user"
  call='use_module "dev/gh", ...'
  path="builtin/modules/dev/gh/module.rb"
  pkg="github-cli，配置校验用 python"
  pkg-source="official"
  validate="Python 离线检查"
  targets="~/.config/gh/hosts.yml · ~/.config/gh/config.yml"
/>

> [!NOTE]
> 用 `use_module "dev/gh"` 启用内置模块。工作区同名模块用 `use_module "@/dev/gh"` 引用。

## 快速示例

::: code-group

```ruby [hosts/workstation.rb]
default_user "alice"
age_key user: "alice"

use_module "dev/gh", credentials: {
  "github.com" => { username: "alice", token_secret: "gh.token" }
}
```

```yaml [生成的 hosts.yml]
# Managed by dotm (builtin/dev/gh)
{
  "github.com": {
    "oauth_token": "<目标端解密的令牌>",
    "user": "alice",
    "users": {
      "alice": {
        "oauth_token": "<目标端解密的令牌>"
      }
    }
  }
}
```

:::

## 参数参考

<!--@include: ../../../../spec/dev/gh.md#params-->

## 受管资源与生效机制

### 受管资源

<!--@include: ../../../../spec/dev/gh.md#resources-->

### 校验与生效

<!--@include: ../../../../spec/dev/gh.md#validation-->

[应用和预览](../../../usage.md) · [age 敏感配置](../../../secrets.md)

## 常见场景与协作

### 录入与轮换令牌

配置目标用户的 age 公钥后，在管理机运行 `dotm secret edit --host workstation --user alice gh.token`，录入令牌并保存。轮换时用同一命令更新条目，再运行 `dotm apply --host workstation`。 [age 密钥与录入流程](../../../secrets.md)

### 在一台机器配置多个站点

使用另一个站点键，例如 `github.example.org`，为它配置独立的用户名和令牌条目。以目标用户运行 `gh api --hostname github.example.org user` 可检查企业站点的登录身份。

### 调整 feature 预设

主机可以在 `for_user "alice"` 中显式替换 feature 给出的某个站点。填写完整的账号映射，其他站点继续沿用 feature 的声明。 [两个 feature 共用 module](../../../examples.md#shared-git-module)

## 安全边界、迁移与撤回

> [!WARNING]
> 声明第一个站点就会接管整个登录文件。应用前检查现有登录和配置目录，并确认可用的 age 私钥能够恢复原文件。

### 备份、撤回与恢复

<!--@include: ../../../../spec/dev/gh.md#withdrawal-->

## 相关页面

[内置配置单元](../../index.md) · [Git HTTPS 凭据](./git.md) · [age 敏感配置](../../../secrets.md) · [组合示例](../../../examples.md) · [权威规范](https://github.com/xingjianxu/dotm/blob/master/docs/spec/dev/gh.md)
