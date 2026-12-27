# Fish 与命令行工具组合

## 定位与作用域

内置 feature `shell` 为 Arch 主机上的目标用户组合 Fish、文本搜索、文件浏览和目录跳转工具。它声明 `scope :user`，调用处须设置 `default_user` 或使用 `for_user`。Fish 软件包、启动配置与登录 shell 由 `shell/fish` 模块声明。同一主机和目标用户的模块参数统一汇总，系统软件包按主机去重。新版主机的附加工具由系统级模块 `shell/tools` 声明。

```ruby
default_user "alice"
use_feature "builtin/shell"
```

[Fish 模块参数](shell/fish.md#参数与逃生舱) · [系统监控与管理工具](system/base.md) · [终端附加工具](shell/tools.md) · [Feature 如何公开模块参数](declarations.md#feature-module-options) · [登录 shell 声明](system-resources.md#accounts) · [fzf 的 Fish 集成](https://github.com/junegunn/fzf#setting-up-shell-integration) · [zoxide 初始化](https://github.com/ajeetdsouza/zoxide#installation)

## 参数与逃生舱

<!-- #region params -->

| 参数 | 类型 | 默认值 | 说明 |
| --- | --- | --- | --- |
| `login_shell:` | `Symbol \| nil` | `:fish` | `:fish` 选择 `/usr/bin/fish`。显式传 `nil` 保留账户当前登录 shell，并解除此前的撤回登记。 |
| `package:` | `String \| Array<String> \| nil` | `["ripgrep", "fd", "fzf", "bat", "eza", "zoxide"]` | 选择一个附加工具或非空列表，限于默认值所列包名。传 `nil` 跳过附加包。新版转发到 `shell/tools` 的 `package:`。 |
| `fish:` | `Hash` | `{}` | 向 `shell/fish` 转发公开参数，包括 `env:`、`path_prepend:`、`integrations:` 和 `extra_config:`。传 `fish: { package: nil }` 跳过 Fish 包。登录 shell 由顶层 `login_shell:` 选择，`fish:` 中传入 `login_shell:` 或 `as_login_shell:` 会报错。 |

省略 `fish:` 中的 `path_prepend:` 时，`shell/fish` 使用模块默认值 `"~/.local/bin"`。传 `nil` 关闭前置，传单个路径或非空列表整体替换默认值。跳过 Fish 包安装仍会生成已启用的启动配置，目标机须提供 Fish 用于校验。

选择 `fzf` 和 `zoxide` 包时默认启用对应的 Fish 集成。新版主机可用 `use_module "shell/tools", package: %w[fzf fd]` 裁决。同一主机多个调用若给出不同的工具集合，主机须确定全机清单。裁决后的清单决定每个用户的默认集成。用 `fish: { integrations: { fzf: false } }` 可关闭该集成并继续安装所选工具。工具由目标机另行提供时，可以用 `fish: { integrations: { fzf: true } }` 启用对应的初始化。

同一账户可同时由其他 feature 配置 Fish。要为一台主机裁决冲突，用主机入口的 `use_module "shell/fish"` 指定该用户的模块参数。比如，传 `as_login_shell: false` 保留该用户的当前登录 shell 并清除撤回登记。若多个 feature 显式提供不同的 `path_prepend:`，须在主机入口显式裁决整个参数，包括需要保留的所有路径。对 `integrations:` 使用相同的 Symbol 键逐项覆盖，其他集成继续采用各自的汇总值。

<!-- #endregion params -->

## 受管资源与生效机制

### 受管资源

<!-- #region resources -->

| 资源 | 属主与权限 | 触发条件 | 说明 |
| --- | --- | --- | --- |
| 官方命令行工具包，见 `package:` 默认清单 | 由 pacman 管理 | 已用 `package:` 选中 | 按主机补装缺失的软件包。新版由 `shell/tools` 汇总并声明，`ripgrep` 提供 `rg`。 |
| 官方包 `fish` | 由 pacman 管理 | Fish 模块的 `package: "fish"` | 由 `shell/fish` 声明。 |
| `conf.d/50-dotm.fish`、具名函数和补全文件 | 目标用户，`0600` | 对应的 Fish 模块参数生效 | 由 `shell/fish` 生成，路径相对于该模块的 `config_dir:`。 |
| 账户登录 shell | 由管理员变更 | `login_shell: :fish` 或撤回已登记的切换 | 由 `shell/fish` 调用核心账户声明。首次创建账户需显式声明 `account`。 |

<!-- #endregion resources -->

### 校验与生效

<!-- #region validation -->

- 发起端校验包名、feature 参数以及汇总后的 Fish 模块参数。构建无需调用 Fish、fzf 或 zoxide，同一输入可复用缓存。
- 目标端由 `shell/fish` 对待写脚本执行 `/usr/bin/fish --no-config --no-execute`。通过校验并完成配置写入后，具备权限的应用才会切换登录 shell。
- 新交互和非交互 Fish 会话加载启动配置时，按目标用户的家目录展开 `~/`，将已有目录移到 `PATH` 前部。缺失的目录会跳过，dotm 不创建目录。该设置不写入 Fish 通用变量、PAM 或 systemd 用户环境。
- 新交互 Fish 会话使用 fzf 的原生启动脚本注册 `Ctrl+R`、`Ctrl+T`、`Alt+C`，并在支持的版本中注册 `Shift+Tab`。同键的会话绑定可能被替换，可通过后加载的 `config.fish` 重设，或关闭该项集成。
- zoxide 仅为启动时尚无同名命令或缩写的 `z`、`zi` 注册跳转函数，保留已有同名命令和缩写。`zi` 依赖 `fzf` 命令进行交互选择，包括关闭 fzf 快捷键的场景。启动时跳过找不到对应命令的集成。另行安装工具时须提供支持 `fzf --fish` 或 `zoxide init fish --no-cmd` 的版本。
- 登录 shell 变更在下一次登录时可见。用 `getent passwd` 查看账户路径，再开新会话检查启动和快捷键。

<!-- #endregion validation -->

## 安全边界、备份与撤回

<!-- #region withdrawal -->

`bind`、`btop`、`inetutils`、`iperf3`、`nmap`、`usbutils` 和 `wget` 已迁入 `system/base` 的默认清单。升级时把旧 `shell` 的 `package:` 中这些包移到 `system/base` 的 `package:`，也可通过工作区 module 的 `packages` 声明指定 Arch 包。若移出后没有要选用的 Shell 附加工具，传 `package: nil`。已安装的包会保留。

Fish 文件首次接管时保存原件。调整登录 shell 前，确认账户的 Bash 登录脚本及 SSH 命令依赖，保留一条可用的管理员会话。

1. 用 `fish: { path_prepend: nil }` 关闭路径前置。若这是最后一项启动配置，应用时需确认删除 `conf.d/50-dotm.fish`，保留旧文件会让前置继续生效。其他来源提供的路径会保留。
2. 撤回单项集成时用 `fish: { integrations: { fzf: nil } }` 或相应的工具键。要保留当前登录 shell 并解除自动切回登记，先应用 `login_shell: nil`。
3. 直接撤回 feature 时，预览可撤回的 Fish 文件与登录 shell。若账户仍使用 dotm 实际设置的 `/usr/bin/fish` 且身份匹配，应用会切回 `/usr/bin/bash`。原本已使用该路径，或手动换过 shell 的账户保留现状。已安装的软件包和 zoxide 的目录历史保留。
4. 恢复接管前的配置文件时，在交互式应用中选择恢复原件，并核对属主与权限。
5. 从新终端或 SSH 会话确认登录和快捷键。必要时可从已有会话运行 `fish --no-config` 诊断启动代码。

<!-- #endregion withdrawal -->
