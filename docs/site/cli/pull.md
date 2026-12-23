# dotm pull

把目标机上受管文件的实机修改同步回当前配置工作区。

## 用法

```text
dotm pull [--host <NAME>] [--json] [--dry-run] [--delete]
          [--allow-shared] [--secret] [PATH]
```

## 功能说明

- 每次处理一台主机；省略 `--host` 时操作本机，显式指定 `--host` 时通过 SSH 访问目标机。
- 需要特权读取的文件通过目标机的 `dotm.socket` 读取。
- 预演（`--dry-run`）和正式回收遇到安全阻塞时，均返回退出码 `4`。
- 注意：拉取配置仓库 Git 上游提交请使用 [`dotm repo pull`](./repo.md#pull)。

## 参数与选项

| 名称 | 类型 | 说明 |
| --- | --- | --- |
| `[PATH]` | 可选参数 | 指定目标文件或子树（绝对路径或带引号的 `~/路径`）。省略时扫描全部受管文件。 |
| `--host <NAME>` | 选项 | 通过 SSH 读取指定远程主机，而不是本机。 |
| `--json` | 开关 | 输出单行机器可读 JSON 报告。 |
| `--dry-run` | 开关 | 仅预演检查，不写入工作区改动。 |
| `--delete` | 开关 | 允许删除递归目录源中在目标端已缺失的文件。 |
| `--allow-shared` | 开关 | 允许修改被多个主机或路径共享的源文件。 |
| `--secret` | 开关 | 允许更新整文件加密的敏感项。 |

## 使用示例

```bash
# 先预演回收远程主机的指定文件
dotm pull --host lab --dry-run /etc/ssh/sshd_config

# 正式回收改动回工作区
dotm pull --host lab /etc/ssh/sshd_config

# 允许更新共享源文件与删除目录中缺失的条目
dotm pull --host lab --allow-shared --delete '/etc/example.d'
```

## 相关页面

- [命令行参考](../cli.md)
- [dotm diff](./diff.md)
- [按路径回收、确认共享和删除](../import.md#pull)
- [dotm repo](./repo.md)
