# `system/sudo` 内置模块

## 定位与作用域

`system/sudo` 声明 `scope :system`，每台主机合并为一个系统级实例，负责安装 Arch 官方 `sudo` 软件包并管理 `/etc/sudoers.d/50-<dropin>` 规则文件。多个 `feature` 可各自声明所需的默认项与授权规则，由主机入口汇总、覆盖或取消。已设置 `default_user` 的主机可直接调用而无需包裹 `for_system`；显式置于 `for_user` 块内时输出构建告警并仍在系统作用域求值。[内置模块解析与合并](../declarations.md#builtin)

账号声明的 `nopasswd:` 由 `account` 汇总到 `/etc/sudoers.d/50-dotm-account-sudo`。账号规则生效或待撤回期间，此路径由账号功能专用。本模块可在其他 drop-in 声明细粒度规则。[账号免密 sudo](../system-resources.md#账号免密-sudo)

```ruby
use_module "system/sudo",
  rules: {
    wheel: { group: "wheel", nopasswd: true, commands: :all }
  }
```

## 参数与逃生舱

<!-- #region params -->

| 参数 | 类型 | 默认值 | 说明 |
| --- | --- | --- | --- |
| `dropin:` | `String` | `"dotm"` | 非空字符串，匹配 `\A[A-Za-z][A-Za-z0-9_-]*\z`。模块自动拼接 `50-` 前缀生成 `/etc/sudoers.d/50-<dropin>`；以数字开头时报错并提示省略序号。 |
| `package:` | `String \| nil` | `"sudo"` | 仅接受 `"sudo"` 或 `nil`。传 `nil` 省略包声明，目标机须另行提供 `/usr/bin/visudo`。 |
| `defaults:` | `Hash` | `{}` | **`by_key`** 按第一层选项键合并，仅接受下表所列键；主机用同键 `nil` 取消继承项。 |
| `rules:` | `Hash` | `{}` | **`by_key`** 按第一层规则键合并；主机可替换同键整条规则，或用同键 `nil` 取消继承项。 |
| `extra_config:` | `String \| Array<String> \| nil` | `nil` | 受控文本逃生舱。接受可含换行的字符串或单行字符串数组；允许制表符，拒绝其他控制字符；按传入顺序追加到规则文件末尾并由 `visudo -cf` 校验。 |

同键覆盖或取消须沿用原声明的键类型与拼写。合并后 `defaults:` 与 `rules:` 的键均按小写查重，大小写变体或同名 String/Symbol 键视为冲突并报错。

### `defaults:` 默认项

默认项按小写选项名字典序输出，被取消的项不生成指令：

| 选项键 | 类型 | 默认值 | 说明与生成指令 |
| --- | --- | --- | --- |
| `env_keep` | `String \| Array<String>` | 省略 | 单个环境变量名或非空数组，每项匹配 `\A[A-Za-z_][A-Za-z0-9_]*\z`；按首次出现去重，生成 `Defaults env_keep += "A B"`。 |
| `timestamp_timeout` | `Integer` | 省略 | 大于等于 `-1` 的整数，生成 `Defaults timestamp_timeout=<值>`。 |
| `passwd_tries` | `Integer` | 省略 | `1..10` 的整数，生成 `Defaults passwd_tries=<值>`。 |
| `pwfeedback`、`use_pty`、`insults` | `Boolean` | 省略 | `true` 生成 `Defaults <键>`，`false` 生成 `Defaults !<键>`。 |
| `secure_path` | `String` | 省略 | 以 `:` 分隔的非空绝对路径列表，每段须以 `/` 开头，禁止空段、空白、引号、反斜杠与控制字符；生成 `Defaults secure_path="<值>"`。 |

### `rules:` 授权规则

规则键须匹配 `\A[A-Za-z0-9_][A-Za-z0-9_-]*\z`。有效规则值为 Hash，仅接受以下字段（用户名与组名须遵循 `\A[a-z_][a-z0-9_-]*\$?\z`）：

| 字段 | 类型 | 默认值 | 说明 |
| --- | --- | --- | --- |
| `user:` / `group:` | `String \| Array<String>` | **二选一必填** | 接受单个用户名/组名或同类名称的非空数组；按首次出现去重并以 `, ` 连接；`group:` 由模块自动逐项添加 `%` 前缀。 |
| `hosts:` | `:all \| String \| Array<String>` | `:all` | `:all` 生成 `ALL`；也可传匹配 `\A[A-Za-z0-9][A-Za-z0-9._-]*\z` 的主机名/IP 标记或其非空数组（拒绝 `"ALL"` 字符串）。 |
| `run_as:` | `:all \| String \| Hash` | `:all` | `:all` 生成 `ALL:ALL`；也接受合法用户名、`"user:group"`，或含 `user:`/`group:`（至少一项非 `nil`，值为账号名或 `:all`）的 Hash（例如 `{ user: :all, group: "wheel" }` 生成 `ALL:wheel`，仅有组时生成 `:组`；拒绝 `"ALL"` 字符串）。 |
| `nopasswd:`、`setenv:`、`noexec:` | `Boolean` | `false` | 设为 `true` 时按 `NOPASSWD:`、`SETENV:`、`NOEXEC:` 顺序输出标签。 |
| `commands:` | `:all \| String \| Hash \| Array` | **必填** | `:all` 生成 `ALL`；也可传单条命令或非空命令数组，每条命令为绝对路径字符串或 `{ path:, args: }` 映射。 |
| `priority:` | `Integer` | `50` | `0..99` 整数。规则先按 `priority` 升序排列，同优先级按小写规则键字典序输出。 |

`commands:` 路径与参数转义规则：

- 程序路径须以 `/` 开头且后跟至少一个字符，禁止空白、控制字符、`,`、`:`、`=`、反斜杠、`#` 和双引号。
- 使用路径字符串、省略 `args:` 或传 `nil` 时仅输出路径，sudo 不限制参数；传 `""` 或 `[]` 时输出 `<路径> ""`，仅允许无参数调用。
- 其他情况下 `args:` 须为非空字符串数组，每项非空且不含控制字符；渲染时自动为 `#`、反斜杠、`,`、`:`、`=` 与空白添加反斜杠转义，再以空格连接（如 `["a #b", "c,d"]` 渲染为 `a\ \#b c\,d`）。
- 命令按首次出现的渲染结果去重，以 `, ` 连接。

<!-- #endregion params -->

## 受管资源与生效机制

### 受管资源

<!-- #region resources -->

| 资源 | 属主与权限 | 触发条件 | 说明 |
| --- | --- | --- | --- |
| `packages "sudo"` | — | `package:` 非 `nil`（默认 `"sudo"`） | 安装 Arch 官方 `sudo` 软件包。 |
| `/etc/sudoers.d` | `root:root`，`0750` | 始终声明 | 维护 sudoers drop-in 目录权限。 |
| `/etc/sudoers.d/50-<dropin>` | `root:root`，`0440` | 始终声明 | 整文件管理，首行为 `# Managed by dotm (builtin/system/sudo)`，依次输出默认项、规则与 `extra_config:`；均为空时仅输出注释行。 |

<!-- #endregion resources -->

### 校验与生效

<!-- #region validation -->

- **落盘前校验（`validate:`）**：目标端在替换规则文件前，对已写入内容并设好权限的同目录暂存文件执行 `/usr/bin/visudo -cf %s`。校验失败或超时时，原文件保持完好且不创建备份。
- **含点文件安全隔离**：目标机主配置 `/etc/sudoers` 须包含对 `/etc/sudoers.d` 的 `@includedir`。`sudo` 自动跳过目录中文件名含点（`.`）的条目，因此 dotm 的 `.dotm-*` 暂存文件与 `.bak` 首次覆盖备份均不会被载入生效。
- **远程提权前提**：通过 SSH 运行 `dotm apply --sudo` 需要目标机已具备非交互 `sudo -n` 提权授权以启动目标进程；模块只管理 sudoers 规则，用户及其组成员关系（如 `wheel`）须另行配置。

<!-- #endregion validation -->

[落盘前校验](../target.md#writes) · [首次覆盖备份](../target.md#backups)

## 安全边界、备份与撤回

<!-- #region withdrawal -->

- **首次覆盖备份**：首次替换未受管的 `/etc/sudoers.d/50-<dropin>` 时，dotm 在同目录保留 `.bak`（或顺延编号）备份；因文件名含点，不会被 `sudo` 加载。
- **撤回与恢复步骤**：
  1. **单项撤回**：取消或修改某条规则后重新 `apply` 会原子替换规则文件，该规则授予的权限在下一次 `sudo` 调用时立即收回；规则全部取消后文件仍由模块接管。
  2. **更改文件名或撤回整模块**：变更 `dropin:` 时旧路径进入受管文件删除候选流程；移除整个 `sudo` 模块后，已接管的规则文件列为删除候选，确认后才移除。远程变更前务必保留主机控制台或独立的提权通道，确保后续仍能执行 `dotm apply --sudo`。
  3. **恢复首次覆盖前的规则**：先移除对应声明并结束该文件管理，找到实际 `.bak` 或编号备份，将其复制到同目录下**文件名含点**的暂存文件并设为 `root:root`、`0440`，执行 `/usr/bin/visudo -cf <暂存文件>` 校验通过后再原子移回原路径（若原本无该文件，直接撤回新建文件即可）。
  4. **实机核验**：运行 `visudo -c` 检查整套 sudo 配置，并用 `sudo -l -U <账号>` 或目标账号执行 `sudo -n -l` 核对实际有效授权。

<!-- #endregion withdrawal -->

[受管文件撤回](../target.md#withdrawal) · [首次覆盖备份](../target.md#backups)
