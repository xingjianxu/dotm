# Git 用户配置

## 定位与作用域

`development/git` 负责安装 Arch Git 软件包，并按需管理目标用户的全局 Git 配置。固有作用域为 `scope :user`，每台主机的每个目标用户各有一个实例。多处调用按 [module 参数裁决规则](../declarations.md#modules) 汇总。

```ruby
default_user "alice"

use_module "development/git", name: "Alice", email: "alice@example.org"
```

## 参数与逃生舱

<!-- #region params -->

| 参数 | 类型 | 默认值 | 说明 |
| --- | --- | --- | --- |
| `package:` | `String \| nil` | `"git"` | 安装 Arch 官方 `git` 包。传入 `nil` 跳过包声明。 |
| `name:` | `String \| nil` | `nil` | 提交身份的名称，对应 `user.name`。 |
| `email:` | `String \| nil` | `nil` | 提交身份的邮箱，对应 `user.email`。 |
| `editor:` | `String \| nil` | `nil` | Git 使用的编辑器命令，对应 `core.editor`，可包含参数。 |
| `default_branch:` | `String \| nil` | `nil` | `git init` 创建的初始分支名，对应 `init.defaultBranch`。 |
| `aliases:` | `Hash<String 或 Symbol, String 或 nil>` | `{}` | **`by_key`**。键为 Git 别名，值为命令。使用原键及 `nil` 取消继承的别名。 |
| `extra_config:` | `String \| Array<String> \| nil` | `nil` | 以 Git 原生格式追加配置。按整个参数裁决，`nil` 取消继承的文本。 |

### 字段与别名

字符串字段及别名命令须为非空单行文本。允许制表符，拒绝其他控制字符。生成时引用字符串并转义双引号、反斜杠和制表符。默认分支须为字面 Git 分支名，允许 `topic/main` 一类多段名称。

别名键以 ASCII 字母开头，后续可用 ASCII 字母、数字和连字符。大小写变体、同名 String 与 Symbol 键视为冲突。输出按别名小写名称排序。

### 附加配置

`extra_config:` 接受多行字符串或单行字符串数组，行序保持原样。首个非空、非注释行须从节标题开始。只有空行和注释的附加项可随已生成的配置写入。

附加项位于生成字段之后，可用于 `[fetch]`、`[include]` 或 `[includeIf "..."]` 等 Git 原生配置。重复写入结构化参数对应的键时，按 Git 的原生优先级解释，单值取最后读到的值，多值保留各项。管理同一设置时，建议使用一处声明。

<!-- #endregion params -->

## 受管资源与生效机制

### 受管资源

<!-- #region resources -->

| 资源 | 属主与权限 | 触发条件 | 说明 |
| --- | --- | --- | --- |
| 官方包 `git` | 由 pacman 管理 | `package:` 为 `"git"` | 按主机补装缺失软件包。 |
| `~/.gitconfig` | 目标用户，`0600` | 至少有一个有效字段、别名或非注释附加项 | 整文件管理，首行为 `# Managed by dotm (builtin/development/git)`。 |

<!-- #endregion resources -->

### 校验与生效

<!-- #region validation -->

- 发起端在构建时校验参数、别名和附加文本的边界，不调用 Git。内置定义参与构建指纹，构建结果可复用。
- 目标端使用 `/usr/bin/git config --file %s --no-includes --name-only --list` 解析候选文件。语法错误会阻止覆盖及新增备份。使用 `package: nil` 且管理文件时，目标端须已有 `/usr/bin/git`。
- 校验器只解析候选文件。外部 Include 文件和各 Git 命令使用配置项时的语义由 Git 在实际运行时校验。Git 下次运行即读取新配置。

<!-- #endregion validation -->

## 安全边界、备份与撤回

<!-- #region withdrawal -->

dotm 首次替换已有普通文件时在原目录保留 `~/.gitconfig.bak`，同名已占用时增加数字后缀。配置以普通文本存入配置包和目标文件。凭据应通过 Git 凭据助手管理。

1. 单项撤回时删除该参数，或用 `nil` 覆盖继承的标量、`extra_config:` 或指定别名。应用后从生成文件移除对应条目。
2. 移除最后一项配置或整个模块后，按 dotm 的撤回提示处理 `~/.gitconfig`。已安装的 Git 包保留。
3. 确认文件已撤回管理后，从对应的 `~/.gitconfig.bak` 恢复原文件，再核对文件权限和 Git 的读取结果。
4. 接管前用 `git config --global --show-origin --list` 检查已有设置和 Include 来源，把仍需保留的条目迁入声明。Git 同时读取 XDG 全局配置，仓库也可有自己的设置。应用后可在常用仓库用 `git config --show-origin --list` 核对最终配置来源。

<!-- #endregion withdrawal -->
