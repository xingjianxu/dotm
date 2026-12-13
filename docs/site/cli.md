# 命令行参考

运行 `dotm --help`（或 `-h`）查看命令摘要，运行 `dotm --version`（或 `-V`）查看当前版本号。

## 命令速查

| 命令 | 一句话用途 |
| --- | --- |
| `dotm plan` | 预览配置与目标机实际状态的差异（只读）。 |
| `dotm apply` | 自动打包、重算计划并应用变更到目标机。 |
| `dotm build` | 仅在管理机离线构建 `.tar.zst` 配置包。 |
| `dotm ports` | 在管理机离线查看一台或多台主机的端口值、占用状态与声明来源。 |
| `dotm ports get` | 按名称读取一台主机的生效端口值，供脚本使用。 |
| [`dotm disk`](#disk) | 生成独立离线磁盘脚本，或准备 Snapper 签名包集。 |
| `dotm config` | 查看或修改本机与当前用户的本地配置。 |
| `dotm import` | 导入本机的文件、目录或符号链接，支持加密敏感文件。 |
| `dotm key` | 生成、编辑本地 age 私钥或导出公钥。 |
| `dotm secret` | 创建、编辑或重新加密仓库中的敏感配置项。 |
| `dotm decrypt` | 解密单个 `.age` 文件或加密的 `.bak` 备份。 |
| `dotm env exec` | 在已部署的系统和当前账号环境变量下运行指定程序。 |

## 核心部署命令：`plan`、`apply`、`build`

```bash
dotm build [--host <名称> ...]
dotm plan  [--host <名称> ...] [--sudo] [--json] [--bundle <SHA-256或路径> [--strict-bundle]]
dotm apply [--host <名称> ...] [--sudo] [--json] [--bundle <SHA-256或路径> [--strict-bundle]]
```

- **`dotm build`**：读取当前工作区，为每台指定主机（省略 `--host` 时按本机规则选择）构建配置包并缓存到 `$XDG_CACHE_HOME/dotm/bundles/`（默认 `~/.cache/dotm/bundles/`）。每台成功主机在标准输出打印一行 JSON，包含包路径和 `sha256`。
- **`dotm plan`**：对比声明与实机状态，展示变更项、来源文件、待执行动作和删除候选。完整检查后**即使存在待变更项，退出码也是 `0`**。
- **`dotm apply`**：日常入口。自动准备配置包（有有效缓存则复用），在目标机加锁重算计划，预检通过后写入。常规变更自动应用；若存在已撤回文件的删除候选，交互模式下会逐项询问处理方式。

### 常用选项

| 选项 | 作用说明 |
| --- | --- |
| `--host <名称>` | 指定目标主机，可重复传入以批量执行。**只要指定了 `--host`，`plan` 和 `apply` 就一定通过 SSH 连接**（即使名称和本机一样）；操作本机请省略此选项。 |
| `--sudo` | 显式请求目标端提权。本机 `apply` 省略时会自动按需提权；但单独运行 `plan`、以及所有通过 SSH 发起的远程操作，必须显式加上 `--sudo` 才会提权。 |
| `--json` | 将结构化结果作为单个 JSON 对象输出到标准输出，诊断信息写入标准错误，适合脚本和 CI 集成。 |
| `--bundle <摘要或路径>` | 优先复用指定包。找不到或已失效时按当前工作区重新选包或构建，并给出提示。 |
| `--strict-bundle` | 必须与 `--bundle <摘要或路径>` 同用。指定包缺失或不再匹配时返回 4，停止该主机的部署。不能与 `--bundle -` 同用。 |
| `--bundle -` | 内部传输协议入口：目标端从标准输入读取控制帧和配置包字节流。常规 SSH 和本机提权部署会自动使用，无需手动调用。 |

## 查询主机端口 {#ports}

```bash
dotm ports [--host <name> ...] [--json]
dotm ports get <name> [--host <name>] [--json]
```

省略 `--host` 时按本机配置选择主机。用 `dotm ports --host lab --host workstation` 按给定顺序查询两台主机，无需 SSH 连接。每个 `Host <name>:` 下按名称列出端口值、状态和来源文件行号，另有占用来源时附上 `claims`。空表显示 `(no ports)`。

`active` 表示已登记占用，`fixed` 表示固定端口，`reserved` 表示保留端口，`defined` 表示只设了值。可共享的占用带 `(shared)`。示例见[用端口表配置 OpenSSH 和防火墙](./examples.md#openssh-modules)。

脚本可以用 `get` 直接读取一个值。例如，若 `lab` 的 `sshd` 端口为 `2222`，下面的命令会将 `2222` 存入变量。

```bash
port=$(dotm ports get sshd --host lab)
```

成功时标准输出只有一行，列表写作 `8080,8081`，范围写作 `15888..15899`。端口未定义时返回 `1`，端口名非法或端口冲突时返回 `2`。端口名以 ASCII 小写字母开头，只能包含小写字母、数字和下划线，最长 64 字节。

## 磁盘脚本 {#disk}

<!--@include: ../spec/disks.md#disk-author-cli-->

两个命令在发起端执行。生成目标通过本工作区的逻辑主机名选择。把脚本带到离线安装环境，用 Bash 执行所需操作。选盘、预览、确认和安装过程见[离线分区与 Snapper](./disks.md)。

## 本地设置：`dotm config`

```bash
dotm config                     # 显示当前全部生效设置、来源和配置文件路径
dotm config set <键> <值>       # 设置指定项（自动写入对应的机器级或用户级 TOML）
dotm config unset <键>          # 清除指定项，恢复默认行为
```

dotm 有两份可选的 TOML 配置文件（默认值够用时两份文件均可省略）：
- **机器级配置**：`/etc/dotm/config.toml`（修改需要 root 权限，如 `sudo dotm config set host lab`）
- **用户级配置**：`$XDG_CONFIG_HOME/dotm/config.toml`，未设置时为 `~/.config/dotm/config.toml`

### 全部配置键

| 键名 | 所属文件 | 作用与取值 |
| --- | --- | --- |
| `host` | `/etc/dotm/config.toml` | 为本机预设逻辑主机名，对所有账号和 SSH 部署生效。 |
| `aur_user` | `/etc/dotm/config.toml` | 本机调用 `paru` 构建 AUR 包时使用的非 `root` 账号。 |
| `host_age_identity` | `/etc/dotm/config.toml` | 本机命令和目标端部署共用的主机 age 私钥绝对路径。 |
| `user_age_identities.<账号>` | `/etc/dotm/config.toml` | 为指定账号配置部署私钥绝对路径，同时作为该账号本机密钥命令的默认设置。 |
| `repo` | 用户级配置 | 在配置仓库目录之外运行 `dotm` 时默认使用的工作区绝对路径。 |
| `jobs` | 用户级配置 | 批量部署多台主机时的最大并发数（正整数，默认 `4`，设为 `1` 则逐台串行）。 |
| `age_identity` | 用户级配置 | 当前账号在本机执行密钥/解密命令时优先使用的 age 私钥绝对路径。 |

### TOML 文件示例

```toml
# /etc/dotm/config.toml
host = "lab"
aur_user = "alice"
host_age_identity = "/etc/age/host.key"

[user_age_identities]
alice = "/srv/home/alice/.keys/deploy.key"
```

```toml
# ~/.config/dotm/config.toml
repo = "/home/alice/dotfiles"
jobs = 4
age_identity = "/home/alice/.keys/interactive.key"
```

## 导入、密钥、敏感配置与环境命令

### 导入配置

```bash
dotm import <本机路径> <目标.rb> [--user <账号>] [--as <相对名称> | --secret <条目名>] [--exclude <模式> ...] [--sudo]
```

从运行命令的机器采集文件、目录或符号链接到配置仓库。冒号按文件名字符处理。读取受保护的文件时，显式传入 `--sudo` 为本机读取进程提权。整目录导入时可重复传入 `--exclude`，跳过匹配项并把规则写入 Ruby 声明。详见 [导入现有配置](./import.md)。

### 本地密钥与解密

```bash
dotm key <init|edit|public> [--system | -i <私钥路径>]
dotm decrypt <输入文件> [-i <私钥路径>] [-o <输出文件>]
```

- `key init` / `key edit` / `key public`：初始化、编辑本机 age 私钥或导出公钥。默认操作当前用户私钥，`--system` 操作主机私钥，`-i`（等价 `--identity`）指定特定文件。
- `decrypt`：解密 `.age` 密文或加密 `.bak` 备份，默认输出原始字节到标准输出，`-o`（等价 `--output`）写入新文件。

### 管理仓库中的敏感项

```bash
dotm secret set   --host <名称> (--system | --user <账号>) <条目名> [--from-file <路径>]
dotm secret edit  --host <名称> (--system | --user <账号>) <条目名> [-i <私钥路径>]
dotm secret rekey --host <名称> (--system | --user <账号>) <条目名> [-i <私钥路径>]
```

- `set`：从标准输入或 `--from-file` 读取内容并按主机当前授权加密保存。
- `edit`：解密到 `0600` 临时文件并用默认编辑器修改后重新加密保存。
- `rekey`：公钥授权变化后，用能解开旧密文的私钥按最新授权重新加密。

详细用法见 [敏感配置与密钥管理](./secrets.md)。

### 在受管环境中运行程序

```bash
dotm env exec -- <程序> [参数...]
```

读取目标机已部署的系统和当前用户环境变量快照（含 `PATH` 规则），叠加到当前继承环境后直接 `exec` 启动指定程序。不依赖 Ruby 和配置仓库，可在纯目标机直接运行。

## 退出码与 `--json` 输出

写脚本或做自动化集成时，可按以下退出码判断结果：

<!--@include: ../spec/cli.md#cli-exit-code-table-->

使用 `plan --json` 或 `apply --json` 时，标准输出返回单个 JSON 对象，顶层包含：
- `schema_version`：结构版本号
- `command`：当前命令名
- `hosts`：逐主机结果数组，每项包含 `host`、`status`、`exit_code`、`bundle_sha256`、`workspace_fingerprint`、`changes`、`delete_candidates`、`actions`、`incomplete_reasons`、`errors`（`apply` 如有撤回处置还包含 `withdrawal_results`）

批量执行部分失败时，进程返回最严重的非零退出码，同时仍输出每台主机的详细结果。完整字段定义见 [CLI 与 JSON 规范](https://github.com/xingjianxu/dotm/blob/master/docs/spec/cli.md#exit-codes)。

`dotm ports --host lab --json` 输出单个 JSON 对象，`schema_version` 为 `1`，`command` 为 `"ports"`。`hosts` 按查询顺序列出 `host`、`status`、`exit_code`、`ports` 和 `errors`。成功时 `errors` 为空。失败主机的 `status` 为 `"error"`、`ports` 为空，诊断在 `errors` 中。其余主机继续求值，命令返回各主机退出码的最大值。端口冲突返回 `2`，Ruby 日志始终写入标准错误。

`dotm ports get sshd --host lab --json` 在标准输出写一行 JSON。`schema_version` 为 `1`，`command` 为 `"ports get"`，`host` 和 `name` 标明所查的主机与端口名，`exit_code` 与进程退出码一致。成功时 `status` 为 `"ok"`，`port` 包含完整端口条目，`errors` 为空数组。端口未定义或主机求值失败时，`status` 为 `"error"`，`port` 为 `null`，`errors` 给出原因。

## Fish Shell 自动补全

安装 dotm 的 Arch 包后，新打开的 Fish 会话会自动启用 Tab 补全。如果是从源码目录手动测试，确保编译好的 `dotm` 在 `PATH` 中，然后执行：

```fish
source ./completions/dotm.fish
```

支持的智能补全包括：
- 所有子命令、选项和本地文件路径。
- `--host` 和 `dotm config set host` 会自动从当前工作区（或 `repo` 设置）读取主机名候选。
- `dotm ports` 会补全 `get`。列表查询可重复补全 `--host`，`--json` 只补全一次。`dotm ports get` 的 `--host` 与 `--json` 各最多补全一次，输入端口名时不会运行 Ruby。
- `dotm disk` 补全 `generate` 和 `prepare-packages`，提供逻辑主机名、离线包目录、Arch 基线目录和输出路径的候选。
- `dotm import` 的第一个参数补全本机文件和目录，包括带冒号的名称。第二个参数补全本机目录和 `.rb` 文件，`--user` 补全本机账号。
- `dotm env exec --` 之后自动沿用目标程序自身的 Fish 补全规则。
