# dotm plan

对比当前工作区声明与目标机实机状态，以只读方式预览变更项、待执行动作和删除候选。

## 用法

```text
dotm plan [-H <NAME> ... | --all] [--json] [--color auto|always|never]
          [--icons auto|unicode|emoji|ascii|never] [--verbose]
          [--bundle <SHA256-OR-PATH> [--strict-bundle]]
```

## 功能说明

- 只读预览，不会修改目标机状态。
- 省略主机选择时检查本机。显式指定主机或使用 `--all` 时通过 SSH 连接，即使选中的名称与本机相同。
- 目标机先核对新版 DSL 包要求的 Arch Linux 平台。平台不符时返回 `4`，读取标识所需权限不足时返回 `3`。 [新版顶层 DSL](../top-level-dsl.md)
- 完整预览返回 `0`，包括发现待变更项的情况。

## 参数与选项

| 选项 | 取值与默认 | 说明 |
| --- | --- | --- |
| `-H, --host <NAME>` | 可重复或逗号分隔 | 指定要预览的主机。 |
| `--all` | 与主机选项互斥 | 通过 SSH 预览工作区中的全部主机。 |
| `--json` | 开关 | 将无色机器可读 JSON 报告写入标准输出，诊断写入标准错误。 |
| `--color <MODE>` | `auto`（默认）、`always`、`never` | 控制文本报告颜色。 |
| `--icons <MODE>` | `auto`（默认）、`unicode`、`emoji`、`ascii`、`never` | 控制文本报告的标题图标。 |
| `--verbose` | 开关 | 展开未变更资源、差异详情和声明来源。 |
| `--bundle <SHA256-OR-PATH>` | 摘要或路径 | 发起端按当前工作区校验指定包。指定包缺失或过期时，新版 DSL 主机返回 `4`。无版本标记的主机默认提示并选用当前工作区的包。 |
| `--strict-bundle` | 开关 | 必须与 `--bundle <SHA256-OR-PATH>` 同用。指定包缺失或不再匹配时返回 `4` 并停止该主机预览。 |

## 输出与退出码

- 文本报告在终端自动启用彩色中文输出。详见[颜色、图标与输出模式](../cli.md#report-output)。
- `--json` 返回包含 `schema_version`、`command`（`"plan"`）和 `hosts` 数组的对象。详见[退出码与 `--json` 输出](../cli.md#退出码与-json-输出)。

## 使用示例

```bash
# 预览本机变更
dotm plan

# 通过 SSH 预览远程主机并展开声明来源
dotm -C ~/dotfiles plan -H lab --verbose

# 以纯文本或 JSON 导出预览报告
dotm plan --host lab --color never --icons never > plan.txt
dotm plan --host lab --json > plan.json
```

## 相关页面

- [命令行参考](../cli.md)
- [dotm apply](./apply.md)
- [dotm build](./build.md)
