# 开发工具组合

## 定位与作用域

内置 feature `dev` 声明 `scope :user`，在 `default_user` 或 `for_user` 指定的用户下启用。每次调用独立展开。`dev/git`、`dev/gh`、`dev/rust` 按主机和用户合并，`dev/js` 在同一主机上合并为一个系统实例。新版主机的附加工具由系统级模块 `dev/tools` 安装。

```ruby
default_user "alice"
use_feature "builtin/dev"
```

[Git 参数](dev/git.md#参数与逃生舱) · [GitHub CLI 参数](dev/gh.md#参数与逃生舱) · [JS 参数](dev/js.md#参数与逃生舱) · [Rust 参数](dev/rust.md#参数与逃生舱) · [开发附加工具](dev/tools.md) · [Feature 如何公开模块参数](declarations.md#feature-module-options)

## 参数与逃生舱

<!-- #region params -->

| 参数 | 类型 | 默认值 | 说明 |
| --- | --- | --- | --- |
| `package:` | `String \| Array<String> \| nil` | `%w[cmake ninja just jq shellcheck shfmt uv]` | 选择单个附加包或非空列表，限于默认值中的包名。去重后按名称排序。传 `nil` 跳过这组包。新版转发到 `dev/tools` 的 `package:`。 |
| `gh:` | `Hash` | `{}` | 转发 `dev/gh` 全部参数，包括站点凭据和编辑器等 CLI 选项。 |
| `git:` | `Hash` | `{}` | 转发 `dev/git` 全部参数，包括提交身份、别名、凭据助手和 HTTPS 凭据。 |
| `js:` | `Hash` | `{}` | 转发 `dev/js` 全部参数，全机共享 Node.js 包选择及工具开关。 |
| `rust:` | `Hash` | `{}` | 转发 `dev/rust` 全部参数，包括工具链、组件、镜像和 Cargo 设置。 |

四个模块始终启用。省略某组或传空表时，该调用不提供模块参数。各组的第一层参数名接受 String 或 Symbol，同名键不能重复。嵌套映射保留原键，`extra_config:` 放在对应模块的参数组内。多个调用未指定的选项沿用模块默认值。

feature 的 `package:` 只控制七个附加工具。新版主机可用 `use_module "dev/tools", package: %w[just jq]` 裁决。同一主机有多个调用分别选择工具时，显式选择须为同一集合，或由主机指定全机清单。用 `git: { package: nil }` 等选项跳过对应模块的包声明，仍会执行该模块的配置和校验。尤其是 `rust: { package: nil }` 仍会管理工具链，目标机须自行提供 rustup、Python 等依赖。

<!-- #endregion params -->

## 受管资源与生效机制

### 受管资源

<!-- #region resources -->

| 资源 | 属主与权限 | 触发条件 | 说明 |
| --- | --- | --- | --- |
| `cmake`、`ninja`、`just`、`jq`、`shellcheck`、`shfmt`、`uv` | 由 pacman 管理 | 顶层 `package:` 选中 | 由新版的 `dev/tools` 声明，未标记主机由 feature 声明。两种方式均保留工具的现有配置。 |
| Git、GitHub CLI、JS 和 Rust 所需官方包 | 由 pacman 管理 | 各模块的 `package:` 非 `nil` | 默认包括 Git、gh、Node.js、npm、TypeScript、语言服务器、Biome、pnpm、node-gyp、rustup 和基础编译工具。 |
| `~/.gitconfig`、`~/.git-credentials` | 目标用户，`0600` | 有相应 Git 配置或凭据 | 由 `dev/git` 分别接管整份文件。 |
| `~/.config/gh/config.yml`、`~/.config/gh/hosts.yml` | 目标用户，目录 `0700`、文件 `0600` | 有相应 CLI 选项或站点凭据 | 由 `dev/gh` 分别接管整份文件。 |
| `~/.config/dotm/rust-toolchains.json`、`~/.cargo/config.toml` | 目标用户，目录 `0700`、文件 `0600` | Rust 清单始终生成，Cargo 文件按镜像及配置选项生成 | 默认安装 stable、rust-analyzer 和 rust-src，使用清华 TUNA 镜像。 |
| Rust 环境变量和安装动作 | 目标用户 | 按组件、镜像与清单变化决定 | `dev/rust` 管理代理路径、镜像变量及 rustup 安装动作。 |

<!-- #endregion resources -->

### 校验与生效

<!-- #region validation -->

- 发起端校验工具列表及参数映射，模块汇总后检查公开参数。相同输入可复用构建缓存。多个 feature 给出冲突值时，在主机入口直接用 `use_module` 裁决。
- `dotm plan` 列出缺失软件包与配置变化。`dotm apply` 按主机补装缺包，同名包只补装一次。JS 工具由 pacman 安装。
- 目标端由 Git 解析暂存的全局配置，由 Python 检查 gh 和 Rust 的暂存文件。校验失败不会替换对应原件或为它新增备份。凭据采用工作区的 age 密文，敏感文件的校验输出会被屏蔽。
- Rust 清单首次写入、变化或重试时，由目标用户运行 rustup 安装动作。设置 `rust: { manage_cargo: false }` 可保留自行管理的 Cargo 配置，rustup 镜像仍由 `mirror:` 决定。

<!-- #endregion validation -->

## 安全边界、备份与撤回

<!-- #region withdrawal -->

首次接管普通文件时，dotm 保存原件。Git 和 gh 的受管凭据文件在目标机上含明文，原件备份使用 age 加密。应用前先检查原配置中的凭据和可用的解密密钥。

1. 移除单项配置或用原键加 `nil` 取消按键合并的继承项。缩减附加工具列表后，已安装的软件包保留。
2. 移除 `dev` 后预览并确认文件删除候选。仍有其他调用的模块按剩余参数继续管理。已安装的包、Rust 工具链、默认版本和缓存保留。
3. 结束文件管理后，从实际生成的备份恢复普通配置。用 `dotm secret decrypt <备份路径> -o <新文件路径>` 恢复加密备份，核对属主和 `0600` 权限后放回原处。
4. 以目标用户检查 Git 身份、gh 登录、`rustup show` 和 `node --version`。撤回登录文件不会吊销服务端令牌，按需在服务端撤销。

<!-- #endregion withdrawal -->
