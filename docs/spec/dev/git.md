# Git 用户配置

## 定位与作用域

`dev/git` 负责安装 Arch Git 软件包，并按需管理目标用户的全局 Git 配置。固有作用域为 `scope :user`，每台主机的每个目标用户各有一个实例。多处调用按 [module 参数裁决规则](../declarations.md#modules) 汇总。

```ruby
default_user "alice"

use_module "dev/git", name: "Alice", email: "alice@example.org"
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
| `credential_helpers:` | `Hash<String 或 Symbol, Symbol 或 nil>` | `{}` | **`by_key`**。`default:` 配置全局凭据助手，主机名配置 HTTPS 站点助手。 |
| `credentials:` | `Hash<String 或 Symbol, Hash 或 nil>` | `{}` | **`by_key`**。按 HTTPS 主机名声明每站点的用户名和 token 密文条目。 |
| `extra_config:` | `String \| Array<String> \| nil` | `nil` | 以 Git 原生格式追加配置。按整个参数裁决，`nil` 取消继承的文本。 |

### 字段与别名

字符串字段及别名命令须为非空单行文本。允许制表符，拒绝其他控制字符。生成时引用字符串并转义双引号、反斜杠和制表符。默认分支须为字面 Git 分支名，允许 `topic/main` 一类多段名称。

别名键以 ASCII 字母开头，后续可用 ASCII 字母、数字和连字符。大小写变体、同名 String 与 Symbol 键视为冲突。输出按别名小写名称排序。

### 凭据助手

`credential_helpers:` 的值为 `:cache`（内存缓存）、`:libsecret`（用户会话密钥环）、`:store`（磁盘凭据文件）或 `:none`（清空助手）。`default` 为保留键，其余键为 ASCII 主机名，匹配 HTTPS 默认端口。模块先生成全局节，再按主机名排序生成站点节。每节用空 `helper` 清除 Git 此前读取的助手，再写选定的助手。`:none` 只写空值。`:libsecret` 需要目标机已有 `libsecret` 和目标用户可访问的 Secret Service 密钥环。

`:store` 使用 Git 原生文件搜索顺序。当本模块同时管理 `~/.git-credentials` 时，生成 `store --file ~/.git-credentials`，固定查询和写入路径。助手和凭据文件可分别声明。更复杂的匹配条件和助手参数可写入 `extra_config:`。

### 凭据文件

`credentials:` 每个主机名对应一个账户，必须提供非空单行 `username:` 和 `token_secret:`。`token_secret:` 引用令牌密文，支持相对 `.age` 路径或 `@/` 工作区路径。用户名和 token 按 Git URL 用户信息的规则进行百分号编码。目标账号的远端 URL 使用小写主机名，并省略端口。

两种映射的键均接受 String 或 Symbol，大小写变体和 String/Symbol 同名键视为冲突。用原键及 `nil` 取消继承项。`credential_helpers:` 的 `nil` 撤回助手声明，`:none` 则令 Git 清空已读取的助手。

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
| `~/.gitconfig` | 目标用户，`0600` | 至少有一个有效字段、别名、助手或非注释附加项 | 整文件管理，首行为 `# Managed by dotm (builtin/dev/git)`。 |
| `~/.git-credentials` | 目标用户，`0600` | 至少有一条有效的 `credentials:` 声明 | 整文件管理，每站点一条 Git 原生 HTTPS 凭据 URL，按主机名排序。 |

<!-- #endregion resources -->

### 校验与生效

<!-- #region validation -->

- 发起端在构建时校验参数、别名和附加文本的边界，不调用 Git。内置定义参与构建指纹，构建结果可复用。
- 目标端使用 `/usr/bin/git config --file %s --no-includes --name-only --list` 解析候选文件。语法错误会阻止覆盖及新增备份。使用 `package: nil` 且管理 `~/.gitconfig` 时，目标端须已有 `/usr/bin/git`。
- 凭据 token 仅在目标端解密并编码。空 token、无效 UTF-8 和控制字符会在写入前拒绝，诊断仅显示密文路径和格式问题。Git 的 `credential-store` 可在实际读取时核对匹配结果。
- 校验器只解析候选文件。外部 Include 文件和各 Git 命令使用配置项时的语义由 Git 在实际运行时校验。Git 下次运行即读取新配置。
- `dotm sync pull` 可以将受管 `~/.gitconfig` 中现有的 `user.name`、`user.email` 值回写至唯一直接的工作区 `use_module "dev/git"` 调用。每个修改项须对应原有的行内字符串字面量 `name:` 或 `email:`。模块调用可位于顶层或明确指定该用户的 `for_user` 块内。隐式继承、条件调用、合并调用及动态值需要手工处理。
- 回写前在临时工作区重新渲染候选声明。身份值按 Git 的引号与转义规则比较，其他内容逐字节核对。Git 重新写入身份值时可能移除引号，后续 `dotm plan` 仍会显示恢复生成格式的差异。

<!-- #endregion validation -->

## 安全边界、备份与撤回

<!-- #region withdrawal -->

dotm 首次替换已有文件时在原目录保留 `~/.gitconfig.bak` 或 `~/.git-credentials.bak`，同名已占用时增加数字后缀。凭据文件的备份用工作区 age 公钥加密。仓库和配置包中的 token 使用 age 密文，实际凭据文件按 Git 原生格式以明文保存，权限为 `0600`。Git 认证时可能更新或擦除条目，下次 `dotm apply` 会按声明恢复内容。

1. 删除对应参数或用 `nil` 撤回继承的映射项。轮换凭据时先更新 age 条目，再预览和应用。
2. 移除最后一条配置、凭据或整个模块后，按 dotm 的撤回提示处理相应文件。已安装的 Git 包保留。
3. 恢复接管前配置时，确认相应文件已撤回管理。还原 `~/.gitconfig.bak`，或用 `dotm secret decrypt` 将加密的 `~/.git-credentials.bak` 恢复到新的受限权限文件，确认属主和 `0600` 后再放回目标路径。
4. 接管前在常用仓库检查全局配置的来源和各助手的使用范围，把仍需保留的设置和凭据迁入声明。应用后用 `git config --show-scope --show-origin --get-all credential.helper` 核对全局助手，再从常用仓库验证实际登录。

<!-- #endregion withdrawal -->
