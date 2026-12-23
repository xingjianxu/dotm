# dotm diff

比较上次成功部署、当前工作区和目标机实机上受管文件的内容差异。

## 用法

```text
dotm diff [--host <NAME>] [--json] [PATH]
```

## 功能说明

- 每次检查一台主机，可指定单个受管文件或子树目录，省略 `[PATH]` 时扫描全部受管文件。
- 省略 `--host` 时检查本机；显式指定 `--host` 时通过 OpenSSH 连接远程主机。
- 需要特权读取的文件通过目标机的 `dotm.socket` 读取。

## 参数与选项

| 名称 | 类型 | 说明 |
| --- | --- | --- |
| `[PATH]` | 可选参数 | 要对比的目标文件或子树路径（绝对路径或带引号的 `~/路径`）。 |
| `--host <NAME>` | 选项 | 通过 SSH 检查指定远程主机，而不是本机。 |
| `--json` | 开关 | 输出单行机器可读 JSON 报告。 |

## 输出与退出码

- 文本模式下在终端自动启用彩色差异输出。详见[颜色、图标与输出模式](../cli.md#report-output)。
- 退出码规则见[退出码与 `--json` 输出](../cli.md#退出码与-json-输出)。

## 使用示例

```bash
# 对比本机所有受管文件
dotm diff

# 对比远程主机的指定配置文件
dotm diff --host lab /etc/ssh/sshd_config

# 对比用户目录子树并输出 JSON
dotm diff '~/.config/fish' --json
```

## 相关页面

- [命令行参考](../cli.md)
- [dotm pull](./pull.md)
- [导入现有配置](../import.md#pull)
