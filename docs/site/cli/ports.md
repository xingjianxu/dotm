# dotm ports

在管理机离线查看一台或多台主机的端口值、占用状态与声明来源，或按名称读取单个生效端口值供脚本使用。

## 用法

```text
dotm ports [-H <NAME> ... | --all] [--json] [--color auto|always|never]
dotm ports get <NAME> [-H <NAME>] [--json]
```

无需 SSH 连接，也不会生成配置包。省略主机选择时按本机配置选择逻辑主机。

## 子命令

### 默认（端口列表）

按参数顺序输出每台主机的端口表，组内按端口名排序，展示端口值、状态、来源文件行号及其他占用来源。空表显示 `(无端口)`。

状态说明：`已占用`（JSON `active`）、`固定`（`fixed`）、`保留`（`reserved`）、`已定义`（`defined`）；可共享占用附带 `(共享)`。

#### 选项

| 选项 | 取值与默认 | 说明 |
| --- | --- | --- |
| `-H, --host <NAME>` | 可重复或逗号分隔 | 指定要离线查询的逻辑主机名。 |
| `--all` | 与主机选项互斥 | 查询工作区中的全部主机。 |
| `--json` | 开关 | 输出 `schema_version: 1`、`command: "ports"` 的 JSON 对象。 |
| `--color <MODE>` | `auto`（默认）、`always`、`never` | 控制文本表格颜色。 |

### `get` {#get}

按名称读取一台主机的单个生效端口值。成功时标准输出只有一行（列表写作 `8080,8081`，范围写作 `15888..15899`）。

#### 参数与选项

| 名称 | 类型 | 说明 |
| --- | --- | --- |
| `<NAME>` | 必填参数 | 端口名（以 ASCII 小写字母开头，仅含小写字母、数字和下划线，最长 64 字节）。 |
| `-H, --host <NAME>` | 选项 | 选择逻辑主机名，省略时使用本机默认主机。 |
| `--json` | 开关 | 输出单行 JSON（`schema_version: 1`、`command: "ports_get"`）。 |

## 输出与退出码

- `ports get` 在端口未定义时返回 `1`，端口名非法或发生端口冲突时返回 `2`。非法参数在 JSON 模式下也返回单个错误对象，文本模式将诊断写入标准错误。
- 多主机查询失败时，命令继续求值其余主机并返回各主机退出码的最大值。详见[退出码与 `--json` 输出](../cli.md#退出码与-json-输出)。

## 使用示例

```bash
# 查看当前主机或指定多台主机的端口表
dotm ports
dotm ports -H lab,workstation

# 在脚本中读取单个端口值
port=$(dotm ports get sshd --host lab)

# 输出 JSON
dotm ports --all --json
dotm ports get sshd --host lab --json
```

## 相关页面

- [命令行参考](../cli.md)
- [用端口表配置 OpenSSH 和防火墙](../examples.md#openssh-modules)
