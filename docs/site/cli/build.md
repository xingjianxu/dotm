# dotm build

在管理机离线读取当前工作区，为指定主机（或按本机规则选择的主机）构建 `.tar.zst` 配置包并写入本地缓存目录。

## 用法

```text
dotm build [--host <NAME> ...] [--json] [--color auto|always|never]
           [--icons auto|unicode|emoji|ascii|never]
```

## 功能说明

- 读取发起端当前工作区（包含未提交修改），调用 Ruby 求值并打包为 `.tar.zst` 配置包。
- 配置包缓存到 `$XDG_CACHE_HOME/dotm/bundles/`（默认 `~/.cache/dotm/bundles/`）。
- 不连接目标机，也不修改目标机状态。

## 参数与选项

| 选项 | 取值与默认 | 说明 |
| --- | --- | --- |
| `--host <NAME>` | 可重复 | 选择逻辑主机名，可重复指定以构建多台主机的配置包。省略时按本机配置选择当前主机。 |
| `--json` | 开关 | 每台成功主机向标准输出写入一行 JSON。 |
| `--color <MODE>` | `auto`（默认）、`always`、`never` | 控制文本报告颜色。 |
| `--icons <MODE>` | `auto`（默认）、`unicode`、`emoji`、`ascii`、`never` | 控制文本报告的标题图标。 |

## 输出与退出码

- 在交互终端中显示每台成功主机的包路径和 SHA-256 摘要。
- 通过管道、重定向或显式 `--json` 读取时，每台成功主机输出一行 JSON，包含 `host`、`path`、`sha256` 和 `workspace_fingerprint`。
- 参数错误返回 `2`，构建或求值失败返回非零退出码。详见[退出码与 `--json` 输出](../cli.md#退出码与-json-输出)。

## 使用示例

```bash
# 构建当前本机对应的配置包
dotm build

# 离线构建多台主机的配置包
dotm build --host lab --host workstation

# 在脚本中获取包路径或 SHA-256
dotm build --host lab --json | jq -r .path
dotm build --host lab --host workstation --json > bundles.jsonl
```

## 相关页面

- [命令行参考](../cli.md)
- [dotm plan](./plan.md)
- [dotm apply](./apply.md)
- [dotm check](./check.md)
