# dotm check

在管理机离线检查配置工作区结构、主机 Ruby 声明、可离线判定的冲突和 age 密文头部格式，适合本地验证和 CI 流水线。

## 用法

```text
dotm check [-H <NAME> ... | --all] [--build] [--strict] [--json]
           [--color auto|always|never] [--icons auto|unicode|emoji|ascii|never]
```

## 功能说明

- 默认按名称检查工作区内所有逻辑主机。传入 `-H` 或 `--host` 时仅对所选主机求值。
- 全仓库检查时会列出未被任何主机引用的 `.age` 密文。
- 检查 age 密文头部可确认格式和收件人类型（不验证实际收件人归属）。
- 命令本身不写工作区，也不写入持久配置包缓存。由于求值会以当前账号执行工作区内的 Ruby 代码，请在可信的工作区运行。

## 参数与选项

| 选项 | 取值与默认 | 说明 |
| --- | --- | --- |
| `-H, --host <NAME>` | 可重复或逗号分隔 | 仅检查指定的逻辑主机名。 |
| `--all` | 与主机选项互斥 | 显式检查全部主机，与省略主机选择的行为相同。 |
| `--build` | 开关 | 额外在内存中生成并校验完整的配置包，不写入持久缓存。 |
| `--strict` | 开关 | 将告警计入失败，存在告警时返回退出码 `1`。 |
| `--json` | 开关 | 输出 `schema_version: 1` 的 JSON 对象。 |
| `--color <MODE>` | `auto`（默认）、`always`、`never` | 控制文本报告颜色。 |
| `--icons <MODE>` | `auto`（默认）、`unicode`、`emoji`、`ascii`、`never` | 控制文本报告的标题图标。 |

## 输出与退出码

- `--json` 输出包含工作区检查、各主机的统计与诊断，以及敏感项检查结果。
- 使用 `--strict` 时，任何告警都会使命令返回 `1`。其余错误按[退出码与 `--json` 输出](../cli.md#退出码与-json-输出)分类。

## 使用示例

```bash
# 检查整个工作区
dotm check

# 仅检查指定主机并校验内存构建的配置包
dotm check -H lab --build

# 在 CI 中将告警视为失败并输出 JSON
DOTM_WORKSPACE="$HOME/dotfiles" dotm check --all --build --strict --json
```

## 相关页面

- [命令行参考](../cli.md)
- [dotm build](./build.md)
- [dotm doctor](./doctor.md)
