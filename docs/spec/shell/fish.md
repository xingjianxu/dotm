# Fish 用户配置

## 定位与作用域

`shell/fish` 安装 Arch 官方 `fish` 包，为每台主机的每个目标用户汇总一份 Fish 配置。模块声明 `scope :user`，调用处须设置 `default_user` 或使用 `for_user`。用户可以在现有终端运行 `fish`，也可以明确声明账户的登录 shell。[模块参数汇总](../declarations.md#modules) · [Shell feature](../shell.md)

```ruby
default_user "alice"
use_module "shell/fish", env: { EDITOR: "nvim" }, greeting: ""
```

## 参数与逃生舱

<!-- #region params -->

| 参数 | 类型 | 默认值 | 说明 |
| --- | --- | --- | --- |
| `package:` | `String \| nil` | `"fish"` | 安装 Arch 官方 `fish` 包。传入 `nil` 跳过包声明。 |
| `config_dir:` | `String` | `"~/.config/fish"` | 目标用户的 Fish 配置目录。自定义 `XDG_CONFIG_HOME` 时应填写其下的 `fish` 目录。 |
| `env:` | `Hash` | `{}` | **`by_key`**。变量名对应单行字符串。Fish 启动时导出字面值，可传空字符串。 |
| `path_prepend:` | `String \| Array<String> \| nil` | `"~/.local/bin"` | 将单个目录或非空目录列表前置到当前 Fish 的 `PATH`。显式路径整体替换默认值，传 `nil` 关闭前置。 |
| `aliases:` | `Hash` | `{}` | **`by_key`**。别名对应非空单行 Fish 命令，交互会话可用，调用时透传参数。 |
| `abbreviations:` | `Hash` | `{}` | **`by_key`**。缩写对应非空单行展开文本。在交互命令行输入缩写并按空格或回车时展开。 |
| `shortcuts:` | `Boolean` | `true` | 启用 `..`、`...`、`md`、`se` 和 `take`。传 `false` 关闭这组快捷项。 |
| `integrations:` | `Hash` | `{}` | **`by_key`**。支持 fzf 和 zoxide，建议使用 Symbol 键 `:fzf`、`:zoxide`。用 `true` 初始化该工具，`false` 或同键 `nil` 关闭集成。 |
| `tool_integrations:` | `Hash` | `{}` | Shell feature 从 `shell/tools` 接收的集成建议。用户要调整集成时，用 `integrations:` 提供明确的值。 |
| `plugins:` | `Hash` | `{}` | **`by_key`**。支持 `:autopair` 和 `:systemd`，建议使用 Symbol 键。用 `true` 启用对应插件，用 `false` 或同键 `nil` 关闭。 |
| `as_login_shell:` | `Boolean` | 省略 | `true` 将账户登录 shell 设为 `/usr/bin/fish`。`false` 保留当前路径并清除撤回登记。省略时，该调用不提供登录 shell 取值。 |
| `greeting:` | `String \| nil` | `nil` | 定制交互欢迎语，使用单行文本。`""` 关闭欢迎语，`nil` 沿用用户设置。 |
| `functions:` | `Hash` | `{}` | **`by_key`**。函数名对应内联函数体，或含 `script:` 的完整脚本。每个函数有独立文件。 |
| `completions:` | `Hash` | `{}` | **`by_key`**。命令名对应完整的 Fish 补全脚本。每个命令有独立文件。 |
| `extra_config:` | `String \| Array<String> \| nil` | `nil` | 按整体裁决，在启动片段末尾追加原生 Fish 配置。 |

### 名称与相同设置的合并

按键合并的参数都接受 String 或 Symbol 键。Fish 的命令、变量和用户文件名区分大小写，本模块按该上游行为保留原名。例如同一用户可同时声明 `HTTP_PROXY` 和 `http_proxy`。同拼写的 String 与 Symbol 键会冲突。主机可以用相同类型、相同拼写的键赋 `nil` 取消继承项。

- 变量名匹配 `[A-Za-z_][A-Za-z0-9_]*`，值按字面引用，`"$HOME"` 等文本保留原值。Fish 自身维护的只读变量（如 `PWD`、`status`）不能作为导出变量声明。`umask` 也不能导出。
- 别名、函数和补全键匹配 `[A-Za-z0-9_][A-Za-z0-9_.+-]*`。Fish 的保留关键字和必需内建命令（如 `if`、`set`）不能作为别名或函数名。每个别名生成一个可通过 Fish 语法预检的交互函数，自动透传调用参数。别名与函数两个映射含同名有效条目时构建报错。
- 缩写名是单个非空词，可以含标点（如 `..`），须避开空白及控制字符。别名值按 Fish 命令解释，缩写值则替换用户正在键入的词。
- 显式缩写、别名和函数优先于同名内置项。显式别名或函数也会关闭同名内置缩写，调用方仍可显式定义同名缩写。可通过 `abbreviations: { md: nil }` 或 `functions: { take: nil }` 逐项关闭内置缩写或函数。

### 快捷项与插件

- `shortcuts: true` 将 `..`、`...`、`md` 和 `se` 分别展开为 `cd ..`、`cd ../..`、`mkdir -p` 和 `sudoedit`。`take <目录>` 创建目录，成功后切换到该目录。
- `plugins: { autopair: true }` 在交互会话里为括号和引号启用成对插入、删除和跳过闭合符。它会为括号、引号、退格和 Tab 注册绑定。Fish 尚未设置 `fish_key_bindings` 时，插件按默认键位注册。可在后加载的 `config.fish` 中重设绑定。
- `plugins: { systemd: true }` 将 `sc`、`scu`、`jr`、`jru` 分别展开为 `systemctl`、`systemctl --user`、`journalctl`、`journalctl --user`。该插件提供可自动加载的 `systemctl` 函数。当第一个参数是插件列出的系统管理子命令（如 `restart`）且参数中没有 `--user` 时，函数通过 `sudo` 转发。其他调用直接转发给 `systemctl`。可用 `command systemctl` 直接调用系统命令。

插件脚本和许可证随 dotm 分发。构建与 Fish 启动都可离线完成。

### 工具集成与登录 shell

已启用的集成在交互启动块内先初始化 fzf，再初始化 zoxide。新版 Shell feature 默认按 `shell/tools` 的有效软件包清单启用对应集成。单独调用 Fish 模块时由调用方提供所需命令。

- `fzf --fish` 注册上游快捷键，可能替换当前会话中的同键绑定。可在后加载的 `config.fish` 中重设绑定，或用 `integrations: { fzf: false }` 关闭初始化。
- `zoxide init fish --no-cmd` 加载目录跟踪和跳转功能。模块只为启动时尚无同名命令或缩写的 `z`、`zi` 分别注册跳转函数，保留已有命令和缩写，包括旧版 Fish 的通用缩写。`zi` 使用 fzf 进行交互选择，即使关闭 fzf 的 Fish 快捷键，也需要可用的 `fzf` 命令。

`as_login_shell: true` 以默认优先级提交账户声明，允许主机用核心 `login_shell` 指定其他路径。主机也可用 `as_login_shell: false` 覆盖同一用户从 feature 继承的 `true`。目标账户需要已存在，或另有显式的 `account` 创建声明。

### 路径与文件内容

`config_dir:` 接受绝对路径或以 `~/` 开头的规范路径。路径分量须非空，并避开 `.`、`..` 及控制字符。`path_prepend:` 的条目接受绝对路径或 `~/` 路径，禁止冒号与控制字符。`~/` 由目标用户的 Fish 展开。`fish_add_path --path --move --prepend` 按声明顺序将已存在的目录移到 `PATH` 前部，忽略不存在的目录，避免向用户的 universal variables 写入持久状态。

`functions: { mkcd: 'mkdir -p -- $argv[1]; and cd -- $argv[1]' }` 以映射键为函数名，在非空函数体前后生成 `function mkcd` 与 `end`。完整函数脚本写为 `{ script: resource_text("mkcd.fish") }`，由脚本定义与映射键同名的函数。补全值是非空的原生 Fish 脚本，例如 `"complete -c mytool -f -a 'start stop'"`，也可直接传 `resource_text("mytool.fish")`。独立脚本接受 LF 和 CRLF 换行。生成文件时会移除源文本开头的 UTF-8 BOM，再加统一管理头。这些脚本以目标用户的身份运行。

`extra_config:` 接受多行字符串或单行字符串数组，允许制表符，拒绝其他控制字符，保留行序。仅含空白行且无其他启动设置时省略启动片段。注释可以单独部署。此参数位于交互判断块之后，适用于所有新 Fish 进程。依赖终端的语句可自行放在 `if status is-interactive` 块中。附加代码可以调整前面生成的设置，最终效果遵循 Fish 的执行顺序。

<!-- #endregion params -->

## 受管资源与生效机制

### 受管资源

<!-- #region resources -->

| 资源 | 属主与权限 | 触发条件 | 说明 |
| --- | --- | --- | --- |
| 官方包 `fish` | 由 pacman 管理 | `package: "fish"` | 按主机补装缺失软件包。 |
| `conf.d/50-dotm.fish` | 目标用户，`0600` | 有环境、路径、交互设置或有效附加行 | 在用户的 `config.fish` 之前加载。默认快捷缩写和插件启动配置也写入此处。 |
| `functions/<函数名>.fish` | 目标用户，`0600` | 存在该名称的函数 | 由 Fish 按函数名查找并加载，包括默认的 `take`、已启用插件提供的函数和显式声明的函数。 |
| `completions/<命令名>.fish` | 目标用户，`0600` | 存在该名称的补全 | 由 Fish 在请求已安装命令或已定义函数的补全时加载。 |
| 账户登录 shell | 由管理员变更 | `as_login_shell: true` 或撤回已登记的切换 | 配置写入完成后由核心账户声明设置，新登录时生效。 |

三个文件位置均以 `config_dir:` 为基准，首行均为 `# Managed by dotm (builtin/shell/fish)`。关闭默认快捷项且只声明函数或补全时，仅生成对应的具名文件。同名用户补全文件优先于软件包自带的补全，应用前应核对需要保留的候选项。用户的 `config.fish`、通用变量存储 `fish_variables` 以及其他名称的脚本由用户继续维护。

<!-- #endregion resources -->

### 校验与生效

<!-- #region validation -->

- 发起端校验参数、路径、名称和映射冲突，按名称排序生成配置。发起端无需安装 Fish。`resource_text` 从调用方的资源目录读取原文并纳入输入指纹，构建缓存可复用。
- 对每个待写入的 Fish 文件，目标端在备份和替换前以目标用户运行 `/usr/bin/fish --no-config --no-execute %s`。语法错误会阻止该文件的替换和新增备份。若跳过包声明，目标端须另行提供 `/usr/bin/fish`。
- 语法检查不执行启动代码。用新 Fish 会话核对别名调用、脚本依赖以及实际补全结果。设置项依次加载环境与 PATH、交互工具集成、autopair、其余交互设置以及 `extra_config:`，用户的 `config.fish` 可再覆盖这些设置。查找不到工具命令时跳过该项初始化。
- 登录 shell 按核心账户声明校验。成功写入配置后才执行变更，再核对账户的实际登录路径。

<!-- #endregion validation -->

## 安全边界、备份与撤回

<!-- #region withdrawal -->

首次接管已有同名文件时，dotm 将原件保存至目标端私有目录。Fish 代码可能在打开终端、调用函数或请求补全时执行。脚本应来自受信任的配置仓库，模块参数按普通明文进入配置包。

1. 删除单个设置，或用同键 `nil` 撤回继承项。用 `path_prepend: nil` 关闭路径前置。可用 `shortcuts: false` 禁用默认快捷项，用 `plugins: { autopair: false, systemd: false }` 禁用插件。移除函数或命令补全后，在 `plan` 中核对相应的删除候选，在 `apply` 时选择处理方式。若保留插件的函数文件，Fish 仍可自动加载它们，例如禁用 systemd 插件后仍可调用保留下来的 `systemctl` 函数。
2. 移除整模块或最后一项启动配置后，预览并处理剩余文件的撤回。已安装的软件包与用户目录保留。如果 dotm 实际将该账户切换到了 `/usr/bin/fish`，撤回登录 shell 声明时还会在账户身份和当前路径均匹配的情况下切回 `/usr/bin/bash`。要保留当前路径并放弃撤回，先应用 `as_login_shell: false`。
3. 恢复首次接管前的文件时，在交互式应用中选择恢复原件并核对属主与权限。
4. 保留当前可用终端，另开 Fish 检查启动环境、调用函数并尝试命令补全。若启动代码妨碍交互，可用 `fish --no-config` 打开跳过启动配置的会话进行排查。

<!-- #endregion withdrawal -->

[落盘前校验与备份](../target.md#writes) · [文件撤回](../target.md#withdrawal) · [登录 shell 声明](../system-resources.md#accounts) · [Fish 配置文件](https://fishshell.com/docs/current/language.html#configuration-files)

随包提供的插件源代码见 [autopair 1.0.4](https://github.com/jorgebucaran/autopair.fish/tree/1.0.4) 和 [fish-systemd `4e922a2`](https://github.com/wawa19933/fish-systemd/tree/4e922a2)。
