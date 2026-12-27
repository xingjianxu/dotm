# dotm init

创建本地配置工作区，或克隆 Git 配置仓库并完成本机初始化。

## 用法

```text
dotm init [--host <NAME>] [--json]
dotm init --new [PATH] [--host <NAME>] [--json]
dotm init <URL> [PATH] [--host <NAME>] [--aur-user <USER>]
          [-i|--identity <PATH>] [--json]
```

## 创建本地工作区 {#new}

不传位置参数时在当前目录创建工作区。有指定目录时使用 `--new <PATH>`。命令生成 `hosts/<名称>.rb` 和根目录的 `.gitignore` 规则 `/.current/`。`--host` 选择生成的主机入口名，默认使用系统 hostname。可以直接进入目录运行 `dotm check`，随后修改示例并运行 `dotm plan`。

新建主机入口的首条语句是 `dsl 2`。默认目标为 Arch Linux。克隆时保留仓库中的声明版本。无标记的旧主机继续使用旧语义。参见[顶层 DSL 与迁移](../top-level-dsl.md)。

已有 `hosts/` 或 `hosts.rb` 时返回 `4`。已有的普通 `.gitignore` 保留内容并补上所需规则。机器设置保持原状，Git 仓库可之后自行初始化。

```bash
dotm init --new ~/dotfiles
cd ~/dotfiles
dotm check
dotm plan
```

## 克隆 Git 仓库 {#clone}

URL 可以带协议或采用 `user@host:path` 形式，以 `.git` 结尾的地址也按克隆处理。用 `file://<绝对路径>` 从本地 Git 仓库克隆。其他本地路径须显式带上 `--new`，否则返回 `2`。

- 用调用者自己的 Git 和 SSH 凭据克隆。默认目标为 `/etc/dotm`，保留既有 `.current/`，有其他内容则返回 `4`。
- 系统工作区按 `root:dotm` 发布。根目录权限为 `0771`，子目录为 `0770`，普通文件为 `0660`，可执行文件为 `0770`。`dotm` 组账号可使用本机 `dotm.socket`，也可由 root 执行。
- 克隆至其他目录后，将绝对路径写入当前账号的 `repo` 设置。可用 `--host` 和 `--aur-user` 设置本机逻辑主机名和 AUR 构建账号。
- 用 `-i` 或 `--identity` 导入匹配仓库公钥的私钥。命令以 `root:root 0600` 写入 `/etc/dotm/.current/age.txt`，已有文件时拒绝覆盖。

```bash
dotm init git@github.com:example/dotm-config.git --host lab --aur-user alice
dotm init git@github.com:example/dotm-config.git --host lab -i ~/dotm-age.txt
dotm init file:///home/alice/source.git ~/dotfiles --json
```

## JSON 报告

两种模式都支持 `--json`。报告包含 `schema_version: 1`、`command: "init"`、`mode`（`new` 或 `clone`）、`workspace`、`host`、`aur_user`、`recipient`、`repo_updated`、`written_files`、`exit_code` 和 `errors`。脚手架模式的 `written_files` 列出实际新建或更新的工作区相对路径。克隆模式按仓库报告结果。

## 相关页面

- [命令行参考](../cli.md)
- [dotm config](./config.md)
- [dotm secret key](./secret.md#key)
- [安装与部署](../usage.md)
