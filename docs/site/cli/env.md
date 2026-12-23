# dotm env

查看当前账号生效的已部署环境，输出 shell 赋值语句，或在受管环境中运行程序。纯目标机也可使用。

## 用法

```text
dotm env [--json]
dotm env -- <PROGRAM> [ARGS]...
dotm env exec -- <PROGRAM> [ARGS]...
dotm env export [--shell fish|sh]
```

## 查看环境

`dotm env` 显示系统层、当前账号层和合并结果。数据来自 `/var/lib/dotm/environment.json` 与当前账号家目录下的 `~/.local/state/dotm/environment.json`。

`--json` 输出 `schema_version: 1`、`command: "env"`、`exit_code`、`system`、`user` 和 `effective`。缺少的快照以 `null` 表示。合并结果中的 `vars` 只包含 dotm 部署的变量。有 PATH 规则时，`path` 是按规则重组后的目录数组。

## 子命令

### `exec` {#exec}

将已部署变量和 PATH 规则叠加到当前进程的继承环境，再直接启动指定程序。`dotm env --` 是简写，程序名及其参数均放在 `--` 后。

### `export` {#export}

输出可由 shell 载入的变量设置。有 PATH 规则时也输出基于当前 PATH 重组的结果。用 `--shell fish` 或 `--shell sh` 指定语法。省略选项时按 `$SHELL` 选择 Fish 或 POSIX sh 格式。

## 使用示例

```bash
dotm env --json
dotm env -- printenv EDITOR PATH
```

在 Fish 中载入环境。

```fish
dotm env export --shell fish | source
```

在 POSIX sh 中载入环境。

```sh
settings=$(dotm env export --shell sh) && eval "$settings"
```

## 相关页面

- [命令行参考](../cli.md)
- [安装与部署](../usage.md)
