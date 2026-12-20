# `dev/gh` {#builtin-dev-gh}

安装 GitHub CLI，并把 age 令牌部署到目标用户的 `gh` 原生登录文件。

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

use_module "dev/gh", credentials: {
  "github.com" => { username: "alice", token_secret: "@/secrets/gh.token.age" }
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

初始化工作区 age 密钥后，在管理机运行 `dotm secret edit secrets/gh.token.age`，录入令牌并保存。轮换时用同一命令更新条目，再运行 `dotm apply --host workstation`。 [age 密钥与录入流程](../../../secrets.md)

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

## 实际系统操作与产出文件

该模块（`scope :user`）用于安装 `github-cli` 软件包，并在配置了 `credentials` 或 `extra_config` 时写入 `~/.config/gh/` 下的 YAML（JSON 语法子集）配置文件；不传可选参数时仅安装包，不创建目录或文件。

### 实际配置操作

- **软件包管理**：`package:` 非 `nil`（默认 `"github-cli"`）时，声明 `packages "github-cli"`；当存在有效 `credentials` 或 `extra_config` 时，追加声明 `packages "python"` 用于落盘前校验。传入 `package: nil` 时省略以上全部包声明。
- **目录与文件写入**：仅当合并后 `credentials` 或 `extra_config` 至少有一项非空时，以 `0700` 创建 `~/.config/gh`，并按需以 `0600` 写入带 `# Managed by dotm (builtin/dev/gh)` 注释头的 YAML 文件（正文由 `json_content` 生成，无符号链接）。`oauth_token` 通过 `secret(..., format: :json_string)` 填入顶层及 `users.<user>.oauth_token`。
- **服务与系统命令 / 动作**：无服务管理、无环境变量声明、无 `action`。
- **校验动作**：写入前执行只读校验 `/usr/bin/python -I -c <validate.py> <hosts|config> %s`——核对注释头、`hosts.yml` 中 `user`/`oauth_token`/`users` 一致性与字符合法性，以及 `config.yml` 中 `version == "1"` 且仅含 `editor`、`pager`、`browser` 字符串键。

### 产出文件与目录

| 路径 | 类型与权限 | 生成条件 | 用途与内容来源 |
| --- | --- | --- | --- |
| `~/.config/gh` | 目录，`0700`（目标用户） | 存在有效 `credentials` 或 `extra_config` | GitHub CLI 配置目录 |
| `~/.config/gh/hosts.yml` | 文件，`0600`（目标用户） | 合并后 `credentials` 非空 | 各站点登录账号与解密后的 `oauth_token` |
| `~/.config/gh/config.yml` | 文件，`0600`（目标用户） | 合并后 `extra_config` 非空 | 含 `version: "1"` 与 `editor`/`pager`/`browser` 设置 |

`validate.py` 为纯只读校验，无额外运行时副作用文件；首次覆盖已有文件时，dotm 会生成 `.bak` 备份（含令牌的 `hosts.yml` 使用加密备份）。
