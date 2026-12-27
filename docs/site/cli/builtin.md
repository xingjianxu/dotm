# dotm builtin

从已安装的静态目录查询内置 `module` 与 `feature`，查看固有作用域、参数默认值、依赖、端口名、文档链接和调用示例。

## 用法

```text
dotm builtin [list] [--kind all|module|feature] [--scope system|user] [--filter <关键词>]
                  [--json] [--color auto|always|never]
dotm builtin info <名称> [--kind module|feature] [--json] [--color auto|always|never]
```

可在任意目录运行，包括没有安装 Ruby 或没有配置仓库的纯目标机。

## 子命令

### `list` {#list}

列出可用的内置 `module` 和 `feature`，按名称排序。省略 `list` 时仍可传入筛选选项。

#### 选项

| 选项 | 取值与默认 | 说明 |
| --- | --- | --- |
| `--kind <KIND>` | `all`（默认）、`module`、`feature` | 按内置单元类型筛选。 |
| `--scope <SCOPE>` | `system`、`user` | 按固有作用域筛选。 |
| `--filter <关键词>` | 非空字符串 | 按名称、摘要或软件包名关键词筛选。 |
| `--json` | 开关 | 输出机器可读 JSON。 |
| `--color <MODE>` | `auto`（默认）、`always`、`never` | 控制文本输出颜色。 |

### `info` {#info}

查看指定内置单元的详细信息，包括固有作用域、参数与默认表达式、调用示例、依赖、端口名及文档链接。

#### 参数与选项

| 名称 | 类型 | 说明 |
| --- | --- | --- |
| `<名称>` | 必填参数 | 内置单元名称，支持裸名或带 `builtin/` 前缀。 |
| `--kind <KIND>` | 选项 | 指定类型（`module` 或 `feature`）。当内置 module 与 feature 同名时必须指定。 |
| `--json` | 开关 | 输出机器可读 JSON。 |
| `--color <MODE>` | 选项 | 控制文本输出颜色（`auto`、`always`、`never`）。 |

## 输出与退出码

- `--json` 输出包含 `schema_version: 1`；`list` 的条目位于 `units`，`info` 的详情位于 `unit`。
- 找不到指定单元时返回 `1`；名称存在歧义（未指定 `--kind`）时返回 `2`。详见[退出码与 `--json` 输出](../cli.md#退出码与-json-输出)。

详情中的 `params` 在声明类型时包含 `type`。`default_expr` 保留默认值表达式或惰性求值块，可用来确认端口来源。

## 使用示例

```bash
# 列出所有系统级且与 ssh 相关的内置单元
dotm builtin --scope system --filter ssh

# 以 JSON 查看某个内置 module 详情
dotm builtin info network/sshd --kind module --json

# 使用 builtin/ 前缀查看 feature
dotm builtin info builtin/base
```

## 相关页面

- [命令行参考](../cli.md)
- [内置配置单元总览](../builtin/index.md)
