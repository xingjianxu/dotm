# dotm status

查看目标机的 dotm 版本、逻辑主机绑定、最近成功部署与最新应用摘要、部署历史、受管资源规模及待处理项目。

## 用法

```text
dotm status [-H <NAME> ... | --all] [--history [N]] [--no-workspace]
            [--verbose] [--json] [--color auto|always|never]
            [--icons auto|unicode|emoji|ascii|never]
```

省略主机选择时查询本机。显式指定主机或使用 `--all` 时通过非交互 SSH 查询远程主机。工作区中的逻辑主机名可通过 `hosts.rb` 的 `ip:` 映射到地址。发起端使用 Ruby 求值地址映射。没有对应映射或没有工作区时可直接用 SSH 别名或 IP。

## 参数与选项

| 选项 | 取值与默认 | 说明 |
| --- | --- | --- |
| `-H, --host <NAME>` | 可重复或逗号分隔 | 选择要查询的远程逻辑主机名、SSH 别名或 IP。 |
| `--all` | 与主机选项互斥 | 通过 SSH 查询工作区中的全部主机。 |
| `--history [N]` | `1..=100`，省略 `N` 时为 `5` | 显示最近 `N` 次应用记录。 |
| `--no-workspace` | 开关 | 跳过与本地配置包缓存的对照。`--all` 仍从工作区选择主机，远程查询显式选中的工作区仍用于地址映射。 |
| `--verbose` | 开关 | 展开失败的资源、账号和动作，以及待撤回与待重试项目。敏感路径会脱敏。 |
| `--json` | 开关 | 输出机器可读 JSON 报告。 |
| `--color <MODE>` | `auto`（默认）、`always`、`never` | 控制文本报告颜色。 |
| `--icons <MODE>` | `auto`（默认）、`unicode`、`emoji`、`ascii`、`never` | 控制文本报告的标题图标。 |

## 输出与退出码

- 支持 `--color`、`--icons` 和 `--json`，详见[颜色、图标与输出模式](../cli.md#report-output)。
- 退出码规则见[退出码与 `--json` 输出](../cli.md#退出码与-json-输出)。

## 使用示例

```bash
# 查看本机状态
dotm status

# 查看远程多台主机的最近 10 次部署历史与详情
dotm status -H lab,workstation --history 10 --verbose

# 在纯目标机上跳过工作区检查并输出 JSON
dotm status --no-workspace --json
```

## 相关页面

- [命令行参考](../cli.md)
- [dotm doctor](./doctor.md)
- [dotm apply](./apply.md)
