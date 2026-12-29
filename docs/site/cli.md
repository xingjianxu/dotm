# 命令行参考

运行 `dotm --help`（或 `-h`）查看命令摘要。在子命令名后传入 `--help` 可查看该命令的参数，例如 `dotm ports get --help`。

运行 `dotm --version`（或 `-V`）查看版本和构建时的完整 Git 提交 ID。输出格式为 `dotm <版本号> (<Git 提交 ID>)`。无法取得提交 ID 时显示 `unknown`。

子命令和长选项支持唯一前缀。`dotm pl --he` 等同于 `dotm plan --help`，而 `dotm p` 可匹配 `plan` 和 `ports`，会报错。完整名称优先匹配。带值长选项可写成 `--host lab` 或 `--host=lab`。脚本里使用完整名称，可以避免新增命令或选项造成歧义。

## 全局选项 {#global-options}

全局选项可写在子命令前后，例如 `dotm -C ~/dotfiles check` 或 `dotm check --workspace ~/dotfiles`。

| 选项 | 用途 |
| --- | --- |
| `-C, --workspace <目录>` | 选定工作区，优先于 `DOTM_WORKSPACE`、当前目录、用户级 `repo` 和 `/etc/dotm`。显式指定的目录无效时返回 `2`。 |
| `--color <模式>` | 文本颜色模式，取 `auto`、`always` 或 `never`。 |
| `--icons <模式>` | 报告标题图标模式，取 `auto`、`unicode`、`emoji`、`ascii` 或 `never`。 |

[工作区发现顺序](./usage.md#workspace-discovery) · [颜色、图标与输出模式](#report-output)

## 主机选择 {#host-selection}

`plan`、`apply`、`build`、`check`、`status`、`doctor` 以及 `ports` 和 `networks` 的列表查询支持批量选择。`-H lab,workstation` 等同于 `--host lab --host workstation`。名称按首次出现的次序去重。用 `--all` 选择工作区内全部逻辑主机，该选项与 `-H` 和 `--host` 互斥。单主机命令的 `-H` 只接收一个名称。

`plan`、`apply`、`status` 和 `doctor` 仅在省略选择时操作本机，显式选中的主机均通过 SSH 访问。`build`、`ports` 和 `networks` 在发起端离线处理主机声明，省略选择时使用本机对应的配置。`check` 默认检查所有主机。

用 `get` 查询单个端口或网络属性时，在 `get` 后指定主机和输出格式，例如 `dotm networks get lan.interface -H lab --json`。列表选项 `--all`、`--explain` 不能与 `get` 同用。

## 命令速查

`dotm --help` 按日常部署、实机同步、工作区与查询、敏感配置、磁盘与装机、软件包更新列出命令。

| 命令 | 一句话用途 |
| --- | --- |
| [`dotm plan`](./cli/plan.md) | 预览配置与目标机实际状态的差异（只读）。 |
| [`dotm apply`](./cli/apply.md) | 自动打包、重算计划并应用变更到目标机。 |
| [`dotm status`](./cli/status.md) | 查看目标机版本、部署历史与待处理项目。 |
| [`dotm doctor`](./cli/doctor.md) | 检查发起端与目标机环境。 |
| [`dotm build`](./cli/build.md) | 仅在管理机离线构建 `.tar.zst` 配置包。 |
| [`dotm check`](./cli/check.md) | 在管理机离线检查配置工作区，适用于本地验证和 CI。 |
| [`dotm networks`](./networks.md) | 在管理机离线查看脱敏的网络拓扑、派生属性与自动生成的模块推导链（`--explain`）。 |
| [`dotm networks get`](./networks.md#离线查看与解释) | 按属性路径读取一台主机的单个网络属性，供脚本使用。 |
| [`dotm ports`](./cli/ports.md) | 在管理机离线查看一台或多台主机的端口值、占用状态与声明来源。 |
| [`dotm ports get`](./cli/ports.md#get) | 按名称读取一台主机的生效端口值，供脚本使用。 |
| [`dotm builtin`](./cli/builtin.md#list) / [`info`](./cli/builtin.md#info) | 查找内置 module 与 feature，查看其参数和调用示例。 |
| [`dotm installer script`](./cli/installer.md#script) | 生成一台主机的 Arch LiveCD 安装器及可选离线资源。 |
| [`dotm installer image build`](./cli/installer.md#image-build) | 构建可直接 `dd` 写入新硬盘、首次启动由 `systemd-repart` 扩容的裸盘镜像。 |
| [`dotm installer image write`](./cli/installer.md#image-write) | 通过 SSH 预检或写入远端救援环境中的整盘。 |
| [`dotm disk`](./cli/disk.md) | 重建本机硬盘、生成独立离线磁盘脚本或准备 Snapper 签名包集。 |
| [`dotm update`](./usage.md#update) | 从 GitHub Pages 检查最新的 dotm Arch 包版本，已安装同一版本时跳过下载和安装。 |
| [`dotm config`](./cli/config.md) | 查看或修改本机与当前用户的本地配置。 |
| [`dotm sync diff`](./cli/sync.md#diff) | 比较上次成功部署、工作区和实机的文件内容。 |
| [`dotm sync pull`](./cli/sync.md#pull) | 把受管文件的实机改动同步回工作区。 |
| [`dotm init`](./cli/init.md) | 创建本地工作区，或克隆 Git 配置仓库并完成本机初始化。 |
| [`dotm repo push`](./cli/repo.md#push) | 自动提交本地配置仓库改动并默认推送到上游远程分支。 |
| [`dotm repo`](./cli/repo.md#status) | 查看配置仓库的本地变更和上游提交关系。 |
| [`dotm repo pull`](./cli/repo.md#pull) | 从当前分支的 Git 上游更新配置仓库。 |
| [`dotm import`](./cli/import.md) | 预演或导入本机文件、目录或符号链接，支持加密敏感文件。 |
| [`dotm secret key`](./cli/secret.md#key) | 初始化、导入、导出或轮换工作区密钥，也可查看公钥。 |
| [`dotm secret`](./cli/secret.md) | 加密输入、解密文件或交互式编辑工作区密文。 |
| [`dotm env`](./cli/env.md) | 查看或导出已部署环境，也可在其中运行指定程序。 |

## 生成 LiveCD 安装器

```bash
dotm installer script -H <名称> [-o <脚本路径>] [--offline] [--mirror <URL>] [-i <私钥路径> | --no-identities]
dotm installer image build -H <名称> [-o <镜像路径>] [--mirror <URL>] [-i <私钥路径> | --no-identities]
dotm installer image write <镜像路径> --ssh <目标> --device <整盘路径> [--compression zstd|openssh|none] [--dry-run | --yes]
```

`installer image build` 需在原生 Arch Linux x86_64 管理机运行。本机启用 `dotm.socket` 且当前账号属于 `dotm` 组时自动经 `/run/dotm/dotm.sock` 构建（免 `sudo`），否则需使用 `sudo` 以 root 身份运行；默认生成当前目录下的 `install-<名称>.raw`（归调用者所有、权限 `0600`）。 [裸盘镜像与 systemd-repart](./install.md#build-image)

默认脚本为当前目录下的 `install-<名称>.sh`，默认直接使用最新的 TUNA pacman 镜像源（`https://mirrors.tuna.tsinghua.edu.cn/archlinux/$repo/os/$arch`）。可用 `--mirror` 在构建时修改默认镜像源（也可在主机 `install do` 块中通过 `mirror` 声明，或在 LiveCD 上通过脚本的 `--mirror` / `DOTM_ARCH_MIRROR` 覆盖）。`--offline` 还会生成配对软件归档，需在原生 Arch Linux x86_64 管理机执行。默认从 `/etc/dotm/.current/age.txt` 读取待嵌入的工作区私钥，也可用 `--identity` 指定其他文件。`--no-identities` 要求在 LiveCD 提供工作区私钥。在 LiveCD 上运行 `bash SCRIPT --help` 查看预览、镜像源、设备绑定、保留或重建、工作目录和恢复选项。 [Arch LiveCD 安装](./install.md)

## 核心部署命令：`plan`、`apply`、`build`

```text
dotm build [-H <名称> ... | --all] [--json]
dotm plan  [-H <名称> ... | --all] [--json] [--verbose]
           [--bundle <SHA-256或路径> [--strict-bundle]]
dotm apply [-H <名称> ... | --all] [--confirm | --no-confirm] [--remount always|never] [--json] [--verbose]
           [--bundle <SHA-256或路径> [--strict-bundle]]
```

- `dotm build` 在发起端读取选中的工作区，构建配置包并写入 `$XDG_CACHE_HOME/dotm/bundles/`，默认为 `~/.cache/dotm/bundles/`。文本报告列出成功主机的包路径和 SHA-256。显式使用 `--json` 时返回一个含所有主机结果的 JSON 对象。
- `dotm plan` 对比声明与实机状态，按主机展示变更项、待执行动作和删除候选。加 `--verbose` 可查看未变资源和声明来源。预览完整时返回 `0`，包括发现待变更项的情况。
- `dotm apply` 自动准备配置包，有有效缓存时复用，在目标机加锁重算计划，预检通过后展示本轮计划，执行结束后报告结果。默认自动应用常规变更。可用 `--confirm` 先预览整批再确认。删除候选继续逐项询问。

新版 DSL 先在发起端为目标离线选择实现。预览和应用在目标端核对配置包要求的 Arch Linux 平台。特权操作通过目标机上的 `dotm.socket` 执行。 [新版顶层 DSL](./top-level-dsl.md) · [本机特权服务](./usage.md#privileged-socket)

### 常用选项

| 选项 | 作用说明 |
| --- | --- |
| `-H, --host <名称>` | 选定一台或多台主机，可重复传入或用逗号分隔。 |
| `--all` | 选择全部逻辑主机，与主机选项互斥。 |
| `--json` | 将无色机器结果写入标准输出，适合脚本和 CI。诊断仍写入标准错误。 |
| `--verbose` | 为 `plan` 和 `apply` 的文本报告展开未变资源、差异详情和声明来源。 |
| `--color <模式>` | 控制文本报告的颜色，可选 `auto`（默认）、`always`、`never`。 |
| `--icons <模式>` | 选择文本报告的标题图标。取值为 `auto`、`unicode`、`emoji`、`ascii` 或 `never`。 |
| `--bundle <摘要或路径>` | 按摘要或路径选包。指定包缺失或过期时，新版 DSL 主机返回 `4`。无版本标记的主机默认提示并选用当前工作区的包。 |
| `--strict-bundle` | 必须与 `--bundle <摘要或路径>` 同用。指定包缺失或不再匹配时返回 `4`，停止该主机的部署。 |
| `--confirm`、`--no-confirm` | 请求应用前确认，或覆盖用户级确认偏好。详见 [dotm apply](./cli/apply.md#confirm)。 |
| `--remount always\|never` | 在已挂载受管文件系统的挂载选项变更时预先指定是否重新挂载；省略时在交互终端询问，无交互终端或 `--json` 默认跳过并报告待生效挂载点。详见 [dotm apply](./cli/apply.md#remount)。 |

### 颜色、图标与输出模式 {#report-output}

`plan`、`apply`、`build`、`ports` 列表、`sync diff` 和 `sync pull` 会在终端中自动启用彩色中文输出，用符号和颜色标明变更类型、执行状态以及 `错误:` / `警告:` 诊断。窄终端会简化排版并保留完整路径。

命令行的 `--color` 和 `--icons` 优先于用户级的 `color` 和 `icons` 设置。两处均未指定时，使用 `auto`。用 `--color never` 关闭颜色，或用非空的 `NO_COLOR` 环境变量关闭自动着色。自动模式在 `TERM=dumb` 或输出重定向时也关闭颜色。`--color always` 可为文本报告强制着色，例如将报告传给支持 ANSI 的分页器。

报告图标的 `auto` 模式在标准输出连接终端且 `TERM` 不是 `dumb` 时显示 Unicode 图标。可用 `--icons emoji`、`--icons unicode` 或 `--icons ascii` 显式选择图标风格，用 `--icons never` 隐藏标题图标。图标与颜色可独立设置，资源变更和执行状态仍用原有符号或文字标识。

```bash
dotm plan --host lab --verbose --icons emoji
dotm plan --host lab --color never --icons never > plan.txt
dotm plan --host lab --json > plan.json
dotm build --all --json > bundles.json
```

脚本用 `--json` 请求无样式的结构化结果。管道和重定向继续使用命令的默认文本输出。

通过 SSH 或本机特权服务预览和应用时，发起端、目标端和守护进程使用同一版本的 dotm。

## 查询内置配置单元 {#builtin}

```bash
dotm builtin [list] [--kind all|module|feature] [--scope system|user] [--filter <关键词>] [--json] [--color auto|always|never]
dotm builtin info <名称> [--kind module|feature] [--json] [--color auto|always|never]
```

可以在任意目录查询，包括没有 Ruby 和配置仓库的目标机。省略 `list` 时也可传入列表选项，`--filter` 按名称、摘要和软件包名匹配。`info` 显示固有作用域、参数及默认表达式、调用示例、依赖、端口名和文档链接。

```bash
dotm builtin --scope system --filter ssh
dotm builtin info network/sshd --kind module --json
dotm builtin info builtin/base
```

内置 module 与 feature 同名时，必须用 `--kind` 指定类型。找不到单元返回 `1`，名称有歧义返回 `2`。JSON 输出包含 `schema_version: 1`，列表读 `units`，详情读 `unit`。

## 离线检查配置工作区 {#check}

```text
dotm check [-H <名称> ... | --all] [--build] [--strict] [--json]
```

`dotm check` 检查工作区结构、主机 Ruby 声明、可离线判定的冲突和 age 密文格式。默认按名称检查所有逻辑主机，也可用 `--all` 显式选择。可重复传入 `-H` 或用逗号分隔主机名，只对所选主机求值。全仓库检查会列出未被任何主机引用的密文。检查头部可确认格式和收件人类型，实际收件人归属未经验证。

`--build` 另在内存中生成并校验完整的配置包。命令本身不写工作区和持久配置包缓存。它以当前账号执行工作区内的 Ruby，请在信任的工作区运行。

在 CI 中用 `dotm check --build --strict --json`。 `--strict` 将告警视为失败，退出码为 `1`。其他错误按下文通用退出码分类。 `--json` 输出一个 `schema_version: 1` 对象，包含工作区检查、各主机的统计和诊断，以及敏感项检查结果。

## 查看部署状态 {#status}

```bash
dotm status
dotm status -H lab,workstation --history 10 --verbose
dotm status --no-workspace --json
```

默认展示本机版本、主机绑定、最近成功部署与最新一次应用的摘要，以及受管资源和待处理项目数量。仅传入 `--history` 时显示最近 5 次记录，可指定 1 至 100 次。`--verbose` 展开失败的资源、账号和动作，以及待撤回与待重试项目。敏感路径会脱敏。

存在工作区时可查看主机入口和最近一次部署与本地缓存摘要是否一致。`--no-workspace` 跳过这些对照。本机探测无需 Ruby，远程查询使用工作区的 `hosts.rb` 地址映射时由发起端运行 Ruby。

## 检查运行环境 {#doctor}

```bash
dotm doctor
dotm doctor --all --strict --json
```

`doctor` 检查发起端工具和配置，以及目标端权限、状态库、套接字、密钥和 Arch 软件包环境。存在工作区时还会检查工作区公钥，作为部署密钥的对照依据。纯目标机可以直接运行；缺少 Ruby 在没有工作区时只产生警告。

两条命令省略主机选择时检查本机。显式指定主机或使用 `--all` 时，通过非交互 SSH 检查远程机器。有工作区时可按逻辑名读取 `hosts.rb` 中的 `ip:` 映射。没有对应映射或没有工作区时，可直接使用 OpenSSH 别名或 IP。远程查询需预先完成 SSH 认证。支持 `--json`、`--color` 和 `--icons`。`doctor --strict` 会在存在警告时返回非零退出码。 [颜色、图标与输出模式](#report-output) [CLI 与 JSON 规范](https://github.com/xingjianxu/dotm/blob/master/docs/spec/cli.md#status-doctor)

## 查询主机端口 {#ports}

```bash
dotm ports [-H <名称> ... | --all] [--json]
dotm ports get <名称> [-H <名称>] [--json]
```

省略主机选择时按本机配置选择主机。用 `dotm ports -H lab,workstation` 按给定顺序查询两台主机，用 `dotm ports --all` 查询工作区中的全部主机，无需 SSH 连接。输出按主机分组，按端口名称排序，展示端口值、状态和来源文件行号。另有占用来源时会一并列出。空表显示 `(无端口)`。

`已占用`（JSON 中为 `active`）表示已登记占用，`固定`（`fixed`）表示固定端口，`保留`（`reserved`）表示保留端口，`已定义`（`defined`）表示只设了值。可共享的占用带 `(共享)`。示例见[用端口表配置 OpenSSH 和防火墙](./examples.md#openssh-modules)。

脚本可以用 `get` 直接读取一个值。例如，若 `lab` 的 `sshd` 端口为 `2222`，下面的命令会将 `2222` 存入变量。

```bash
port=$(dotm ports get sshd --host lab)
```

成功时标准输出只有一行，列表写作 `8080,8081`，范围写作 `15888..15899`。端口未定义时返回 `1`，端口名非法或端口冲突时返回 `2`。端口名以 ASCII 小写字母开头，只能包含小写字母、数字和下划线，最长 64 字节。

## 磁盘命令 {#disk}

<!--@include: ../spec/disks.md#disk-author-cli-->

`provision` 在本机预览或重建所选硬盘。`script` 输出可带到离线安装环境的脚本，`prepare-packages` 为离线设置准备软件包。具体步骤见[磁盘布局、挂载与 Snapper](./disks.md)。

## 本地设置：`dotm config`

```bash
dotm config [--json]            # 显示生效设置、来源和配置文件路径
dotm config get <键> [--json]   # 读取一个生效值
dotm config set <键> <值>       # 设置指定项（自动写入对应的机器级或用户级 TOML）
dotm config unset <键>          # 清除指定项，恢复默认行为
```

dotm 有两份可选的 TOML 配置文件（默认值够用时两份文件均可省略）：
- **机器级配置**：`/etc/dotm/.current/config.toml`（`dotm` 组账号启用 `dotm.socket` 后可直接运行 `dotm config set host lab`，否则需要 root 权限）
- **用户级配置**：`$XDG_CONFIG_HOME/dotm/config.toml`，未设置时为 `~/.config/dotm/config.toml`

读取机器级配置时，`/etc/dotm/.current` 须为可访问的真实目录，`config.toml` 须为可读的普通文件。读取由系统权限决定，目录和文件均须使用真实路径，拒绝符号链接。特权更新要求已有配置文件为 `root:root 0644`。

### 全部配置键

| 键名 | 所属文件 | 作用与取值 |
| --- | --- | --- |
| `host` | `/etc/dotm/.current/config.toml` | 为本机预设逻辑主机名，对所有账号和 SSH 部署生效。 |
| `aur_user` | `/etc/dotm/.current/config.toml` | 本机调用 `paru` 构建 AUR 包时使用的非 `root` 账号。 |
| `repo` | 用户级配置 | 工作区绝对路径。在工作区目录之外运行时，优先于 `/etc/dotm`。 |
| `jobs` | 用户级配置 | 批量部署多台主机时的最大并发数（正整数，默认 `4`，设为 `1` 则逐台串行）。 |
| `color` | 用户级配置 | 文本颜色模式，取 `auto`、`always` 或 `never`，默认 `auto`。 |
| `icons` | 用户级配置 | 报告标题图标模式，取 `auto`、`unicode`、`emoji`、`ascii` 或 `never`，默认 `auto`。 |
| `confirm` | 用户级配置 | 控制 `apply` 是否默认请求应用前确认。取 `true` 或 `false`，默认 `false`。 |

`dotm config` 显示实际使用的工作区路径及来源。脚本可用 `repo=$(dotm config get repo)` 读取路径。查询未设置的键返回 `1`，未知键返回 `2`。没有选中有效工作区时，`config get repo` 也返回 `1`。 [工作区查找顺序](./usage.md#workspace-discovery) · [已有机器的旧路径](./install.md#previous-system-paths)

### TOML 文件示例

```toml
# /etc/dotm/.current/config.toml
host = "lab"
aur_user = "alice"
```

```toml
# ~/.config/dotm/config.toml
repo = "/home/alice/dotfiles"
jobs = 4
color = "auto"
icons = "auto"
confirm = false
```

## 导入、密钥、敏感配置与环境命令

### 初始化工作区：`dotm init`

```bash
dotm init [--host <名称>] [--json]
dotm init --new [路径] [--host <名称>] [--json]
dotm init <URL> [路径] [--host <名称>] [--aur-user <账号>] [-i <私钥路径>] [--json]
```

无位置参数时在当前目录创建工作区。用 `--new <路径>` 指定其他目录。脚手架创建以 `dsl 2` 开头的主机示例，并在 `.gitignore` 中补充 `/.current/`。已有主机入口时返回 `4`。两种模式均可用 `--json` 读取报告。

使用 Git URL 时，以调用者权限执行 `git clone`，保留已克隆主机文件的 DSL 版本、当前用户的 SSH 密钥、`SSH_AUTH_SOCK` 和 Git 凭据。本地 Git 仓库可通过 `file://<绝对路径>` 克隆。 [dotm init](./cli/init.md)

- 默认目标为 `/etc/dotm`。如果目标目录已存在除 `.current/` 以外的内容，会拒绝覆盖并返回退出码 `4`。
- 写入 `/etc/dotm` 时保留既有 `/etc/dotm/.current/`（`root:root 0755`），并将仓库内容统一为 `root:dotm`（根目录 `0771`、子目录 `0770`、普通文件 `0660`、可执行文件 `0770`）。`dotm` 组账号启用 `dotm.socket` 后可免 `sudo` 执行。
- 克隆到非默认路径时，自动将目标目录的绝对路径写入用户级 `config.toml` 的 `repo`。
- `--host` 和 `--aur-user` 写入机器级 `/etc/dotm/.current/config.toml`。
- `-i` 或 `--identity` 在调用者侧读取并解锁私钥，校对仓库内的 `keys/dotm.pub` 后以 `root:root 0600` 写入 `/etc/dotm/.current/age.txt`（已存在时拒绝覆盖；仓库缺少 `keys/dotm.pub` 时报错提示先运行 `dotm secret key init` 或 `dotm secret key import`）。

### 提交并推送工作区：`dotm repo push`

```bash
dotm repo push [-m|--message <消息>] [--no-push] [--dry-run] [--json]
```

沿用 `dotm` 的工作区查找顺序定位本地 Git 配置仓库，在安全护栏通过后自动暂存、提交并默认推送到当前分支的上游跟踪分支。

- 省略 `-m`/`--message` 时按待提交文件自动生成摘要（如 `dotm: update hosts/lab.rb` 或 `dotm: update hosts/lab.rb (+2 files)`）；空或纯空白消息返回退出码 `2`。
- 始终排除保留目录 `.current/`；若 `.current/` 已被 Git 索引跟踪，则拒绝继续并返回退出码 `4`。
- 提交前扫描非删除的待提交普通文件，拦截疑似明文 age 私钥（`AGE-SECRET-KEY-[PQ-]1...`）并返回退出码 `4`，错误输出不泄露私钥内容。
- 遇到嵌套在父 Git 仓库子目录、未完成的合并/变基/拣选、合并冲突、游离 HEAD、未配置上游跟踪分支（推送时）或本地落后上游时直接停止并返回退出码 `4`，不做隐式 rebase 或 force push。
- 工作区干净但本地领先上游时直接执行推送；与上游完全同步时提示「无需提交或推送」并返回 `0`。
- `--no-push` 仅在本地提交，`--dry-run` 仅预览待提交/待推送内容且不修改索引、提交或远端。
- 对系统工作区 `/etc/dotm`，命令会临时传入 `-c safe.directory=<路径>`（写操作另加 `-c core.sharedRepository=group`），并对齐本次写入的 Git 元数据权限，供其他 `dotm` 组成员继续使用。

### 查看和拉取配置仓库 {#repo-sync}

```bash
dotm repo [status] [--fetch] [--json]
dotm repo pull [--rebase] [--dry-run] [--json]
```

默认的 `dotm repo` 等同于 `dotm repo status`，显示配置仓库来源、当前分支、上游、领先或落后提交和本地改动。它会提示进行中的 Git 操作、被跟踪的 `.current/` 或工作树和暂存区中疑似明文私钥的路径。默认使用本地的 Git 信息，加 `--fetch` 可先从当前分支配置的上游获取提交。

`repo pull` 要求工作区干净、当前分支已经配置上游。默认只快进。分叉时可用 `--rebase` 重放本地提交，遇到冲突时解决后运行 `git rebase --continue`，或运行 `git rebase --abort`。`--dry-run` 获取提交并预览文件差异，保留工作树、索引和 `HEAD`。命令保护保留目录 `.current/`，并在可能覆盖被 Git 忽略的本地文件时停止。拉取后可运行 `dotm plan` 查看部署影响。

`repo` 的三个子命令均可使用 `--json` 输出版本为 `1` 的结构化报告。`repo pull` 操作的源头是配置仓库的 Git 上游，实机回收入口见下节。

### 查看和回收实机修改

```bash
dotm sync [diff] [-H <名称>] [--json] [路径]
dotm sync pull [-H <名称>] [--json] [--dry-run] [--delete] [--allow-shared] [--secret] [路径]
```

省略子命令的 `dotm sync` 执行只读比较。每次检查一台主机，用绝对路径或带引号的 `~/路径` 选择受管文件或目录。省略路径会扫描全部受管文件内容。显式指定 `--host` 走 SSH。特权读取通过目标机的 `dotm.socket` 执行。预演和正式回收如果被阻塞，均返回 `4`。`--json` 报告的 `command` 为 `sync_diff` 或 `sync_pull`。详见[按路径回收、确认共享和删除](./import.md#pull)。

### 导入配置

```bash
dotm import <本机路径> <目标.rb> [--user <账号>] [--as <相对名称> | --secret <密文路径>] [--exclude <模式> ...] [--dry-run] [--json]
```

从运行命令的机器采集文件、目录或符号链接到配置仓库。冒号按文件名字符处理。读取来源遇到权限不足时，自动使用发起端本机的 `dotm.socket`。整目录导入时可重复传入 `--exclude`，跳过匹配项并把规则写入 Ruby 声明。用 `--dry-run` 预览配套文件和 Ruby 片段，用 `--json` 获取结构化结果。详见 [导入现有配置](./import.md)。

### 工作区密钥

```text
dotm secret key public [--json]
dotm secret key init [-i <私钥路径>]
dotm secret key rotate [-i <私钥路径>] [--dry-run]
dotm secret key <import|export> <路径> [-i <私钥路径>]
```

`secret key init` 初始化仓库的一对密钥，`secret key public` 输出公钥，可用 `--json` 获取 `recipient`，`secret key import` 导入单个私钥，`secret key export` 输出口令加密副本，`secret key rotate` 换钥并重新加密本仓库所有敏感项。用 `--dry-run` 校验旧私钥与现有密文，并查看受影响的路径。私钥文件默认是 `/etc/dotm/.current/age.txt`。用 `--identity` 指定的文件是 `init`、`import` 的写入目标，或 `export`、`rotate` 的私钥来源。需要的口令从终端输入。

### 加密、解密和编辑

```text
dotm secret encrypt <密文路径> [--from-file <路径>]
dotm secret decrypt <输入文件> [-i <私钥路径>] [-o <输出文件>]
dotm secret edit <密文路径> [-i <私钥路径>]
```

`secret encrypt` 读取标准输入或 `--from-file` 指定的明文文件，用工作区公钥创建或更新密文。`secret edit` 用 `$EDITOR` 打开已有文件解密后的内容或空白文件。`$EDITOR` 为空或未设置时用 `vi`。编辑器成功退出后，dotm 仅在内容变化时加密写回。这两个命令接受仓库内外的 `.age` 路径。相对路径以当前目录为基准，也可以传绝对路径。`-C` 和 `DOTM_WORKSPACE` 选择公钥所属的工作区。

`secret decrypt` 可在工作区外解密 `.age` 文件、加密的原件及旧备份。默认输出原始字节到标准输出。指定 `-o` 或 `--output` 时创建 `0600` 的新文件，路径已存在时返回错误。`secret decrypt` 和 `secret edit` 默认使用系统私钥，也可用 `-i` 或 `--identity` 选择私钥或加密导出。

详细用法见 [敏感配置与密钥管理](./secrets.md)。

### 查看或使用已部署环境

```text
dotm env [--json]
dotm env -- <程序> [参数...]
dotm env exec -- <程序> [参数...]
dotm env export [--shell fish|sh]
```

`dotm env` 展示已部署的系统环境、当前账号环境及合并结果。`env --` 和 `env exec --` 将快照叠加到继承环境，直接启动指定程序。`env export` 输出可由当前 shell 载入的赋值语句，适用于现有会话。详见 [dotm env](./cli/env.md)。

## 退出码与 `--json` 输出

脚本和自动化流程可按下表判断退出状态。支持 `--json` 的入口在显式请求 JSON 时也将参数错误写为一个带 `exit_code: 2` 的对象，诊断见报告。文本模式的错误诊断写入标准错误。

<!--@include: ../spec/cli.md#cli-exit-code-table-->

`build --json` 输出一个对象，`command` 为 `"build"`，`exit_code` 是进程退出码，`hosts` 按请求顺序记录每台主机结果。成功项包含配置包的路径、摘要和工作区指纹。新版 DSL 主机还提供 `resolution`，用于查看适配选择、主机裁决和声明来源。 [构建报告](./cli/build.md)

读取单台主机的包路径可用 `dotm build -H lab --json | jq -r ".hosts[0].path"`。

`plan --json` 和 `apply --json` 各返回一个 JSON 对象，其中包含以下顶层字段。

- `schema_version` 是结构版本号。
- `command` 是当前命令名。
- `exit_code` 是进程退出码。
- `hosts` 是逐主机结果数组。每项包含 `host`、`status`、`exit_code`、`bundle_sha256`、`workspace_fingerprint`、`changes`、`delete_candidates`、`actions`、`incomplete_reasons`、`errors`（`apply` 如有撤回处置还包含 `withdrawal_results`）

批量执行部分失败时，进程返回最严重的非零退出码，同时仍输出每台主机的详细结果。完整字段定义见 [CLI 与 JSON 规范](https://github.com/xingjianxu/dotm/blob/master/docs/spec/cli.md#exit-codes)。

`dotm ports --host lab --json` 输出单个 JSON 对象，`schema_version` 为 `1`，`command` 为 `"ports"`。`hosts` 按查询顺序列出 `host`、`status`、`exit_code`、`ports` 和 `errors`。成功时 `errors` 为空。失败主机的 `status` 为 `"error"`、`ports` 为空，诊断在 `errors` 中。其余主机继续求值，命令返回各主机退出码的最大值。端口冲突返回 `2`，Ruby 日志始终写入标准错误。

`dotm ports get sshd --host lab --json` 在标准输出写一行 JSON。`schema_version` 为 `1`，`command` 为 `"ports_get"`，`host` 和 `name` 标明所查的主机与端口名，`exit_code` 与进程退出码一致。成功时 `status` 为 `"ok"`，`port` 包含完整端口条目，`errors` 为空数组。端口未定义或主机求值失败时，`status` 为 `"error"`，`port` 为 `null`，`errors` 给出原因。

## Fish Shell 自动补全

安装 dotm 的 Arch 包后，新打开的 Fish 会话会自动启用 Tab 补全。如果是从源码目录手动测试，确保编译好的 `dotm` 在 `PATH` 中，然后执行：

```fish
source ./completions/dotm.fish
```

Fish 建议完整的命令和选项名。已输入唯一前缀时，也可继续补全后续命令、选项和值。补全文件名中的字面 `*` 时，请使用完整的命令和选项名。

Fish 提供以下补全。

- 所有子命令、选项和本地文件路径。
- `-H`、`--host` 和 `dotm config set host` 从选中的工作区读取主机名候选，支持 `-C` 显式选定工作区。多主机选项可在逗号后续补。
- 全局选项 `-C`、`--workspace`、`--color` 和 `--icons` 可在各层补全。多主机命令在未指定主机时补全 `--all`。
- `dotm builtin` 补全 `list`、`info`、筛选选项和内置名称。
- `dotm ports` 和 `dotm networks` 会补全 `get`。列表查询可重复补全 `--host`，`--json` 只补全一次。单项查询的 `--host` 与 `--json` 各最多补全一次，输入端口名或网络属性路径时不会运行 Ruby。
- `dotm disk` 补全 `provision`、`script` 和 `prepare-packages`，提供逻辑主机名、离线包目录、Arch 基线目录和输出路径的候选。
- `dotm import` 的第一个参数补全本机文件和目录，包括带冒号的名称。第二个参数补全本机目录和 `.rb` 文件，`--user` 补全本机账号。
- `dotm secret key` 和 `dotm installer image` 补全第三级子命令。
- `dotm secret encrypt` 和 `dotm secret edit` 补全本机的 `.age` 文件和目录。`dotm secret decrypt` 补全本机路径。
- `dotm env --` 与 `dotm env exec --` 之后自动沿用目标程序自身的 Fish 补全规则。
