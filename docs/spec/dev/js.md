# JavaScript 与 TypeScript 工具链

## 定位与作用域

`dev/js` 用 npm 按目标用户的全局前缀安装 JS/TS 开发工具。固有作用域为 `scope :user`，同一主机上每个目标用户各有一个实例。多处引用遵循 [module 参数裁决规则](../declarations.md#modules)。系统软件包由主机共享，用户各自选择需要的工具。多个账号使用同一全局前缀时会共享其中的工具。

```ruby
default_user "alice"
use_module "dev/js"
```

模块复用[用户环境](../environment.md)和[变更动作与重试](../system-resources.md#actions)。安装方式见 [npm 全局目录布局](https://docs.npmjs.com/cli/v12/configuring-npm/folders/)与 [npm install](https://docs.npmjs.com/cli/v12/commands/npm-install/)。TypeScript 采用[语言服务器推荐的 6.x 系列](https://github.com/typescript-language-server/typescript-language-server#installing)。

## 参数与逃生舱

<!-- #region params -->

| 参数 | 类型 | 默认值 | 说明 |
| --- | --- | --- | --- |
| `package:` | `String \| nil` | `"nodejs"` | 可选 `"nodejs"`、`"nodejs-lts-jod"`、`"nodejs-lts-krypton"`。传入 `nil` 跳过全部 Arch 包声明，仍执行 npm 全局安装。 |
| `language_server:` | `Boolean` | `true` | 安装 `typescript-language-server`，供使用语言服务器协议的编辑器调用。 |
| `native_build:` | `Boolean` | `true` | 用 npm 安装 `node-gyp`，同时请求 Arch 的 GCC、Make 和 Python。 |
| `biome:` | `Boolean` | `true` | 安装 `@biomejs/biome`，提供格式化和静态检查。 |
| `pnpm:` | `Boolean` | `true` | 安装 `pnpm`。 |
| `bun:` | `Boolean` | `false` | 安装 `bun`，提供 `bun` 和 `bunx`。 |
| `extra_config:` | `Hash` | `{}` | **`by_key`**。为本模块的 npm 安装设置网络参数。保留原键类型和拼写，传入同键 `nil` 可取消继承项。 |

### npm 网络参数

`extra_config:` 只接受下列键。键可用 String 或 Symbol，拒绝同名变体和其他选项。省略的选项沿用 npm 设置。不得在清单中写入令牌等敏感信息。

| 参数 | 类型 | 默认值 | 说明 |
| --- | --- | --- | --- |
| `fetch-retries` | `Integer` | 由 npm 决定 | 单次请求的重试次数，范围为 0 至 10。 |
| `fetch-timeout` | `Integer` | 由 npm 决定 | 单次请求的超时时间，范围为 1 至 600000 毫秒。 |

<!-- #endregion params -->

## 受管资源与生效机制

### 受管资源

<!-- #region resources -->

| 资源 | 属主与权限 | 触发条件 | 说明 |
| --- | --- | --- | --- |
| Arch 官方 Node.js 包与 `npm` | — | `package:` 非 `nil` | 提供系统级 Node.js、npm 和 npx。 |
| Arch 官方包 `gcc`、`make`、`python` | — | `package:` 非 `nil` 且 `native_build: true` | 为原生扩展提供编译依赖。 |
| `~/.config/dotm/`、`~/.config/dotm/js-toolchains.json` | 目标用户，目录 `0700`、文件 `0600` | 启用模块 | 清单记录全局安装方式、所选 npm 包名、版本和安装参数。 |
| 变更动作 `install-js-toolchains` | 目标用户 | 清单内容变化或安装失败重试 | 以目标用户身份运行 `npm install -g`，动作超时 1800 秒。 |
| `typescript@6.0.3` | 目标用户 | 启用模块 | 提供 `tsc` 和 `tsserver`。 |
| `typescript-language-server@6.1.0` | 目标用户 | `language_server: true` | 提供 `typescript-language-server`。 |
| `@biomejs/biome@2.6.11` | 目标用户 | `biome: true` | 提供 `biome`。 |
| `pnpm@12.29.0` | 目标用户 | `pnpm: true` | 提供 `pnpm` 和 `pnpx`。 |
| `node-gyp@13.2.0` | 目标用户 | `native_build: true` | 提供用户级 `node-gyp`。 |
| `bun@1.4.5` | 目标用户 | `bun: true` | 提供 `bun` 和 `bunx`。 |

在目标用户的动作环境中，`npm prefix -g` 给出全局前缀。包目录为 `npm root -g` 输出的 `<prefix>/lib/node_modules`，命令入口位于 `<prefix>/bin`。模块不传 `--prefix`，也不修改 `.npmrc`、`PATH` 或项目文件。表中的 npm 包版本随模块更新。

<!-- #endregion resources -->

### 校验与生效

<!-- #region validation -->

- 发起端校验包名、布尔开关和网络参数，生成可复用的确定性清单。构建和预览无需访问 npm 仓库。
- 使用 `package: nil` 时，在目标机预先准备 `/usr/bin/node`、`/usr/bin/npm` 及所需的原生编译依赖。安装动作要求 npm 12 或更高版本。验收基线使用 npm 12.2.3，其 Node.js 版本要求为 `^22.22.2 || ^24.15.0 || >=26.0.0`。
- 目标端以目标用户身份调用 `/usr/bin/node` 离线检查暂存清单是否与构建时的请求完全一致。校验失败时保留原文件，不产生新备份。模块禁止以 root 为目标用户安装。npm 安装脚本只允许所选固定版本的 pnpm 和 Bun 运行。若用户设置了 `ignore-scripts` 或禁用了命令链接，可能导致工具不可用。遇到安装不完整的提示时，核对 npm 设置后重新应用。
- 首次写入、清单内容变化或失败重试时，安装动作在用户全局目录核对包名、版本和命令入口，按需补装或调整版本。失败后再次应用即可重试。清单未变且无待重试动作时，重复应用不访问 npm 仓库。单独修改 npm 前缀或手动删除工具不会触发安装。
- 目标用户必须能写入需要更新的全局目录。若系统默认前缀不可写，npm 安装失败，模块不会提权或改用其他目录。按该账号的日常 npm 使用方式解决权限或前缀问题后，重新应用即可。仅在交互式 Shell 中设置的变量可能不会传入安装动作。
- 从旧版升级时，清单新增 `location: "global"`，触发一次按当前前缀的检查。原 `~/.local` 中的工具保留。若新旧目录都有同名命令，请用 `command -v tsc` 等检查 Shell 实际使用的版本。

<!-- #endregion validation -->

## 安全边界、备份与撤回

<!-- #region withdrawal -->

首次覆盖已有普通清单文件时，dotm 在原目录创建 `.bak` 备份，重名时追加数字后缀。备份未加密。由 npm 写入的软件包及命令入口不在清单文件的备份范围内。

1. 关闭某个工具开关后，该工具从需求清单移除，已安装的版本保留。系统的 `npm` 也可能依赖 `node-gyp`，关闭 `native_build:` 后仍可能找到同名命令。
2. 移除模块并预览、应用，检查清单删除候选。Arch 包、npm 全局工具、缓存和项目数据保留。
3. 需要恢复旧清单时，先撤回管理，再从备份恢复原文件并核对属主和权限。恢复清单文件不会自动回退 npm 工具版本。
4. 以目标用户重新登录，运行 `npm ls -g --depth=0` 和 `command -v tsc`，核对保留的工具及当前命令来源。

<!-- #endregion withdrawal -->
