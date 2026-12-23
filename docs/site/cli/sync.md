# dotm sync

比较工作区配置与目标机受管文件，或将选中的实机修改回收到配置工作区。

## 用法

```text
dotm sync [diff] [-H <NAME>] [--json] [PATH]
dotm sync pull [-H <NAME>] [--dry-run] [--delete] [--allow-shared] [--secret] [--json] [PATH]
```

每次处理一台主机。省略主机选项时读取本机，显式指定时通过 SSH 读取。需要特权读取的文件通过目标机的 `dotm.socket` 读取。可用目标机绝对路径或带引号的 `~/路径` 指定文件或子树。省略路径时检查所有受管文件。

## 子命令

### `diff` {#diff}

比较上次成功部署、当前工作区和实机文件。省略 `diff` 时也可直接给出选项和路径。完整比较即使发现冲突也返回 `0`。`--json` 输出 `command: "sync_diff"` 的对象。

### `pull` {#pull}

将选中的实机改动写回工作区。可用 `--dry-run` 核对回收项。预演和写回遇到安全阻塞时返回 `4`。报告列出拟修改或已修改的工作区相对路径。`--json` 输出 `command: "sync_pull"` 的对象，有路径时将它们列在 `workspace_paths`。

| 选项 | 用途 |
| --- | --- |
| `--dry-run` | 预演检查回收项，保留工作区文件。 |
| `--delete` | 允许删除递归目录源中在目标端已缺失的文件。 |
| `--allow-shared` | 允许修改被多个主机或路径共享的源文件。 |
| `--secret` | 允许加密回收整份敏感文件。 |

## 使用示例

```bash
# 比较本机所有受管文件
dotm sync

# 检查远程主机的配置文件
dotm sync diff -H lab /etc/ssh/sshd_config

# 预演并回收远程改动
dotm sync pull -H lab --dry-run /etc/ssh/sshd_config
dotm sync pull -H lab /etc/ssh/sshd_config
```

## 相关页面

- [命令行参考](../cli.md)
- [按路径回收、确认共享和删除](../import.md#pull)
- [dotm repo pull](./repo.md#pull)
