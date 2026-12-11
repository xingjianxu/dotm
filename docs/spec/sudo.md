# Sudo 内置模块

`builtin/sudo` 声明 `scope :system`，每台主机合并为一个系统实例。设置了 `default_user` 的主机可直接调用。显式放在 `for_user` 块内时，构建输出告警并仍在系统作用域求值。[内置模块解析与合并](declarations.md#builtin)

以下声明生成 `/etc/sudoers.d/50-dotm`，其中的规则行是 `%wheel ALL=(ALL:ALL) NOPASSWD: ALL`。

```ruby
use_module "builtin/sudo", rules: {
  wheel: {group: "wheel", nopasswd: true, commands: :all}
}
```

在另一台主机上可指定自定义名称。以下声明生成 `/etc/sudoers.d/50-admin`，允许 `ops` 组以 `root` 执行带指定参数的命令。

```ruby
use_module "builtin/sudo", dropin: "admin", rules: {
  ssh_status: {group: "ops", run_as: "root",
               commands: {path: "/usr/bin/systemctl", args: ["status", "sshd.service"]}}
}
```

## 参数

| 参数 | 默认值 | 规则 |
| --- | --- | --- |
| `dropin:` | `"dotm"` | 非空字符串，匹配 `\A[A-Za-z][A-Za-z0-9_-]*\z`。模块自动拼接固定前缀 `50-`，生成 `/etc/sudoers.d/50-<dropin>`。传入数字开头的名称时，构建报错并提示省略序号。 |
| `package:` | `"sudo"` | 只接受 `"sudo"` 或 `nil`。传 `nil` 时省略软件包声明，目标机须已有 `/usr/bin/visudo`。 |
| `defaults:` | `{}` | 按第一层键合并（`merge: :by_key`）。仅接受下表所列键。主机用同键的 `nil` 取消继承项。 |
| `rules:` | `{}` | 按第一层规则键合并（`merge: :by_key`）。主机可替换同键的整条规则，或传 `nil` 屏蔽。 |
| `extra_config:` | `nil` | 接受可含换行的字符串或单行字符串数组。允许制表符和字符串中的换行，拒绝其他控制字符。按传入顺序追加到默认项和规则之后。 |

同键覆盖使用相同类型和拼写的键。合并后，`defaults:` 和 `rules:` 的键转为小写检查重复。大小写变体或字符串与符号归一化为同名时，构建报错。

### 默认项

默认项按小写键名字典序输出。被取消的项不生成指令。

| 键 | 值与指令 |
| --- | --- |
| `env_keep` | 单个字符串或非空字符串数组，元素匹配 `\A[A-Za-z_][A-Za-z0-9_]*\z`。按首次出现去重，生成 `Defaults env_keep += "A B"`。 |
| `timestamp_timeout` | 大于等于 `-1` 的整数，生成 `Defaults timestamp_timeout=<值>`。 |
| `passwd_tries` | `1..10` 的整数，生成 `Defaults passwd_tries=<值>`。 |
| `pwfeedback`、`use_pty`、`insults` | `true` 生成 `Defaults <键>`，`false` 生成 `Defaults !<键>`。 |
| `secure_path` | 非空字符串，以冒号分隔绝对路径，每段须以 `/` 开头。禁止空白、引号、反斜杠、控制字符和空段，生成 `Defaults secure_path="<值>"`。 |

### 授权规则

规则键转为小写后须匹配 `\A[A-Za-z0-9_][A-Za-z0-9_-]*\z`。有效规则的值须为映射，只接受以下字段。用户名和组名遵循 `\A[a-z_][a-z0-9_-]*\$?\z`。

| 字段 | 规则 |
| --- | --- |
| `user:`、`group:` | 二选一。接受一个用户名或组名，或同类名称的非空字符串数组。按首次出现去重，多项用逗号和空格连接。组名逐项加 `%`。 |
| `hosts:` | 默认 `:all`。接受 `:all`、匹配 `\A[A-Za-z0-9][A-Za-z0-9._-]*\z` 的主机名或 IP 标记，或这些标记的非空字符串数组。按首次出现去重，拒绝 `"ALL"` 字符串。 |
| `run_as:` | 默认 `:all`，渲染为 `ALL:ALL`。也接受合法用户名、`"user:group"` 或仅含 `user:` 和 `group:` 的映射。映射至少有一个非 `nil` 值，每个值为合法账号名或 `:all`。例如 `{user: :all, group: "wheel"}` 渲染为 `ALL:wheel`。仅有组时生成 `(:组)`。拒绝 `"ALL"` 字符串。 |
| `nopasswd:`、`setenv:`、`noexec:` | 布尔值，默认 `false`。值为 `true` 时按上述顺序输出 `NOPASSWD:`、`SETENV:`、`NOEXEC:`。 |
| `commands:` | 必填。接受 `:all`、一条命令或非空命令数组。 |
| `priority:` | `0..99` 的整数，默认 `50`。规则按 `[priority, 小写规则键]` 升序输出。 |

每条命令为绝对程序路径字符串，或只含 `path:` 与可选 `args:` 的映射。程序路径在 `/` 后至少有一个字符，禁止空白、控制字符、`,`、`:`、`=`、反斜杠、`#` 和双引号。

- 省略 `args:` 或传 `nil` 时只输出路径，sudo 不限制参数。
- 传 `""` 或 `[]` 时输出 `<路径> ""`，只允许无参数调用。
- 其他情况下，`args:` 须为非空字符串数组，每项非空且不含控制字符。渲染时在 `#`、反斜杠、`,`、`:`、`=` 与空白前加反斜杠，再用空格连接。例如 `args: ["a #b", "c,d"]` 渲染为 `a\ \#b c\,d`。

命令按首次出现的渲染结果去重，再用逗号和空格连接。文件以 `# Managed by dotm (builtin/sudo)` 开头，随后为默认项、规则和 `extra_config:`，以换行结尾。各部分均无内容时，仅输出该注释行。

## 受管资源与撤回

| 资源 | 行为 |
| --- | --- |
| `packages "sudo"` | 通过 Arch 官方软件包声明安装 `sudo`。传 `package: nil` 时省略。 |
| `/etc/sudoers.d` | 目录归 `root:root`，权限为 `0750`。 |
| `/etc/sudoers.d/50-<dropin>` | 文件归 `root:root`，权限为 `0440`。声明 `validate: ["/usr/bin/visudo", "-cf", "%s"]`。 |

目标端在替换前用 `visudo -cf` 检查同目录暂存文件。校验通过后才按需备份并原子发布。sudo 通过主配置的 `@includedir` 读取规则文件，跳过文件名含点的条目，因此 `.dotm-*` 暂存文件和 `.bak` 备份均不会作为规则载入。[落盘前校验](target.md#writes) · [首次覆盖备份](target.md#backups)

撤回单条规则后，应用会原子替换规则文件。该规则提供的权限在下一次 sudo 调用时即被收回，其他规则仍按 sudo 策略生效。撤回整个模块时，已接管的规则文件按受管文件撤回规则列为删除候选。模块只管理 sudo 配置，用户及组成员关系另行配置。远程变更前应保留独立的提权授权或主机控制台，确保 `dotm apply --sudo` 在规则撤回后仍可启动目标进程。[受管文件撤回](target.md#withdrawal)

恢复首次覆盖前的规则时，先撤回该文件的最后一条声明并结束管理。根据应用记录找到实际的 `.bak` 或编号备份，在同目录建一个文件名含点的暂存文件，从备份复制内容并设置 `root:root` 和 `0440`。用 `visudo -cf <暂存文件>` 校验后原子替换原路径。运行 `visudo -c` 检查完整策略，再用 `sudo -l -U <账号>` 核对该账号的有效授权。无首次覆盖备份时，撤回新建的规则文件即可。
