# Rust 工具链与 Cargo 镜像

## 定位与作用域

`dev/rust` 通过 Arch 官方包提供 rustup，在目标用户的家目录安装 Rust 工具链。固有作用域为 `scope :user`，同一主机的每个目标用户各有一个实例。多处调用遵循 [module 参数裁决规则](../declarations.md#modules)。软件包在主机上共享，工具链、默认版本和镜像设置按用户独立管理。

```ruby
default_user "alice"
use_module "dev/rust"
```

本模块复用[用户环境](../environment.md)和[变更动作与重试](../system-resources.md#变更动作与重试)。镜像地址依据清华 TUNA 的 [Rustup](https://mirrors.tuna.tsinghua.edu.cn/help/rustup/) 与 [Crates.io Index](https://mirrors.tuna.tsinghua.edu.cn/help/crates.io-index/) 使用说明。

## 参数与逃生舱

<!-- #region params -->

| 参数 | 类型 | 默认值 | 说明 |
| --- | --- | --- | --- |
| `package:` | `String \| nil` | `"rustup"` | 只接受 `"rustup"` 或 `nil`。后者跳过全部软件包声明，目标端自行提供 `/usr/bin/rustup`、`/usr/bin/python`（Python 3.11+）和本机构建依赖。 |
| `default_toolchain:` | `String` | `"stable"` | 安装并设为用户默认工具链。单独指定版本时只安装该版本。 |
| `toolchains:` | `Hash` | `{}` | **`by_key`**。以工具链名称字符串为键，值为下表所列选项或 `nil`。可配置默认工具链，也可增加其他版本。 |
| `profile:` | `Symbol` | `:default` | 各工具链共用的安装配置，支持 `:minimal` 和 `:default`。 |
| `components:` | `String \| Array<String> \| nil` | `["rust-analyzer", "rust-src"]` | 额外安装的组件，使用 rustup 原生名称。 |
| `targets:` | `String \| Array<String> \| nil` | `nil` | 额外安装标准库的编译目标，如 `"wasm32-unknown-unknown"`。交叉编译所需的外部链接器和 C 工具链另行准备。 |
| `tools:` | `Symbol \| Array<Symbol> \| nil` | `nil` | 额外安装的 Arch 开发工具。 |
| `base_devel:` | `Boolean` | `true` | 安装 `base-devel`，提供 GCC、Make 和 pkgconf 等构建工具。 |
| `mirror:` | `Symbol` | `:tuna` | `:tuna` 使用清华 TUNA，`:official` 撤回模块提供的 rustup 镜像变量和 Cargo 镜像段。 |
| `manage_cargo:` | `Boolean` | `true` | 是否接管 `~/.cargo/config.toml`。关闭时仍管理 rustup，拒绝非空 `extra_config:`。 |
| `extra_config:` | `String \| Array<String> \| nil` | `nil` | 追加受限的 Cargo TOML 配置，见下文。 |

### 逐版本选项

工具链可用 `"stable"`、`"beta"`、`"nightly"`、版本号（如 `"1.90"` 或 `"1.90.0"`）或带日期的通道（如 `"nightly-2026-12-01"`）。在 `toolchains:` 中用 `{}` 继承全局选项。主机对同名工具链的配置整体替换下层选项，用同键 `nil` 取消继承的条目。`default_toolchain:` 指向的版本始终在安装集合内。

| 参数 | 类型 | 默认值 | 说明 |
| --- | --- | --- | --- |
| `profile:` | `Symbol` | 继承全局值 | `:minimal` 提供 rustc、rust-std、Cargo，`:default` 另含 rust-docs、rustfmt 和 Clippy。 |
| `components:` | `String \| Array<String> \| nil` | 继承全局值 | 替换附加组件。`nil` 仅保留安装配置自带的组件。 |
| `targets:` | `String \| Array<String> \| nil` | 继承全局值 | 替换附加目标。`nil` 取消继承的附加目标。 |

顶层 `components:`、`targets:` 和 `tools:` 按 `merge: :set` 比较。组件、编译目标和开发工具可给单个值或非空数组，等价集合可由多个功能组共同声明。选择 `:minimal` 且只需基础工具时，同时设置 `components: nil`。

### 可选开发工具

- Cargo 子命令包括 `:nextest`（`cargo-nextest`）、`:expand`（`cargo-expand`）、`:audit`（`cargo-audit`）、`:deny`（`cargo-deny`）、`:llvm_cov`（`cargo-llvm-cov`）和 `:machete`（`cargo-machete`）。
- `:bacon`、`:sccache`、`:mold`、`:lldb`、`:gdb`、`:clang` 和 `:cmake` 对应同名软件包。安装后仍沿用现有编译器、链接器和缓存设置。

### Cargo 附加配置

`extra_config:` 允许在对应 TOML 表中设置 `build.jobs`（正整数）、`net.retry`（非负整数）、`http.timeout`（正整数，秒）和 `term.verbose`（布尔值）。整数上限为 2147483647。表头和赋值分行写，支持空行和独占一行的注释。禁止声明其他键、重复表或键、覆盖镜像。不要写入令牌等敏感信息。

<!-- #endregion params -->

## 受管资源与生效机制

### 受管资源

<!-- #region resources -->

| 资源 | 属主与权限 | 触发条件 | 说明 |
| --- | --- | --- | --- |
| 官方包 `rustup`、`python` | — | `package: "rustup"` | 由 pacman 提供 rustup 和目标端校验及安装所需的 Python。 |
| 官方包 `base-devel` 和可选开发工具 | — | 启用包管理且对应选项生效 | 同一主机共享系统软件包。 |
| `PATH` | 目标用户环境 | 任一工具链声明 `rust-analyzer` | 追加 Arch 的代理目录 `/usr/lib/rustup/bin`，可用 `dotm env exec -- rust-analyzer --version` 核对。 |
| `RUSTUP_DIST_SERVER`、`RUSTUP_UPDATE_ROOT` | 目标用户环境 | `mirror: :tuna` | 分别为 `https://mirrors.tuna.tsinghua.edu.cn/rustup` 和 `https://mirrors.tuna.tsinghua.edu.cn/rustup/rustup`。 |
| `~/.config/dotm/`、`~/.config/dotm/rust-toolchains.json` | 目标用户，目录 `0700`、文件 `0600` | 启用模块 | 记录默认版本、镜像和各版本的安装要求，供变更动作使用。 |
| `~/.cargo/`、`~/.cargo/config.toml` | 目标用户，目录 `0700`、文件 `0600` | `manage_cargo: true` 且使用 TUNA 或有附加配置 | 管理整份文件。TUNA 使用 `sparse+https://mirrors.tuna.tsinghua.edu.cn/crates.io-index/` 替代 crates.io。 |
| 变更动作 `install-rust-toolchains` | 目标用户 | 工具链清单内容变化或失败重试 | 调用 rustup 安装、检查并设置默认工具链，超时 1800 秒。 |

<!-- #endregion resources -->

### 校验与生效

<!-- #region validation -->

- 发起端检查工具链名称、选项、列表和附加配置，生成确定性的安装清单，构建缓存可复用。构建和预览无需下载工具链。
- 目标端用 Python 离线检查暂存的 JSON 和 TOML。旧版 `~/.cargo/config` 优先于 `config.toml`，接管前应先迁移。冲突或校验失败时，保留对应原文件，不新增备份。
- 动作在首次写入、清单内容变化和失败重试时运行。只补装缺失的工具链、组件与目标，不升级已有版本，不删除用户安装的内容。安装成功后设置并核对默认版本。清单未变且无待重试动作时，重复应用会保留手动调整。工具链更新由用户执行 `rustup update`，rustup 本身由 pacman 更新。
- 若镜像缺少指定版本或组件，动作报错并保留重试记录。TUNA 可能缺少固定版本，也只保留部分历史 nightly，可切换到 `mirror: :official` 后重新应用。模块保留请求的版本，不自动降级。
- 镜像变量由 dotm 用户环境分发。新启动的 systemd 用户服务和已接入 `login_env` 的新登录会话可继承这些值。当前终端可用 `dotm env exec -- rustup show`。模块不修改 Shell 启动文件或项目的 `rust-toolchain.toml`，也不安装常驻服务。
- Cargo 1.68 起稳定支持稀疏索引。使用更早版本时可改用官方源或自行管理 Cargo 配置。自定义 `CARGO_HOME` 时，确认工具实际读取的配置路径。
- Arch LiveCD 安装时，包括保留 HOME 的重装，动作以目标用户身份从 `file:///var/lib/dotm/install-resources/rust/<mirror>` 补装工具链、组件和目标。模块向安装器提供与受管清单一致的有效工具链选项。安装器在调用前校验并暂存按选定镜像准备的资源。该路径仅用于本次动作，缺少镜像或所需组件时安装失败。成功的动作在同轮重试时跳过。

<!-- #endregion validation -->

## 安全边界、备份与撤回

<!-- #region withdrawal -->

Arch 的 `rust` 和 `rustup` 软件包冲突，请先检查现有包和构建任务，再安排迁移。模块不会自动卸载 `rust`。首次接管已有普通文件时，dotm 保存原件。备份未加密，接管前先将凭据移出配置并检查权限。

1. 移除单个组件、目标或工具链声明时，已安装的内容继续保留。撤回默认工具链前先指定新的默认值。切回官方源且没有附加配置，或关闭 Cargo 接管时，原受管文件会成为删除候选。保留该文件可能使 Cargo 继续使用旧镜像。
2. 移除模块并预览、应用，核对镜像变量与文件删除候选。确认删除受管文件后，软件包、工具链、当前默认版本及 Cargo 缓存仍会保留。
3. 需要恢复旧配置时，先撤回相应文件的管理，再从原目录的备份恢复，核对属主和权限。需要恢复旧默认版本时，由目标用户运行 `rustup default <版本>`。
4. 以目标用户重新登录，在没有项目覆盖的目录运行 `rustup show`、`rustc -V`、`cargo -V`，再在实际项目中用 `cargo fetch` 检查依赖来源。

<!-- #endregion withdrawal -->
