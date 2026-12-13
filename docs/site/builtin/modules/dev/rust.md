# `dev/rust` {#builtin-dev-rust}

用 rustup 安装一套或多套 Rust 工具链，为每个版本选择组件和编译目标。默认安装 stable，工具链和 Cargo 依赖都从清华 TUNA 下载。

<BuiltinMeta
  kind="Module"
  scope="user"
  call='use_module "dev/rust", ...'
  path="builtin/modules/dev/rust/module.rb"
  pkg="rustup、base-devel、python"
  pkg-source="official"
  validate="Python 离线检查 JSON 和 TOML"
  targets="~/.config/dotm/rust-toolchains.json · ~/.cargo/config.toml"
/>

> [!NOTE]
> 用 `use_module "dev/rust"` 启用内置模块。工作区同名模块用 `use_module "@/dev/rust"` 引用。

## 快速示例

::: code-group

```ruby [hosts/workstation.rb]
default_user "alice"
use_module "dev/rust"
```

```toml [生成的 ~/.cargo/config.toml]
# Managed by dotm (builtin/dev/rust)
[source.crates-io]
replace-with = "tuna"

[source.tuna]
registry = "sparse+https://mirrors.tuna.tsinghua.edu.cn/crates.io-index/"

[registries.tuna]
index = "sparse+https://mirrors.tuna.tsinghua.edu.cn/crates.io-index/"
```

:::

> [!TIP]
> 如果只开发固定版本的项目，将上面的调用改为 `use_module "dev/rust", default_toolchain: "1.90.0", mirror: :official`。TUNA 可能缺少指定版本，示例显式使用官方源。应用后以 alice 身份运行 `rustup show` 核对默认工具链。

## 参数参考

<!--@include: ../../../../spec/dev/rust.md#params-->

## 受管资源与生效机制

### 受管资源

<!--@include: ../../../../spec/dev/rust.md#resources-->

### 校验与生效

<!--@include: ../../../../spec/dev/rust.md#validation-->

[安装动作与重试](../../../ruby-api.md#action)

[预览和应用](../../../usage.md) · [环境变量和登录会话](../../../ruby-api.md#env-与-login-env)

## 常见场景与协作

### 用 stable 编译 WebAssembly，另装 nightly

```ruby
default_user "alice"
use_module "dev/rust",
  toolchains: {
    "stable" => { targets: "wasm32-unknown-unknown" },
    "nightly" => { profile: :minimal, components: ["rustfmt", "clippy"] }
  },
  tools: [:nextest, :lldb]
```

在项目目录运行 `cargo +stable build --target wasm32-unknown-unknown`，用 `cargo +nightly clippy` 临时切换到 nightly。项目也可以用自己的 `rust-toolchain.toml` 固定版本。

### 在 SSH 登录后继续使用镜像

在主机入口顶层写入 `login_env "sshd"`，应用后重新登录并运行 `printenv RUSTUP_DIST_SERVER`。已有终端可直接执行 `dotm env exec -- printenv RUSTUP_DIST_SERVER`。需要通过 Cargo 搜索镜像时使用 `cargo search --registry tuna serde`。

### 保留现有 Cargo 配置或调整下载重试次数

已有私有仓库设置的用户可选择只让 dotm 设置 rustup 镜像。希望由 dotm 管理 Cargo 的用户可选第二种写法。

::: code-group

```ruby [保留现有文件]
default_user "alice"
use_module "dev/rust", manage_cargo: false
```

```ruby [设置重试次数]
default_user "alice"
use_module "dev/rust", extra_config: <<~TOML
  [net]
  retry = 5
TOML
```

:::

### 多个 feature 共同指定版本

两个功能组分别传入 `components: "clippy"` 和 `components: ["clippy"]` 时，可以共用同一实例。若组件集合不同，请在主机入口指定最终列表。

一个 feature 可以为 `"stable"` 添加目标，另一个为 `"nightly"` 添加组件。如果只有一台主机需要取消后者，在这台主机的相同用户下声明 `use_module "dev/rust", toolchains: { "nightly" => nil }`，并确保默认工具链指向要保留的版本。参见[两个 feature 共用 module](../../../examples.md#shared-git-module)。

## 安全边界、迁移与撤回

> [!WARNING]
> 首次应用前用 `pacman -Q rust rustup` 检查冲突包，并检查 `~/.cargo/config` 和 `~/.cargo/config.toml`。默认配置会接管整份 TOML 文件，先迁移需要保留的设置。

### 备份、撤回与恢复

<!--@include: ../../../../spec/dev/rust.md#withdrawal-->

## 相关页面

[内置配置单元](../../index.md) · [Git 用户配置](./git.md) · [Ruby API](../../../ruby-api.md) · [组合示例](../../../examples.md) · [权威规范](https://github.com/xingjianxu/dotm/blob/master/docs/spec/dev/rust.md)
