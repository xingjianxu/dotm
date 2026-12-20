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

## 实际系统操作与产出文件

该模块（`scope :user`）用于安装 `rustup`、构建依赖及可选开发工具，声明必要的环境变量，按需写入 Cargo 镜像/配置与工具链清单文件，并通过动作调用 `rustup` 安装和切换工具链、组件与编译目标。

### 实际配置操作

- **软件包管理**：`package:` 非 `nil`（默认 `"rustup"`）时，声明 `packages "rustup", "python"` 以及 `tools` 选中的工具包；`base_devel: true`（默认）时追加 `"base-devel"`。传入 `package: nil` 时省略全部包声明（包括 `python`、`base-devel` 与 `tools`），但环境变量、配置文件与安装动作仍会照常声明。
- **环境变量声明**：
  - 任一工具链包含 `"rust-analyzer"` 组件时，`env "PATH", append: "/usr/lib/rustup/bin"`；
  - `mirror: :tuna`（默认）时，设置 `RUSTUP_DIST_SERVER="https://mirrors.tuna.tsinghua.edu.cn/rustup"` 和 `RUSTUP_UPDATE_ROOT="https://mirrors.tuna.tsinghua.edu.cn/rustup/rustup"`。
- **目录与文件写入**：始终以 `0700` 创建 `~/.config/dotm` 并以 `0600` 写入工具链清单 `~/.config/dotm/rust-toolchains.json`；当 `manage_cargo: true`（默认）且 `mirror == :tuna` 或 `extra_config` 非空时，以 `0700` 创建 `~/.cargo` 并以 `0600` 写入 `~/.cargo/config.toml`（无符号链接）。若显式设为 `mirror: :official` 且无 `extra_config`，不会创建 `~/.cargo/config.toml`。
- **服务与系统命令 / 动作**：始终声明 `action "install-rust-toolchains"`（`watch: "~/.config/dotm/rust-toolchains.json"`，`on_install: :run`，`timeout: 1800`），运行内嵌 `rust.py install`：
  - 读取 `~/.config/dotm/rust-toolchains.json`；
  - 在 `DOTM_INSTALL_MODE=1`（LiveCD 安装）下要求 `DOTM_INSTALL_RUST_DIST_DIR/<mirror>/dist` 并以 `file://` URI 作为离线源；
  - 逐个执行 `/usr/bin/rustup toolchain install <name> --profile <profile> --no-self-update --no-update`、`rustup run <name> rustc -vV`、按需 `rustup component add`（确保 `cargo`/`rustc`/`rust-std` 以及 `:default` profile 下的 `clippy`/`rustfmt`/`rust-docs` 和用户组件）和 `rustup target add`；
  - 最后执行 `/usr/bin/rustup default <default>`（若中途失败且账号原本没有默认工具链，会执行 `rustup default none` 回滚隐式默认值）。
- **校验动作**：使用 `/usr/bin/python -I -c <rust.py>` 校验——`cargo` 子命令校验 `~/.cargo/config.toml` 且在检测到遗留 `~/.cargo/config` 时报错；`check` 子命令校验 `~/.config/dotm/rust-toolchains.json` 结构。

### 产出文件与目录

| 路径 | 类型与权限 | 生成条件 | 用途与内容来源 |
| --- | --- | --- | --- |
| `~/.config/dotm` | 目录，`0700`（目标用户） | 始终 | dotm 用户级状态/清单目录 |
| `~/.config/dotm/rust-toolchains.json` | 文件，`0600`（目标用户） | 始终 | 含 `default_toolchain`、`mirror` 与 `toolchains` 的 JSON 清单，作为安装动作触发源 |
| `~/.cargo` | 目录，`0700`（目标用户） | `manage_cargo: true` 且（`mirror: :tuna` 或 `extra_config` 非空） | Cargo 配置目录 |
| `~/.cargo/config.toml` | 文件，`0600`（目标用户） | 同上 | 首行为 `# Managed by dotm (builtin/dev/rust)`，含可选 Tuna sparse 镜像源与受控 `extra_config` |
| `~/.rustup/`（或 `$RUSTUP_HOME`） | 动作运行时目录 | `install-rust-toolchains` 执行后 | 由 `rustup` 写入的工具链、组件、编译目标与 `settings.toml` |

若首次覆盖已有 `~/.cargo/config.toml` 或清单文件，dotm 会自动留存 `.bak` 备份；模块本身不管理任何 systemd 服务。
