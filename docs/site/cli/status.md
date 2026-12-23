# dotm status

查看目标机的 dotm 版本、逻辑主机绑定、最近成功部署与最新应用摘要、部署历史、受管资源规模及待处理项目。

## 用法

```text
dotm status [--host <NAME> ...] [--history [N]] [--no-workspace]
            [--verbose] [--json] [--color auto|always|never]
            [--icons auto|unicode|emoji|ascii|never]
```

无需启动 Ruby。省略 `--host` 时查看本机；显式指定 `--host` 时通过非交互 OpenSSH 查询远程主机。

## 参数与选项

| 选项 | 取值与默认 | 说明 |
| --- | --- | --- |
| `--host <NAME>` | 可重复 | 选择远程 SSH 主机名或地址，可重复指定。 |
| `--history [N]` | `1..=100`，省略 `N` 时为 `5` | 显示最近 `N` 次应用记录。 |
| `--no-workspace` | 开关 | 跳过工作区发现以及与本地配置包缓存的对照。 |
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
dotm status --host lab --host workstation --history 10 --verbose

# 在纯目标机上跳过工作区检查并输出 JSON
dotm status --no-workspace --json
```

## 相关页面

- [命令行参考](../cli.md)
- [dotm doctor](./doctor.md)
- [dotm apply](./apply.md)
