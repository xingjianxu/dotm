# dotm apply

在目标机上自动准备配置包、加锁重算计划、执行预检并应用配置变更。这是日常部署的主要入口。

## 用法

```text
dotm apply [--host <NAME> ...] [--json] [--color auto|always|never]
           [--icons auto|unicode|emoji|ascii|never] [--verbose]
           [--bundle <SHA256-OR-PATH> [--strict-bundle]]
```

## 功能说明

- 自动为每台目标主机准备配置包（存在有效缓存时直接复用）。
- 在目标机获取独占锁后重算计划，预检通过后展示本轮变更并执行。
- 常规变更自动应用。在交互终端中遇到删除候选时，会逐项询问如何处理；非交互模式下按安全规则保留并报告。
- 省略 `--host` 时操作本机（特权操作经由本机 `dotm.socket` 执行）；只要显式传入 `--host`，即使名称与本机相同，也会通过 SSH 连接目标机。

## 参数与选项

| 选项 | 取值与默认 | 说明 |
| --- | --- | --- |
| `--host <NAME>` | 可重复 | 指定目标主机名，可重复传入以批量部署。并发数由用户级 `jobs` 控制（默认 `4`）。 |
| `--json` | 开关 | 将无色机器可读 JSON 报告写入标准输出，诊断仍写入标准错误。 |
| `--color <MODE>` | `auto`（默认）、`always`、`never` | 控制文本报告颜色。也可通过非空 `NO_COLOR` 环境变量关闭自动着色。 |
| `--icons <MODE>` | `auto`（默认）、`unicode`、`emoji`、`ascii`、`never` | 控制文本报告的标题图标。 |
| `--verbose` | 开关 | 在文本报告中展开未变更资源、差异详情和声明来源。 |
| `--bundle <SHA256-OR-PATH>` | 摘要或路径 | 优先复用指定配置包。找不到或已失效时按当前工作区重新选包或构建，并给出提示。`-` 为内部标准输入传输协议入口。 |
| `--strict-bundle` | 开关 | 必须与 `--bundle <SHA256-OR-PATH>` 同用。指定包缺失或不再匹配时返回 `4` 并停止该主机部署。不能与 `--bundle -` 同用。 |

## 输出与退出码

- 文本报告在终端自动启用彩色中文输出。详见[颜色、图标与输出模式](../cli.md#report-output)。
- `--json` 输出包含 `schema_version`、`command`（`"apply"`）和 `hosts` 数组；若发生撤回处置，对应主机条目还包含 `withdrawal_results`。
- 批量执行部分失败时，返回最严重的非零退出码，同时输出每台主机的结果。详见[退出码与 `--json` 输出](../cli.md#退出码与-json-输出)。

## 使用示例

```bash
# 部署当前本机
dotm apply

# 通过 SSH 部署单台主机并展开详情
dotm apply --host lab --verbose

# 批量部署多台主机并输出 JSON
dotm apply --host lab --host workstation --json

# 严格使用预先构建的配置包
sha=$(dotm build --host lab --json | jq -r .sha256)
dotm apply --host lab --bundle "$sha" --strict-bundle
```

## 相关页面

- [命令行参考](../cli.md)
- [dotm plan](./plan.md)
- [dotm build](./build.md)
- [安装与部署](../usage.md)
