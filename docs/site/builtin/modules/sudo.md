# `sudo` {#builtin-sudo}

`sudo` 管理 Arch Linux 上的 sudoers 规则文件。各 feature 可以分别声明所需权限，由主机入口汇总、覆盖或撤回。dotm 用目标机上的 `visudo` 校验生成内容，通过后才发布规则。

## 模块概览

| 项目 | 说明 |
| --- | --- |
| 单元类型 | 内置 Module，逻辑路径为 `builtin/modules/sudo/module.rb`。 |
| 固有作用域 | `scope :system`，每台主机合并为一个系统实例。`default_user` 下可直接调用，放在 `for_user` 内会告警并仍按系统作用域求值。 |
| 受管资源 | Arch 官方包 `sudo`、`/etc/sudoers.d` 和一个规则文件。 |

工作区有同名模块时，可用 `builtin/` 前缀指定内置版本。[内置配置单元的调用规则](../index.md#调用方式与查找优先级)

## 快速示例

### 让 `wheel` 组免密执行命令

```ruby
# hosts/lab.rb
default_user "alice"

use_module "sudo", extra_config: "Defaults lecture=never", rules: {
  wheel: {group: "wheel", nopasswd: true, commands: :all}
}
```

应用后，`/etc/sudoers.d/50-dotm` 包含以下内容。规则作用于目标机上已经属于 `wheel` 组的账号，组成员关系需另行配置。

```text
# Managed by dotm (builtin/sudo)
%wheel ALL=(ALL:ALL) NOPASSWD: ALL
Defaults lecture=never
```

### 自定义文件名并限制命令

下面的配置会在该主机上生成 `/etc/sudoers.d/50-admin`。授权 `ops` 组以 `root` 执行 `systemctl status sshd.service`，沿用 sudo 的密码策略。

```ruby
use_module "sudo", dropin: "admin", rules: {
  ssh_status: {group: "ops", run_as: "root",
               commands: {path: "/usr/bin/systemctl", args: ["status", "sshd.service"]}}
}
```

## 参数参考

| 参数 | 默认值 | 说明 |
| --- | --- | --- |
| `dropin:` | `"dotm"` | 用字母开头，后续可用字母、数字、下划线或连字符。dotm 自动拼接 `50-`，例如传 `"admin"` 生成 `50-admin`。 |
| `package:` | `"sudo"` | 通过 `packages "sudo"` 安装官方包。目标机已另行提供 `/usr/bin/visudo` 时，可传 `nil` 省略包声明。 |
| `rules:` | `{}` | 按规则键合并。主机使用同一个键替换整条规则，或赋值为 `nil` 取消。 |
| `defaults:` | `{}` | 按选项键合并。主机可用同键的 `nil` 取消继承项。 |
| `extra_config:` | `nil` | 接受可含换行的字符串或单行字符串数组。允许制表符，拒绝其他控制字符。按顺序追加到规则文件末尾，由 `visudo -cf` 校验。 |

### `rules:` 授权规则

规则键可以用字母、数字、下划线或连字符，首字符须为字母、数字或下划线。大小写变体重复时会报错。

| 字段 | 说明 |
| --- | --- |
| `user:` 或 `group:` | 二选一，可传名称字符串或非空数组。名称以小写字母或下划线开头，可包含小写字母、数字、下划线和连字符，末尾可带 `$`。组名由模块加上 `%`。 |
| `hosts:` | 默认 `:all`，也可传单个或非空数组形式的主机名、IP 标记。标记以字母或数字开头，后续可用字母、数字、点、下划线或连字符。 |
| `run_as:` | 默认 `:all`，生成 `ALL:ALL`。也可传用户名、`"root:wheel"` 一类的字符串，或 `{user: :all, group: "wheel"}` 一类的映射。映射中的用户和组可分别用账号名或 `:all`，至少指定一项。 |
| `nopasswd:`、`setenv:`、`noexec:` | 布尔值，默认 `false`。设置为 `true` 后分别生成 `NOPASSWD:`、`SETENV:`、`NOEXEC:`。 |
| `commands:` | 必填。`:all` 生成 `ALL`。也可传一条命令或非空命令数组，每条命令是绝对路径或 `{path:, args:}` 映射。 |
| `priority:` | `0..99` 的整数，默认 `50`。先按优先值升序输出，同优先值按小写规则键排序。 |

Ruby 声明使用 Symbol `:all` 表示通配符，生成的 sudoers 文件使用 `ALL`。

命令路径禁止空白、控制字符、`,`、`:`、`=`、反斜杠、`#` 和双引号。使用路径字符串、省略 `args:` 或传 `nil` 都允许运行该路径时带任意参数。`args: []` 或 `args: ""` 只允许无参数调用。传入参数数组时，每项须为不含控制字符的非空字符串，模块会为其中的 `#`、反斜杠、`,`、`:`、`=` 和空白加反斜杠，再用空格连接。

### `defaults:` 默认项

默认项按小写选项名排序输出。大小写变体重复时会报错。

| 键 | 接受的值 |
| --- | --- |
| `env_keep` | 单个环境变量名或非空数组。名称须以字母或下划线开头，后续可用字母、数字和下划线。例如 `"EDITOR"` 生成 `Defaults env_keep += "EDITOR"`。 |
| `timestamp_timeout` | 大于等于 `-1` 的整数。 |
| `passwd_tries` | `1..10` 的整数。 |
| `pwfeedback`、`use_pty`、`insults` | `true` 启用，`false` 生成带 `!` 的禁用项。 |
| `secure_path` | 用 `:` 分隔的非空绝对路径列表，禁止空段、空白、引号、反斜杠和控制字符。 |

## 多个 feature 协作

为每条授权选择稳定的键。不同 feature 提供的规则和默认项可以并存。覆盖或取消继承项时，沿用 feature 声明中的键类型和拼写。

```ruby
# features/ssh-ops.rb
use_module "sudo", rules: {
  ssh_status: {group: "ops", run_as: "root", commands: [
    {path: "/usr/bin/systemctl", args: ["status", "sshd.service"]}
  ]}
}

# features/maintenance.rb
use_module "sudo", defaults: {use_pty: true, timestamp_timeout: 10}

# hosts/lab.rb
use_feature "ssh-ops"
use_feature "maintenance"
use_module "sudo", rules: {ssh_status: nil}, defaults: {timestamp_timeout: 5}
```

该主机取消 `ssh_status`，保留 `use_pty` 并将 `timestamp_timeout` 改为 `5`。规则全部取消后，文件仍由模块管理。

## 应用、校验与撤回

dotm 将 `/etc/sudoers.d` 设为 `root:root`、`0750`，将 `50-<dropin>` 设为 `root:root`、`0440`。目标机的 sudo 主配置须包含对该目录的 `@includedir`。替换前，dotm 对已经写入内容并设好权限的暂存文件执行 `/usr/bin/visudo -cf`。校验失败或超时时，原文件保留，本次不创建备份。sudo 跳过目录中名称含点的条目，因此 `.dotm-*` 和 `.bak` 文件不会被载入。[落盘前校验参数](../../ruby-api.md#file-validation)

从发起端预览并应用到远程主机。

```bash
dotm plan --host lab --sudo
dotm apply --host lab --sudo
```

SSH 应用通过 `sudo -n` 提权，需要目标机已有的授权才能启动目标进程。`sudo` 本身是 Arch 官方包，由 `pacman` 安装。若同一主机还声明了 `aur_packages`，另行准备 `paru` 和非 root 构建账号，并确认该账号具有所需的包安装授权。[远程应用与部署](../../usage.md)

用目标账号运行 `sudo -n -l` 检查有效规则。取消某条规则后再次应用会原子替换文件，该规则授予的权限立即收回。撤回整个模块时，已接管的规则文件会列为删除候选，确认删除后才移除。更改 `dropin:` 时，旧路径同样进入撤回流程。远程变更前应保留主机控制台或独立的提权授权，以便更新后仍可执行 `dotm apply --sudo`。

恢复首次覆盖前的策略时，先移除对应声明并结束该文件的管理。找到实际的 `.bak` 或编号备份，把它复制到同目录下文件名含点的暂存文件，设置 `root:root` 和 `0440`。先用 `visudo -cf <暂存文件>` 校验，再将其原子移回原路径。运行 `visudo -c` 检查整套 sudo 配置，并用 `sudo -l -U <账号>` 核对实际授权。
