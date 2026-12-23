# dotm env

在已部署的系统和当前账号环境变量下运行指定程序。

## 用法

```text
dotm env exec -- <PROGRAM> [ARGS]...
```

## 子命令

### `exec` {#exec}

读取 `/var/lib/dotm/environment.json` 与当前用户已部署的环境变量快照（包含 `PATH` 规则），叠加到当前继承环境后直接 `exec` 启动目标程序。可在纯目标机上直接运行。

#### 参数

| 参数 | 说明 |
| --- | --- |
| `-- <PROGRAM> [ARGS]...` | 必填。放在 `--` 之后的程序名及其参数，确保选项原样透传给目标程序。 |

## 使用示例

```bash
# 在受管环境中运行某个命令行工具
dotm env exec -- env
dotm env exec -- fish -c 'echo $PATH'
```

## 相关页面

- [命令行参考](../cli.md)
- [安装与部署](../usage.md)
