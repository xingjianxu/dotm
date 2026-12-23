# dotm import

将运行命令的机器上的文件、目录或符号链接导入当前配置工作区，并自动生成或更新对应的 Ruby 声明。

## 用法

```text
dotm import <LOCAL-PATH> <DESTINATION.RB> [--user <ACCOUNT>]
            [--as <RELATIVE-NAME> | --secret <WORKSPACE-PATH.AGE>]
            [--exclude <PATTERN> ...] [--dry-run] [--json]
```

## 功能说明

- 从当前机器采集文件、目录或符号链接到配置仓库。文件名中的冒号按字面字符处理。
- 读取来源遇到权限不足时，自动通过发起端本机的 `dotm.socket` 完成特权读取。
- 导入目录时可重复指定 `--exclude` 跳过匹配项，并把排除规则一并写入 Ruby 声明。
- 使用 `--secret` 可将单个敏感文件直接加密保存到工作区 `.age` 路径（与 `--as`、`--exclude` 互斥）。

## 参数与选项

| 名称 | 类型 | 说明 |
| --- | --- | --- |
| `<LOCAL-PATH>` | 必填参数 | 本机要导入的文件、目录或符号链接路径。 |
| `<DESTINATION.RB>` | 必填参数 | 写入或更新的目标 `.rb` 声明文件路径。 |
| `--user <ACCOUNT>` | 选项 | 以指定账号身份读取本地路径并生成相应用户作用域声明。 |
| `--as <RELATIVE-NAME>` | 选项 | 指定导入内容在工作区内的相对名称。与 `--secret` 互斥。 |
| `--secret <WORKSPACE-PATH.AGE>` | 选项 | 将导入文件加密保存到指定的工作区相对 `.age` 路径。与 `--as`、`--exclude` 互斥。 |
| `--exclude <PATTERN>` | 可重复选项 | 跳过匹配此模式的条目，可重复传入。与 `--secret` 互斥。 |
| `--dry-run` | 开关 | 检查来源与目标并预览将写入的路径及 Ruby 声明。保留工作区文件。 |
| `--json` | 开关 | 输出单个结构化报告。 |

## 预演与 JSON {#preview}

预演使用正式导入的来源读取、声明生成及冲突检查。报告列出将写入的配套文件及新增或修改的 Ruby 声明，工作区无写入。`-C` 可从工作区外选定工作区，相对参数仍从当前目录解析。

JSON 包含 `schema_version: 1`、`command: "import"`、`dry_run`、`destination`、`written_files`、`declaration`、`exit_code` 和 `errors`。成功时 `destination` 是声明文件的工作区相对路径，`written_files` 列出实际写入或预演拟写入的相对文件路径。声明没有变化时 `declaration` 为 `null`。

## 使用示例

```bash
# 先预演，再导入系统级配置文件
dotm import /etc/ssh/sshd_config modules/sshd.rb --dry-run --json
dotm import /etc/ssh/sshd_config modules/sshd.rb

# 导入用户目录并排除缓存文件
dotm import ~/.config/fish features/shell.rb --user alice --exclude 'fish_variables'

# 导入敏感文件并直接加密为工作区密文
dotm import /etc/example/token hosts/lab.rb --secret secrets/example-token.age
```

## 相关页面

- [命令行参考](../cli.md)
- [导入现有配置](../import.md)
- [dotm sync pull](./sync.md#pull)
- [dotm secret](./secret.md)
