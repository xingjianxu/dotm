# JavaScript 与 TypeScript 工具链

## 定位与作用域

`dev/js` 通过 pacman 安装 Arch 官方仓库的开发工具。模块声明 `scope :system`，每台主机共享一套工具，无需 `default_user`。多个 feature 的调用按 [module 参数裁决规则](../declarations.md#modules) 合并为一个系统实例。

```ruby
use_module "dev/js"
```

## 参数与逃生舱

<!-- #region params -->

| 参数 | 类型 | 默认值 | 说明 |
| --- | --- | --- | --- |
| `package:` | `String \| nil` | `"nodejs"` | 可选 `"nodejs"`、`"nodejs-lts-jod"`、`"nodejs-lts-krypton"`。传入 `nil` 跳过本模块的全部包声明，包括可选工具。 |
| `language_server:` | `Boolean` | `true` | 安装 TypeScript 语言服务器。 |
| `native_build:` | `Boolean` | `true` | 安装 node-gyp、GCC、Make 和 Python，用于编译原生扩展。 |
| `biome:` | `Boolean` | `true` | 安装 Biome，提供格式化和静态检查。 |
| `pnpm:` | `Boolean` | `true` | 安装 pnpm。 |
| `bun:` | `Boolean` | `false` | 安装 Bun。 |
| `extra_config:` | `Hash` | `{}` | **`by_key`**。模块只声明软件包，保留空表兼容旧调用。非空配置在构建时拒绝，请移除旧的 npm 下载选项。 |

<!-- #endregion params -->

## 受管资源与生效机制

### 受管资源

<!-- #region resources -->

下表列出 `package:` 非 `nil` 时请求的官方包。工具版本由目标机的 Arch 仓库和已安装的包决定。

| 资源 | 属主与权限 | 触发条件 | 说明 |
| --- | --- | --- | --- |
| 所选 Node.js 包、`npm`、`typescript` | 由 pacman 管理 | 默认安装 | 提供 Node.js、npm、npx、tsc 和 tsserver。 |
| `typescript-language-server` | 由 pacman 管理 | `language_server: true` | 供支持语言服务器协议的编辑器调用。 |
| `node-gyp`、`gcc`、`make`、`python` | 由 pacman 管理 | `native_build: true` | 关闭后，npm 仍可能依赖 node-gyp。 |
| `biome` | 由 pacman 管理 | `biome: true` | 提供 biome 命令。 |
| `pnpm` | 由 pacman 管理 | `pnpm: true` | 提供 pnpm 命令。 |
| `bun` | 由 pacman 管理 | `bun: true` | 提供 Bun 运行时。 |

<!-- #endregion resources -->

### 校验与生效

<!-- #region validation -->

- 构建时检查包名白名单、布尔开关和 `extra_config:`，求值结果可复用。旧版的 `fetch-retries`、`fetch-timeout` 仅用于 npm 下载，升级前请从声明中删除。
- 预览列出缺少的包。使用 `dotm apply --sudo` 授权系统安装，重复应用不会重新安装已有包。若 pacman 报告文件冲突，先核对现有文件的来源，解决冲突后再应用。
- 模块不生成工具清单、不运行 npm 安装动作，也不写入 `.npmrc` 或调整 `PATH`。用户直接执行 `npm install` 和 `npm install -g` 时沿用 npm 自身的目录与权限规则。

<!-- #endregion validation -->

## 安全边界、备份与撤回

<!-- #region withdrawal -->

从旧版升级时，将多位用户的设置合并到主机入口。原受管清单 `~/.config/dotm/js-toolchains.json` 可能出现在删除候选中，确认后再删除。原来装在 `~/.local` 下的工具、缓存和项目数据保留。升级前后请核对命令来源，尤其是 Shell 仍优先搜索 `~/.local/bin` 的账号。

1. 关闭单项开关即可撤回对应的包请求。已安装的包及其他软件依赖的工具会保留。
2. 设置 `package: nil` 或移除模块并预览、应用，撤回整套请求。dotm 不自动卸载系统包。
3. 恢复安装声明时重新启用模块。需要恢复旧版清单内容时可使用原目录下已有的 `.bak` 备份。恢复清单不会回退工具版本。
4. 用 `pacman -Qo /usr/bin/tsc /usr/bin/node-gyp` 核对系统包归属，再以实际使用账号运行 `command -v tsc` 和 `tsc --version`。

<!-- #endregion withdrawal -->
