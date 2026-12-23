# dotm config

查看或修改 dotm 的本地机器级和用户级 TOML 设置。

## 用法

```text
dotm config [--json]
dotm config get <KEY> [--json]
dotm config set <KEY> <VALUE>
dotm config unset <KEY>
```

## 配置文件与配置键

dotm 有两份可选的 TOML 配置文件（默认值够用时均可省略）：

- **机器级**：`/etc/dotm/.current/config.toml`（`dotm` 组账号启用 `dotm.socket` 后可直接修改，否则需要 root 权限）。
- **用户级**：`$XDG_CONFIG_HOME/dotm/config.toml`（未设置时为 `~/.config/dotm/config.toml`）。

读取机器级配置时，`/etc/dotm/.current` 须为可访问的真实目录，`config.toml` 须为可读的普通文件。读取由系统权限决定，目录和文件均须使用真实路径，拒绝符号链接。特权更新要求已有配置文件为 `root:root 0644`。

| 键名 | 所属文件 | 说明与取值 |
| --- | --- | --- |
| `host` | 机器级 | 为本机预设逻辑主机名，对所有账号和 SSH 部署生效。 |
| `aur_user` | 机器级 | 本机调用 `paru` 构建 AUR 包时使用的非 `root` 账号。 |
| `repo` | 用户级 | 配置工作区绝对路径。在工作区目录外运行时优先于 `/etc/dotm`。 |
| `jobs` | 用户级 | 批量部署多台主机时的最大并发数（正整数，默认 `4`；设为 `1` 表示串行）。 |
| `color` | 用户级 | 文本颜色模式，取 `auto`、`always` 或 `never`，默认 `auto`。 |
| `icons` | 用户级 | 报告标题图标模式，取 `auto`、`unicode`、`emoji`、`ascii` 或 `never`，默认 `auto`。 |
| `confirm` | 用户级 | 指定 `apply` 是否默认请求应用前确认。取 `true` 或 `false`，默认 `false`。 |

## 子命令

### 默认（无子命令）

显示当前全部生效设置、取值来源、实际选中的工作区路径以及对应的配置文件路径。`--json` 返回 `command: "config"`，`settings` 中是每个键的值及来源，`files` 中是配置文件路径。

### `get` {#get}

读取一个生效值。文本模式只写一行值，查询未设置的键返回 `1`，未知键返回 `2`。若未选中有效工作区，`repo` 按未设置处理。`--json` 输出 `command: "config_get"` 和 `exit_code`。识别的键有 `key`、`value` 和 `source`，配置无效或键未知的诊断位于 `errors` 数组。

### `set` {#set}

设置指定配置项，自动写入对应的机器级或用户级 TOML 文件。

| 参数 | 说明 |
| --- | --- |
| `<KEY>` | 上表中的配置键名。 |
| `<VALUE>` | 要写入的配置值。 |

### `unset` {#unset}

清除指定配置项，恢复默认行为。

| 参数 | 说明 |
| --- | --- |
| `<KEY>` | 要清除的配置键名。 |

## 使用示例

```bash
# 查看当前生效设置与工作区来源
dotm config --json
workspace=$(dotm config get repo)

# 为本机绑定逻辑主机名与 AUR 构建账号
dotm config set host lab
dotm config set aur_user alice

# 为当前用户指定默认工作区与并发数
dotm config set repo /home/alice/dotfiles
dotm config set jobs 2
dotm config set color never
dotm config set confirm true

# 清除设置
dotm config unset jobs
```

## 相关页面

- [命令行参考](../cli.md)
- [安装与部署](../usage.md#workspace-discovery)
- [dotm init](./init.md)
