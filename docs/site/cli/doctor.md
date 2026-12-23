# dotm doctor

检查发起端工具与配置，以及目标机的权限、状态库、特权套接字、密钥和 Arch 软件包环境。

## 用法

```text
dotm doctor [-H <NAME> ... | --all] [--strict] [--json]
            [--color auto|always|never] [--icons auto|unicode|emoji|ascii|never]
```

## 功能说明

- 省略主机选择时检查本机。显式指定主机或使用 `--all` 时通过非交互 SSH 检查远程机器，需预先完成 SSH 认证。可用逻辑名读取工作区 `hosts.rb` 中的地址映射，也可用 OpenSSH 别名或 IP。
- 存在配置工作区时，还会检查工作区公钥作为部署密钥的对照依据。
- 可在没有 Ruby 和配置仓库的纯目标机上直接运行，此时缺少 Ruby 仅产生警告。

## 参数与选项

| 选项 | 取值与默认 | 说明 |
| --- | --- | --- |
| `-H, --host <NAME>` | 可重复或逗号分隔 | 选择要检查的远程逻辑主机名、SSH 别名或 IP。 |
| `--all` | 与主机选项互斥 | 通过 SSH 检查工作区中的全部主机。 |
| `--strict` | 开关 | 存在警告时也返回非零退出码。 |
| `--json` | 开关 | 输出机器可读 JSON 报告。 |
| `--color <MODE>` | `auto`（默认）、`always`、`never` | 控制文本报告颜色。 |
| `--icons <MODE>` | `auto`（默认）、`unicode`、`emoji`、`ascii`、`never` | 控制文本报告的标题图标。 |

## 输出与退出码

- 支持 `--color`、`--icons` 和 `--json`，详见[颜色、图标与输出模式](../cli.md#report-output)。
- 使用 `--strict` 时，警告会使命令返回非零退出码。详见[退出码与 `--json` 输出](../cli.md#退出码与-json-输出)。

## 使用示例

```bash
# 检查本机环境
dotm doctor

# 检查多台远程主机并在有警告时失败
dotm doctor --all --strict --json
```

## 相关页面

- [命令行参考](../cli.md)
- [dotm status](./status.md)
- [常见问题与故障排查](../troubleshooting.md)
