# dotm config

查看或修改 dotm 的本地机器级和用户级 TOML 设置。

## 用法

```text
dotm config
dotm config set <KEY> <VALUE>
dotm config unset <KEY>
```

## 配置文件与配置键

dotm 有两份可选的 TOML 配置文件（默认值够用时均可省略）：

- **机器级**：`/etc/dotm/.current/config.toml`（`dotm` 组账号启用 `dotm.socket` 后可直接修改，否则需要 root 权限）。
- **用户级**：`$XDG_CONFIG_HOME/dotm/config.toml`（未设置时为 `~/.config/dotm/config.toml`）。

| 键名 | 所属文件 | 说明与取值 |
| --- | --- | --- |
| `host` | 机器级 | 为本机预设逻辑主机名，对所有账号和 SSH 部署生效。 |
| `aur_user` | 机器级 | 本机调用 `paru` 构建 AUR 包时使用的非 `root` 账号。 |
| `repo` | 用户级 | 配置工作区绝对路径。在工作区目录外运行时优先于 `/etc/dotm`。 |
| `jobs` | 用户级 | 批量部署多台主机时的最大并发数（正整数，默认 `4`；设为 `1` 表示串行）。 |

## 子命令

### 默认（无子命令）

显示当前全部生效设置、取值来源、实际选中的工作区路径以及对应的配置文件路径。

### `set` {#set}

设置指定配置项，自动写入对应的机器级或用户级 TOML 文件。

| 参数 | 说明 |
| --- | --- |
| `<KEY>` | 配置键名（`host`、`aur_user`、`repo`、`jobs`）。 |
| `<VALUE>` | 要写入的配置值。 |

### `unset` {#unset}

清除指定配置项，恢复默认行为。

| 参数 | 说明 |
| --- | --- |
| `<KEY>` | 要清除的配置键名。 |

## 使用示例

```bash
# 查看当前生效设置与工作区来源
dotm config

# 为本机绑定逻辑主机名与 AUR 构建账号
dotm config set host lab
dotm config set aur_user alice

# 为当前用户指定默认工作区与并发数
dotm config set repo /home/alice/dotfiles
dotm config set jobs 2

# 清除设置
dotm config unset jobs
```

## 相关页面

- [命令行参考](../cli.md)
- [安装与部署](../usage.md#workspace-discovery)
- [dotm init](./init.md)
