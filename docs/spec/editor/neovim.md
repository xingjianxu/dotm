# Neovim 与系统命令别名

## 定位与作用域

`editor/neovim` 安装 Arch 官方仓库的 Neovim。模块声明 `scope :system`，默认提供两条通过 `PATH` 查找的命令 `vi` 和 `vim`。多个 feature 的调用按 [module 参数裁决规则](../declarations.md#modules) 合并为一个系统实例。

```ruby
use_module "editor/neovim"
```

## 参数与逃生舱

<!-- #region params -->

| 参数 | 类型 | 默认值 | 说明 |
| --- | --- | --- | --- |
| `package:` | `String \| nil` | `"neovim"` | 仅接受 `"neovim"` 或 `nil`。传入 `nil` 跳过包声明。启用任一别名时，目标机须另行提供可执行的 `/usr/bin/nvim`。 |
| `vi_alias:` | `Boolean` | `true` | 管理 `/usr/local/bin/vi`，传入 `false` 撤回该链接声明。 |
| `vim_alias:` | `Boolean` | `true` | 管理 `/usr/local/bin/vim`，传入 `false` 撤回该链接声明。 |
| `extra_config:` | `nil` | `nil` | 模块只管理包和命令入口。Neovim 设置、插件以及 `EDITOR` 和 `VISUAL` 环境变量由调用方管理。 |

<!-- #endregion params -->

## 受管资源与生效机制

### 受管资源

<!-- #region resources -->

| 资源 | 属主与权限 | 触发条件 | 说明 |
| --- | --- | --- | --- |
| `neovim` 软件包 | 由 pacman 管理 | `package: "neovim"` | Arch 官方包，提供 `/usr/bin/nvim`。 |
| `/usr/local/bin/vi` | 符号链接，`root:root` | `vi_alias: true` | 指向 `/usr/bin/nvim`。 |
| `/usr/local/bin/vim` | 符号链接，`root:root` | `vim_alias: true` | 指向 `/usr/bin/nvim`。 |

<!-- #endregion resources -->

### 校验与生效

<!-- #region validation -->

- 构建时校验包名白名单和两个布尔开关。求值结果可复用。
- `dotm apply` 先安装缺少的包，再发布链接。发布前通过暂存链接检查目标为可执行的普通文件，检查失败时保留该路径的原件。离线安装时使用目标根中已安装的二进制。
- 链接发布后，`PATH` 中先找到 `/usr/local/bin` 的 shell 和其他程序可以按名称执行 Neovim。`/usr/bin/vi` 和 `/usr/bin/vim` 若已存在，仍可用绝对路径执行。已缓存命令位置的 shell 可能需要清理缓存或重开会话。

<!-- #endregion validation -->

## 安全边界、备份与撤回

<!-- #region withdrawal -->

接管前检查 `vi` 和 `vim` 的实际搜索结果，并记录 `/usr/local/bin` 下原有同名对象的属主与权限。首次替换普通文件时，dotm 在同目录生成 `.bak` 或编号备份。已有符号链接的目标需提前用 `readlink` 记录。

1. 设置 `vi_alias: false` 或 `vim_alias: false`，预览对应的删除候选，并在应用时确认删除。
2. 移除模块调用，预览并确认删除剩余的受管链接。已安装的 `neovim` 包保留。
3. 结束原路径的管理后，从实际报告的备份路径恢复普通文件和原有权限，或按接管前记录的目标重建链接。
4. 以使用命令的实际账号运行 `command -v vi` 和 `command -v vim`，确认预期入口和版本。

<!-- #endregion withdrawal -->
