# `dev` {#builtin-dev}

为目标用户准备 Rust、JavaScript 和常用开发工具。可以在同一处设置 Git 提交身份、别名以及 GitHub CLI 的选项和登录凭据。

<BuiltinMeta
  kind="Feature"
  scope="user"
  call='use_feature "builtin/dev", ...'
  path="builtin/features/dev/feature.rb"
  pkg="rustup、base-devel、python、nodejs、npm、typescript、typescript-language-server、node-gyp、gcc、make、biome、pnpm、git、github-cli、cmake、ninja、just、jq、shellcheck、shfmt、uv"
  pkg-source="official"
  :modules="['dev/gh', 'dev/git', 'dev/js', 'dev/rust', 'dev/tools']"
  validate="Git 与 Python 离线检查"
  targets="~/.config/dotm/rust-toolchains.json · ~/.cargo/config.toml · ~/.gitconfig · ~/.git-credentials · ~/.config/gh/hosts.yml · ~/.config/gh/config.yml"
/>

## 快速示例

::: code-group

```ruby [默认安装]
default_user "alice"
use_feature "builtin/dev"
```

```ruby [配置 Git 和 gh]
default_user "alice"
use_feature "builtin/dev",
  git: {
    name: "Alice", email: "alice@example.com",
    default_branch: "main", aliases: { st: "status" }
  },
  gh: { extra_config: { editor: "vim", pager: "less" } }
```

```console [核对配置]
$ git config --global user.email
alice@example.com
$ git config --global alias.st
status
$ gh config get editor
vim
```

:::

默认安装保留已有的 Git 和 gh 配置。Rust 默认使用清华 TUNA 镜像并管理 `~/.cargo/config.toml`。首次应用前，用 `dotm plan` 核对文件变更和待安装的包。

## 参数参考

<!--@include: ../../../spec/dev.md#params-->

各组的完整选项见 [gh](../modules/dev/gh.md#参数参考)、[Git](../modules/dev/git.md#参数参考)、[JS](../modules/dev/js.md#参数参考) 、[Rust](../modules/dev/rust.md#参数参考)和[开发附加工具](../modules/dev/tools.md#参数参考)。

## 受管资源与生效机制

### 受管资源

<!--@include: ../../../spec/dev.md#resources-->

### 校验与生效

<!--@include: ../../../spec/dev.md#validation-->

[预览与应用](../../usage.md) · [模块参数合并](../../ruby-api.md#reuse-configuration)

## 常见场景与协作

### 为 GitHub CLI 配置登录

在 `hosts/workstation.rb` 为目标用户引用工作区敏感项。已有 `dev` 调用时，把下面的 `gh:` 选项合入该调用。

```ruby
default_user "alice"

use_feature "builtin/dev",
  gh: {
    credentials: {
      "github.com" => { username: "alice", token_secret: "@/secrets/gh.token.age" }
    },
    extra_config: { editor: "vim" }
  }
```

准备好[工作区密钥](../../secrets.md)后，运行 `dotm secret edit secrets/gh.token.age` 录入令牌。Git 的 HTTPS 凭据由 [`git:` 选项](../modules/dev/git.md#参数参考)单独管理。

### 精简附加工具并保留已有 Cargo 设置

```ruby
default_user "alice"
use_feature "builtin/dev",
  package: %w[just jq uv],
  rust: { manage_cargo: false },
  js: { bun: true }
```

### 在一台主机上为多个用户定制

```ruby
default_user "alice"
use_feature "builtin/dev", git: { editor: "vim" }

for_user "bob" do
  use_feature "builtin/dev", git: { editor: "hx" }
end

use_module "dev/js", pnpm: false
```

两人各有自己的 Git 配置和 Rust 工具链。主机直接声明的 `pnpm: false` 对两人都生效。若另一个 feature 为 Alice 指定了不同的 Git 编辑器，可在主机入口用 `use_module "dev/git", editor: "vim"` 裁决。

## 安全边界、迁移与撤回

> [!WARNING]
> Arch 的 `rust` 和 `rustup` 包冲突。先检查已安装的包和旧版 `~/.cargo/config`。首次声明 Git 或 gh 配置时，确认要保留的内容已纳入声明，尤其是其他登录账号。

### 备份、撤回与恢复

<!--@include: ../../../spec/dev.md#withdrawal-->

## 相关页面

[内置配置单元](../index.md) · [Shell 工具组合](./shell.md) · [敏感配置](../../secrets.md) · [组合示例](../../examples.md#shared-git-module) · [权威规范](https://github.com/xingjianxu/dotm/blob/master/docs/spec/dev.md)
