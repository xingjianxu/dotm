# 命令行、本地设置与主机选择

<a id="commands"></a>

## 使用方式与配置来源

根命令和公开子命令均提供 `--help` 和 `-h`。在目标命令名后传入帮助选项，例如 `dotm disk script --help`。带值长选项支持 `--host lab` 和 `--host=lab` 两种写法。根帮助按日常部署与巡检、实机采集与双向同步、工作区与设置及查询、敏感配置与密钥、磁盘与装机、软件包更新分组。

子命令和长选项可用当前层级的唯一前缀。例如 `dotm pl --he` 等同于 `dotm plan --help`。完整名称优先匹配，歧义前缀返回退出码 `2`。匹配范围包括 Clap 在该层注册的隐藏名称。脚本和内部调用使用完整名称，避免新增命令或选项使前缀产生歧义。

根命令提供 `--version` 和 `-V`，输出格式为 `dotm <Cargo 版本> (<完整 Git 提交 ID>)`。提交 ID 是构建二进制时源码检出的 `HEAD`。无法取得提交 ID 时显示 `unknown`。帮助与版本写入标准输出，退出码为 `0`。Clap 可能在识别到帮助或版本选项时提前返回，后续参数可能未校验。

### 全局选项与工作区选择

全局选项可写在子命令前后。缺值或取值无效时返回退出码 `2`。

| 全局选项 | 用途 |
| --- | --- |
| `-C, --workspace <目录>` | 显式选定工作区。 |
| `--color <模式>` | 设置文本报告与诊断的颜色模式。 |
| `--icons <模式>` | 设置文本报告的标题图标模式。 |

发起端按以下优先级查找工作区。有效目录须包含 `hosts/` 或 `hosts.rb`。

1. 命令行 `-C` 或 `--workspace`。
2. 非空的环境变量 `DOTM_WORKSPACE`。
3. 从当前目录向上找到的最近工作区。
4. 用户配置的 `repo` 绝对路径。
5. 系统工作区 `/etc/dotm`。

命令行或环境变量显式指定的路径无效时，返回退出码 `2`，停止查找。需要工作区的命令在未找到可用工作区时提示如何指定。Fish 补全使用同一查找顺序。

### 主机选择

多主机命令接受 `-H, --host <名称>`，可重复指定，也可用逗号分隔。空段返回退出码 `2`。按首次指定的顺序去重。`--all` 选择工作区中的全部逻辑主机，与 `-H` 和 `--host` 互斥。单主机命令只接受一个名称。`--all` 按逻辑主机名升序选择。

| 命令 | 省略选择选项 | 指定主机 | 指定 `--all` |
| --- | --- | --- | --- |
| `plan`、`apply` | 本机 | 经 SSH 连接指定主机，即使逻辑名称与本机相同 | 经 SSH 连接工作区中的全部主机 |
| `status`、`doctor` | 探测本机 | 经 SSH 探测指定主机 | 经 SSH 探测工作区中的全部主机 |
| `build`、`ports` 列表、`networks` 列表 | 离线选择本机配置 | 离线处理指定主机 | 离线处理工作区中的全部主机 |
| `check` | 离线检查工作区中的全部主机 | 离线检查指定主机 | 离线检查工作区中的全部主机 |
| `ports get`、`networks get` | 离线查询本机配置 | 离线查询指定主机 | 不适用 |
| `sync diff`、`sync pull` | 读取本机 | 经 SSH 读取指定主机 | 不适用 |

查询单个端口或网络属性时，`-H`、`--host` 和 `--json` 必须写在 `get` 后面。`--all` 和网络查询的 `--explain` 仅适用于列表。列表选项与 `get` 混用时在求值前返回 `2`。全局选项的位置不受此限制。

**每次操作以发起端选中的工作区为准，包含未提交修改。** 用户既可以在管理机上集中维护多台主机，也可以在目标机上以本机作为发起端独立更新。第一版不提供按历史 Git 提交或快照部署、回滚配置的功能。

```bash
# 可选：本机要使用的配置名与系统 hostname 不同时，先指定一次
dotm config set host lab

# 在本机配置工作区执行。未手动指定且尚未绑定时，按系统 hostname 查找
dotm plan
dotm apply

# 从管理机通过 SSH 部署
dotm apply --host lab
dotm apply -H lab,workstation

# 只想查看变更或只需要构建包时，可单独执行
dotm plan --host lab
dotm build
dotm build --host lab

# 在发起端查看各主机的端口声明
dotm ports
dotm ports --all --json
dotm ports get sshd --host lab
```

| 命令或选项 | 行为 |
|---|---|
| `build` | 离线读取当前工作区，构建每台指定主机的包并写入本地包缓存目录。省略主机选择时按本机配置选择规则构建当前主机。结果包含路径和 SHA-256。 |
| `check [-H <名称> ... \| --all] [--build] [--strict] [--json]` | 读取当前工作区并离线检查主机声明及敏感项。默认检查全部逻辑主机，详见[离线检查](#check)。 |
| `dotm networks [-H <名称> ... \| --all] [--explain] [--json]` | 在发起端离线求值并输出脱敏的网络拓扑、派生属性与（可选）模块推导说明。 |
| `dotm networks get <属性路径> [-H <名称>] [--json]` | 在发起端离线读取指定主机的单个网络属性值（如 `lan.interface`、`pnet.subnets`）。 |
| `dotm ports [-H <名称> ... \| --all] [--json]` | 在发起端按参数顺序离线求值并列出端口表。工作区与默认主机的选择规则同 `build`，无需连接目标端或生成配置包。 |
| `dotm ports get <名称> [-H <名称>] [--json]` | 在发起端离线读取指定主机的单个生效端口值。工作区与默认主机的选择规则同 `build`。 |
| `dotm builtin [list] [--kind all\|module\|feature] [--scope system\|user] [--filter <关键词>] [--json]` | 从已安装的静态目录读取内置单元，按名称排序。可按类型、固有作用域及关键词筛选。 |
| `dotm builtin info <名称> [--kind module\|feature] [--json]` | 查询内置单元的参数、依赖、端口及调用示例。支持裸名及 `builtin/` 前缀。 |
| `dotm disk provision <逻辑盘名> [-H <名称>] [--device <逻辑盘名>=<设备路径>] [--dry-run]` | 预览或经控制终端确认后重建一块本地整盘，成功后更新已有安装器绑定。省略主机选项时使用本机配置。见[本机整盘初始化](disks.md#local-provision)。 |
| `dotm disk script -H <名称> [-o <脚本>] [--arch-packages <目录>]` | 从主机声明生成独立的离线 Bash 脚本，默认写到当前目录的 `disk-<名称>.sh`。见[磁盘布局与离线安装](disks.md#disk-entry)。 |
| `dotm disk prepare-packages --arch-root <目录> -o <目录>` | 为匹配的 Arch 基线准备签名的 Snapper 包集。见[离线软件安装](disks.md#disk-offline-setup)。 |
| `dotm installer script -H <名称> [-o <脚本>] [--offline] [--mirror <URL>] [-i <私钥路径> \| --no-identities]` | 在管理机为指定主机构建 Arch LiveCD 安装脚本和可选的配套离线归档。见[安装脚本](install.md)。 |
| `dotm installer image build -H <名称> [-o <镜像>] [--mirror <URL>] [-i <私钥路径> \| --no-identities]` | 在原生 Arch Linux x86_64 管理机（`dotm` 组账号启用 `dotm.socket` 时免 `sudo` 自动经 `/run/dotm/dotm.sock` 执行，否则需 `root`）构建可直接 `dd` 写入新硬盘的未压缩 GPT 裸盘镜像（默认 `install-<名称>.raw`，归调用者所有且权限 `0600`），首次启动由 `systemd-repart.service` 扩容。见[安装脚本](install.md#build-image)。 |
| `dotm installer image write <镜像> --ssh <目标> --device <整盘> [--compression zstd\|openssh\|none] [--dry-run \| --yes]` | 在任意目录通过 SSH 预检或写入远端救援环境中的整盘，默认用 zstd 压缩。见[通过 SSH 写入裸盘镜像](install.md#write-image)。 |
| `plan` | 在目标端比较声明与实际状态，展示差异、待处理动作及删除候选。可用 `--verbose` 查看声明来源。完整预览无论有无变化都返回 0。 |
| `apply` | 日常入口。从当前工作区自动准备包，在目标端自动计算并展示本轮计划，通过预检后执行。普通变更自动应用；删除候选按[删除候选](target.md#withdrawal)处理。 |
| `status [-H <名称> ... \| --all] [--history [N]] [--no-workspace] [--verbose] [--json]` | 查看目标机版本、绑定、部署历史、受管规模及待处理项目。 |
| `doctor [-H <名称> ... \| --all] [--strict] [--json]` | 检查发起端依赖和配置以及目标机状态、权限、软件包和密钥。 |
| `sync [diff] [-H <名称>] [--json] [路径]` | 对比上次成功部署、本次工作区内容与实机文件。省略子命令时执行比较。 |
| `sync pull [-H <名称>] [--json] [路径]` | 将选定的实机修改写回工作区。除 `sync diff` 的选项外支持 `--dry-run`、`--delete`、`--allow-shared` 和 `--secret`。见[反向同步](import.md#pull)。 |
| `config [--json]` | 显示 dotm 的有效设置、来源与配置文件路径。用 `get` 读取单项，用 `set` 或 `unset` 修改指定项。 |
| `--bundle <摘要或路径>` | 按摘要或路径选包。指定包缺失或过期时，新版 DSL 主机返回 `4`。无版本标记的主机默认提示并选用当前工作区的包。 |
| `--strict-bundle` | 必须与 `--bundle <摘要或路径>` 同用。指定包缺失或不再匹配时返回 `4`，停止该主机的部署。 |
| `apply --confirm`、`apply --no-confirm` | 请求在应用前审阅并确认本轮变更，或覆盖用户级确认偏好。两者互斥。 |
| `apply --remount always\|never` | 在已挂载受管文件系统的挂载选项变更时预先指定是否执行重新挂载。省略时，交互终端会列出受影响挂载点及选项差异并询问确认；无交互终端或 `--json` 默认跳过并报告待生效挂载点。 |
| `init [--host <名称>] [--json]`、`init --new [路径] [--host <名称>] [--json]` | 生成本地工作区，默认当前目录。已有主机入口时拒绝覆盖。 |
| `init <URL> [路径] [--host <名称>] [--aur-user <账号>] [-i <私钥路径>] [--json]` | 以调用者权限克隆远程 Git 配置仓库到本地预定位置（默认 `/etc/dotm`）。目标为 `/etc/dotm` 时保留既有 `/etc/dotm/.current/`，拒绝覆盖其他已有内容（返回 `4`），并经 `root` 或 `dotm.socket` 将仓库权限对齐为 `root:dotm`（根目录 `0771`、子目录 `0770`、普通文件 `0660`、可执行文件 `0770`）。非默认路径克隆后自动将绝对路径写入用户级 `repo` 配置。可选 `--host` / `--aur-user` 写入 `/etc/dotm/.current/config.toml`；可选 `--identity` 在调用者侧解锁并核对仓库 `keys/dotm.pub`（缺少公钥时返回 `2`、不匹配时返回 `4`），以 `root:root 0600` 写入 `/etc/dotm/.current/age.txt`。 |
| `repo [status] [--fetch] [--json]` | 显示配置仓库来源、分支或游离 HEAD、上游、领先与落后的提交数，以及工作区变更和进行中的 Git 操作。默认只读本地 Git 信息。`--fetch` 获取当前分支配置的上游，更新 `FETCH_HEAD` 和匹配的跟踪引用。 |
| `repo pull [--rebase] [--dry-run] [--json]` | 从当前分支配置的 Git 上游同步干净的工作区，默认仅允许快进。`--rebase` 在分叉时重放本地提交。`--dry-run` 获取上游并报告差异，保留索引、工作树和 `HEAD`。 |
| `repo push [-m\|--message <消息>] [--no-push] [--dry-run] [--json]` | 沿用工作区查找顺序定位配置仓库，自动暂存并提交变更（默认推送到当前分支的上游跟踪分支；系统工作区 `/etc/dotm` 临时传入 `-c safe.directory=<路径>`，写操作附加 `-c core.sharedRepository=group`，不改动全局 Git 配置）。省略 `-m` 时按变更文件生成摘要（如 `dotm: update hosts/lab.rb`、`dotm: update hosts/lab.rb (+1 file)`、`dotm: update hosts/lab.rb (+2 files)`）；空或纯空白消息返回 `2`。始终排除 `.current/`，若索引已跟踪 `.current/` 则拒绝（返回 `4`）；提交前扫描非删除待提交普通文件并拦截疑似明文 age 私钥（`AGE-SECRET-KEY-[PQ-]1...`，报错不回显内容，返回 `4`）；工作区为非 Git 仓库返回 `2`，嵌套在父 Git 仓库子目录、存在未完成合并/变基/拣选、合并冲突、游离 HEAD、未配置上游跟踪分支（推送时）或本地落后于上游时均拒绝并返回 `4`（不做隐式 rebase 或 force push）。工作区干净但本地领先上游时直接推送，完全同步时提示「无需提交或推送」并返回 `0`。`--no-push` 仅本地提交，`--dry-run` 仅预览不修改索引、提交或远端。 |
| `import <本机路径> <目标.rb> [--dry-run] [--json]` | 从本机路径导入文件、目录或符号链接，将声明写入工作区内指定的 Ruby 文件。整目录导入可重复指定 `--exclude <模式>`。用 `--dry-run` 核对配套文件与声明片段。见[导入现有配置](import.md#import)。 |
| `env [--json]` | 查看系统、当前账号及合并后的已部署环境变量和 PATH。 |
| `env -- <程序> [参数...]`、`env exec -- <程序> [参数...]` | 在当前账号已部署的环境中启动单个程序，可在纯目标机运行。 |
| `env export [--shell fish\|sh]` | 输出可由 shell 载入的已部署变量和重组后的 PATH。见[环境快照查询与导出](environment.md#env-inspect)。 |
| `secret key init`、`secret key public [--json]`、`secret key import <路径>`、`secret key export <路径>`、`secret key rotate [--dry-run]` | 管理配置仓库的唯一 age 密钥。除 `secret key public` 外可用 `-i` 或 `--identity` 选择私钥文件，默认使用 `/etc/dotm/.current/age.txt`。见[密钥管理](secrets.md#keys)。 |
| `secret encrypt`、`secret decrypt`、`secret edit` | 从文件或标准输入加密、独立解密单个文件，或交互式创建和编辑本机密文。[命令参数](secrets.md#keys) |

`plan`、`apply`、`sync diff` 和 `sync pull` 在目标机上使用 [本机特权服务](target.md#sudo)。`import` 遇到源文件读取权限不足时使用发起端本机的特权服务。

<a id="report-output"></a>

### 终端报告

`plan`、`apply`、`build` 和 `ports` 列表默认生成文本报告。即使接入管道或重定向，`build` 仍在文本报告中显示成功主机的完整缓存路径和 SHA-256。

`plan` 和 `apply` 的文本报告按主机分组使用简洁中文展示，用符号与色彩区分新增、修改、接管、风险、异常原因和执行状态，默认省略与符号重复的状态词。默认突出变更，将未变资源纳入统计，可用 `--verbose` 展开未变资源、差异详情和声明来源。预览仍须展示首次绑定、备份、删除候选与待处理动作。完整且无需处理任何项目的预览显示 `无变更`。应用通过锁内预检后先刷新预览，再显示实际完成、失败或尚未尝试的结果。失败或不完整的主机在结果末尾内联显示具体原因。多台主机的最终汇总按请求顺序排列。详细模式须遵循同样的敏感信息脱敏规则。`sync diff` 与 `sync pull` 同样按主机输出简洁彩色中文差异报告。

颜色模式优先取全局选项 `--color`，其次取用户配置 `color`，两者都省略时使用 `auto`。

| 模式 | 标准输出与标准错误文本 |
| --- | --- |
| `auto`（默认） | 对应流连接终端时启用颜色。非空 `NO_COLOR` 或 `TERM=dumb` 禁用颜色。 |
| `always` | 强制启用颜色，适用于支持 ANSI 的分页器或日志查看器。 |
| `never` | 禁用颜色。 |

报告的标题图标优先取全局选项 `--icons`，其次取用户配置 `icons`，两者都省略时使用 `auto`。资源变更标记与状态文字保留。颜色与图标可独立设置。

| 图标模式 | 文本报告 |
| --- | --- |
| `auto`（默认） | 标准输出连接终端且 `TERM` 不是 `dumb` 时使用 Unicode 图标。其他情况省略标题图标。 |
| `unicode` | 使用 Unicode 符号。 |
| `emoji` | 使用 Emoji 图标，显示效果取决于终端和字体。 |
| `ascii` | 使用 ASCII 标记。 |
| `never` | 省略标题图标。 |

选择固定图标模式时，文本报告重定向后也沿用该模式。窄终端使用缩进布局，保留完整的路径和值。颜色设置只影响文本报告与 `错误:`/`警告:` 诊断。显式 `--json` 输出一个无样式的 JSON 对象，以换行符结束。颜色、图标和详细模式只改变文本报告。日志和诊断仍走标准错误。`ports get` 默认仍输出一行端口值。

### Fish 补全

安装 dotm 的 Arch 包后，新启动的 Fish 会话会自动加载补全。在源码检出目录手动加载时，运行 `source ./completions/dotm.fish`，并确保构建好的 `dotm` 在 `PATH` 中。Fish 提示完整的命令和选项名，已输入的唯一前缀也可用于继续补全。

`-H`、`--host` 和 `config set host` 的候选名称来自选中的工作区，包含 `-C` 或 `--workspace` 显式指定的位置。主机名查询仅读取本地设置和文件元数据。`import` 的第一个位置参数补全本机文件与目录，包括带冒号的名称。第二个位置参数补全本机目录和 `.rb` 路径，`--user` 补全本机账号。`import --secret` 补全工作区相对密文路径。`plan`、`apply`、`sync diff` 和 `sync pull` 的 `--host` 候选遵循 SSH 别名规则。`sync diff` 和 `sync pull` 最多补全一个主机，指定远端后停止补全本机路径。`sync pull` 的 `--secret` 是开关，不接收密文路径。`env --` 和 `env exec --` 后由 Fish 按所选程序的补全规则提供候选。`env export --shell` 补全 `fish` 和 `sh`。

Fish 在各层补全全局选项及颜色、图标模式。`apply` 补全互斥的 `--confirm` 和 `--no-confirm`，以及 `--remount`（取值 `always`、`never`）。多主机命令可在逗号后续补主机名。指定主机后不再提示 `--all`，已选择 `--all` 时不再提示主机选项。

`dotm ports` 和 `dotm networks` 在没有列表选项时补全 `get`。单项查询的主机选项与 `--json` 各补全一次，输入端口名或属性路径时不运行 Ruby。`config get`、`config set` 和 `config unset` 补全设置键。

`dotm disk` 补全 `provision`、`script` 和 `prepare-packages`。生成命令的 `--host` 查询本地工作区主机名，不运行 Ruby。包集路径与 Arch 基线目录按本机目录补全。

`dotm installer` 补全 `script`、`image build` 和 `image write`。两条构建命令的 `--host` 按安装器的命名规则筛选本地工作区的逻辑主机名，`--output` 和 `--identity` 补全本机路径。`--identity` 和 `--no-identities` 互斥。`image write` 的镜像参数补全本机路径，`--compression` 补全三个模式，`--device` 接收远端设备路径。

`dotm secret` 补全 `encrypt`、`decrypt`、`edit` 和 `key`。密钥操作还提供第三级子命令补全。导入及导出私钥时补全本机路径，密钥操作的 `--identity` 也补全本机路径。`secret encrypt` 和 `secret edit` 补全本机的 `.age` 文件及目录。`secret decrypt` 的输入路径与三个子命令的文件选项补全本机路径。

`dotm repo` 补全 `status`、`pull` 和 `push`。默认状态查询与 `status` 补全 `--fetch`、`--json`；`pull` 补全 `--rebase`、`--dry-run`、`--json`；`push` 补全 `-m`/`--message`、`--no-push`、`--dry-run`、`--json`。

`dotm builtin` 补全 `list` 和 `info`。两条命令补全 `--kind` 与 `--json`。默认列表和 `list` 另补全 `--scope` 与 `--filter`。`info` 从静态目录补全名称，可输入 `builtin/` 前缀。

### dotm 自身的本地设置

以下设置均可省略。程序用 Rust 直接读取 TOML，纯目标机也能读取自己的设置。配置仓库中的主机、feature 和 module 使用 Ruby。默认值足够时，两个 TOML 文件均可省略。

| 键 | 写入位置 | 取值与用途 |
|---|---|---|
| `host` | 机器级 `/etc/dotm/.current/config.toml` | 本机预设的逻辑 host 名，对所有账号和 SSH 部署生效。缺省时沿用已建立的绑定，尚未绑定时按系统 hostname 选择本机配置。 |
| `aur_user` | 机器级 `/etc/dotm/.current/config.toml` | 本机调用 `paru` 构建 AUR 软件包时使用的非 `root` 账号（可选；未设置时按[软件包管理](system-resources.md#packages)规则回退）。 |
| `repo` | 当前账号的用户配置 | 配置仓库的绝对路径。在工作区之外运行时，可用此项优先于系统工作区。 |
| `jobs` | 当前账号的用户配置 | 一次批量操作中同时处理的主机数上限，取正整数，默认 4，设为 1 时依次处理。 |
| `color` | 当前账号的用户配置 | 文本颜色模式，取 `auto`、`always` 或 `never`，默认 `auto`。 |
| `icons` | 当前账号的用户配置 | 报告标题图标模式，取 `auto`、`unicode`、`emoji`、`ascii` 或 `never`，默认 `auto`。 |
| `confirm` | 当前账号的用户配置 | 控制 `apply` 是否默认要求应用前确认。取 `true` 或 `false`，默认 `false`。 |

用户配置位于 `$XDG_CONFIG_HOME/dotm/config.toml`，未设置或为空时使用 `~/.config/dotm/config.toml`。每个键有固定归属。读取配置时若发现键写错文件、名称未知或值无效，指出文件和键。部署时特权服务执行目标侧操作，读取配置仓库和用户设置的进程始终使用发起账号。SSH 收包的目标端只需机器级设置。

读取机器级配置时，`/etc/dotm/.current` 须为可访问的真实目录，`config.toml` 须为可读的普通文件。读取由系统权限决定，目录和文件均须使用真实路径，拒绝符号链接。特权更新要求已有配置文件为 `root:root 0644`。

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

直接运行 `dotm config` 显示有效值及其来源。`host` 标注手工预设、绑定或系统 hostname。`repo` 显示选中的实际路径及其来源。

`dotm config set <键> <值>` 和 `dotm config unset <键>` 按键选择文件，在成功校验后原子保存该项，保留同文件内的其他设置。修改 `/etc/dotm/.current/config.toml` 时，`dotm` 组账号在启用 `dotm.socket` 后可自动通过 `/run/dotm/dotm.sock` 完成写入，否则需要 `root` 权限。用户级设置由当前账号自行维护。

`dotm config get <键>` 将一个生效值写为一行纯文本，未设置时返回 `1`，未知键返回 `2`。例如 `repo=$(dotm config get repo)`。值可来自当前工作区、有效主机绑定或默认设置。没有选中有效工作区时，`config get repo` 按未设置处理。

`dotm config --json` 的 `command` 为 `"config"`。`settings` 将键映射到 `value` 和 `source`，未设置时两者为 `null`。`files` 给出 `machine` 和 `user` 配置文件路径。`dotm config get <键> --json` 的 `command` 为 `"config_get"`，顶层包含 `key`、`value` 和 `source`。两种查询均包含 `schema_version` 和 `exit_code`。配置无效或键未知时，报告包含 `errors`。

系统文件保存 host 预设，SQLite 保存首次实际应用建立的绑定。`config unset host` 只在应用锁保护下清除 TOML 中的键，不因机器已绑定而拒绝。手工编辑 TOML 后若预设与绑定冲突，`plan` 和 `apply` 报告两个名称并停止。SSH 地址继续由仓库根目录的 `hosts.rb` 管理，默认编辑器沿用 `VISUAL` 和 `EDITOR`。

### 初始化工作区

无位置参数的 `dotm init` 在当前目录生成工作区。显式 `--new [路径]` 可在给定目录生成。入口为 `hosts/<名称>.rb`，名称来自 `--host` 或系统 hostname，首条有效语句为 `dsl 2`。有 `hosts/`、`hosts.rb` 或非普通 `.gitignore` 条目时返回 `4`。普通 `.gitignore` 的内容保留，缺少 `/.current/` 时追加。脚手架只写工作区，不初始化 Git、不更新本机配置。可在新目录直接运行 `dotm check` 和 `dotm plan`。

有第一个位置参数且省略 `--new` 时，带协议的 Git 地址、SCP 形式或以 `.git` 结尾的地址进入克隆模式。其他路径返回 `2` 并提示如何显式选择。克隆本地仓库可使用 `file://<绝对路径>`。克隆模式保留克隆仓库的主机 DSL 版本，沿用工作区权限、本地设置及私钥初始化规则。私钥路径可用 `-i` 或 `--identity`。

`init --json` 输出 `schema_version: 1`、`command: "init"`、`mode`（`new` 或 `clone`）、`workspace`、`host`、`aur_user`、`recipient`、`repo_updated`、`written_files`、`exit_code` 和 `errors`。脚手架的 `written_files` 记录本次实际新建或更新的工作区相对路径。

### 比较和回收实机改动

`sync diff` 和 `sync pull` 每次选择一台主机。省略子命令的 `dotm sync` 执行只读比较。省略 `--host` 按本机设置、绑定和 hostname 选择，显式指定时通过 SSH 读取。路径为目标端绝对路径或带引号的 `~/路径`，不允许 `..`。选择目录时包含其子树。家目录写法按声明的目标账号匹配，可能匹配多个账号，指定绝对路径可限定账号。省略路径检查所有生效的受管文件内容声明和可发现的递归新增项。特权服务仅承担目标端读取，回写工作区使用发起账号。

两条命令的 `--json` 结果为单个对象，包含 `schema_version: 1`、`command`（`sync_diff` 或 `sync_pull`）、`host`、`dry_run`、`exit_code`、`entries` 和失败时的 `error`。`sync pull` 成功时列出拟修改或已修改的工作区相对路径，JSON 将它们记录在可选的 `workspace_paths`。每项列出目标 `path`、`status`、`source`、`message`、`blocked`，可附有从工作区到实机方向的 `diff` 摘要。普通文本按共同前后缀截取，每侧至多显示 24 行。二进制、大文件和受保护内容不输出正文。终端略去 `unchanged` 项。

| 文件状态 | 含义 |
| --- | --- |
| `unchanged` / `converged` | 内容相同，后者表示双方都改变后达成一致 |
| `workspace` / `target` | 只有工作区或实机改动 |
| `conflict` / `unknown` | 两边改动不同，或无法安全判定 |
| `added` / `deleted` | 递归目录新增文件，或实机缺失受管文件 |

完整比较即使发现冲突也返回 0。显式路径没有匹配项返回 4。`sync pull` 和预演遇到阻塞项时整批停止并返回 4，只有实际写回成功时才能把报告中的更新视为已完成。参数错误返回 2。读取权限不足时，核对目标机的 `dotm.socket` 和执行账号的组成员身份。

<a id="status-doctor"></a>

### 目标机状态和环境检查

`status` 和 `doctor` 省略主机选择时检查本机。显式指定主机或使用 `--all` 时，通过非交互 SSH 查询远程目标，按用户 `jobs` 限制并发。工作区的 `hosts.rb` 中有逻辑名对应的 `ip:` 时，用该地址连接并保留别名对应的 SSH 设置。没有对应映射或没有工作区时，可直接使用 OpenSSH 别名或 IP。远程目标需要支持只读探测的 dotm 版本。目标端读取状态库与配置无需 Ruby，按[目标端只读探测](target.md#target-inspection)使用本机特权服务或回退到当前账号权限。

`status` 默认展示最近成功部署和最新应用摘要。指定 `--history` 时再展示最近 5 次应用，也可传入 `1` 至 `100`。`--verbose` 展开最新失败的资源、账号与动作，以及待撤回、待重试条目。敏感路径在报告中脱敏。执行中的应用、过去的失败和待处理项目会在报告中标出，退出码反映此次探测结果。已有工作区时，默认查看主机入口和包缓存最新索引摘要，给出 `in_sync`、`cached_newer`、`no_cache` 或 `unavailable`。`cached_newer` 表示索引中最新缓存摘要与最近成功部署不同。此比较只读取索引与包的存在性。本机探测和缓存对照无需 Ruby，也不读取受管文件内容。远程查询需要解析 `hosts.rb` 时，发起端用 Ruby 求值其地址映射。`--no-workspace` 跳过缓存对照。使用 `--all` 时，或在远程查询中显式指定工作区时，仍会读取该工作区中的地址映射。其余场景使用此选项会跳过工作区发现。

`doctor` 在发起端检查用户 TOML、工作区来源、内置文件、Ruby 与 ERB、Git、SSH 和工作区 age 公钥。目标端检查机器 TOML、状态库、组与 socket、绑定、已部署密钥和 Arch 软件包环境。无工作区时跳过工作区专属检查。无 Ruby 或 Git 时，纯目标机默认只报告警告。有工作区时 Ruby 3.2 和 ERB 为必要条件。显式指定远程主机时 SSH 客户端为必要条件。远程身份对照请求仅携带工作区公钥。

两条命令在标准输出各生成一个 `schema_version: 1` 的 JSON 对象，含 `command`、`exit_code` 和按请求顺序排列的 `hosts`。

| 命令 | 字段 |
| --- | --- |
| `status` | 每台主机包含 `host`、`status`、`exit_code` 和 `errors`。收到目标报告时另有 `logical_host`、`dotm_version`、`binding`、`state`、`last_success`、`latest_run`、`managed`、`pending`、`history` 及可用的 `latest_failures`。发起端有工作区时附 `workspace`，本地工作区发现失败时在顶层返回 `workspace_error`。 |
| `doctor` | 顶层另有 `strict` 与发起端检查 `initiator`。每台主机包含 `host`、`status`、`exit_code`、`dotm_version`、`checks` 和传输失败时的 `errors`。检查项含 `id`、`category`、`status`、`summary`、`exit_code`，可选 `detail`、`hint`。 |

`doctor` 的检查状态为 `ok`、`warn`、`error` 或 `skip`。默认只因错误返回非零码。`--strict` 令警告返回 `1`，更高的错误码优先。两条命令均返回所有检查结果中的最高退出码。

### 直接执行 apply

`dotm apply --host lab` 可以作为一台新主机的第一条操作命令。发起端按当前工作区自动构建；如果已有配置包且工作区指纹校验仍一致，可以直接复用。目标端验证包，在应用锁内读取实际状态，调用与独立 `plan` 共用的差异计算逻辑。普通交互输出先列出将要进行的变更，再报告执行结果。默认自动应用常规变更。此前手工运行过 `plan` 也要重新检查实机状态。

构建失败、目标平台不符、host 绑定冲突或必需项目预检不完整时，该主机在写入前停止。新版 DSL 包的平台与能力校验见[配置包规范](bundle.md#bundle)。首次接管、待重试动作、撤回声明后的删除决定仍按[目标端应用](target.md#apply)、[动作重试](system-resources.md#actions)、[状态与恢复](target.md#state)处理。SSH 和本机 socket 通过隐藏的 `__target` 入口处理已选定的包，详见[配置包传输协议](bundle.md#framing)。公开 `--bundle` 接收摘要或文件路径，单独的 `-` 返回 `2`。

<a id="apply-confirm"></a>

### 应用前确认

`dotm apply --confirm` 先为本轮目标选包，然后用同一批包执行完整的只读预览。预览包含资源、待处理动作、首次绑定和删除候选。任一主机预检失败时，整批应用停止并返回预检失败的退出码。全部主机均无需处理时直接返回 `0`。

预览发现待处理项目时，从发起端的控制终端请求一次确认。拒绝或取消时返回 `0`，保留目标状态。启用确认但没有可交互终端时返回 `3`。删除候选继续按既有的[逐项处理规则](target.md#withdrawal)收集决定并复核指纹。新版 DSL 主机在各项交互结束后复核已预览包是否仍代表当前工作区。摘要变化时本轮停止该主机的应用。正式应用使用预览过的包，目标端在锁内重新检查实际状态。

用户级 `confirm = true` 默认开启此流程，`apply --no-confirm` 可覆盖。显式 `--confirm` 与 `--json` 互斥，返回 `2`。配置已开启确认的自动化调用须用 `dotm apply --no-confirm --json`。未覆盖配置时返回 `2`。

<a id="exit-codes"></a>

## 退出码与 `--json` 契约

命令行统一按以下退出码分类，便于脚本与自动化验收判定：

<!-- #region cli-exit-code-table -->

| 退出码 | 含义 |
|---|---|
| `0` | 成功完成（包括 `plan` 完整检查后发现待变更项、应用前确认时用户取消或全批无待处理项，或 `apply` 存在“稍后决定”的删除候选但其余操作均成功）。 |
| `1` | `ports get` 查询的端口或 `networks get` 查询的属性未定义、`config get` 查询的已知配置键未设置、一般运行时失败、I/O 错误或应用阶段写入/动作失败。 |
| `2` | 命令行参数错误、本地 TOML 配置无效或 Ruby 构建求值错误。 |
| `3` | 预览不完整（如缺少必需权限、无法读取状态库或无法解开必要密文），或应用前确认缺少可交互终端。 |
| `4` | 声明冲突、host 绑定冲突、包校验失败或敏感项授权过期需要 `rekey`。 |

<!-- #endregion cli-exit-code-table -->

所有主机成功时，批量命令返回 `0`。部分或全部失败时，按严重程度返回对应的非零码，并逐台输出结果。

`build --json` 在标准输出写入一个 `command: "build"` 的对象，按请求顺序将逐主机结果置于 `hosts`。每项包含 `host`、`status`、`exit_code` 和 `errors`。成功项提供配置包 `path`、`sha256` 和 `workspace_fingerprint`。新版 DSL 主机另含 `resolution`，其版本、平台、适配选择、主机裁决和来源字段见[构建说明](top-level-dsl.md#delivery)。Ruby 日志写入标准错误。

`plan --json` 与 `apply --json` 在标准输出写入一个 JSON 对象。诊断写入标准错误，交互提示使用发起端终端。

| 层级 | 字段与含义 |
| --- | --- |
| 顶层 | `schema_version`、`command`、`exit_code` 和按请求顺序排列的 `hosts` 数组 |
| 主机 | `host`、`status`、`exit_code`、`bundle_sha256`、`workspace_fingerprint`、`changes`、`delete_candidates`、`actions`、`incomplete_reasons`、`errors` |
| 撤回候选 | `delete_candidates` 保留既有字段。存在原件记录时增加 `original`，含原件标识、类型、存储位置及是否受阻。 `withdrawal_results` 增加 `restored`。 |
| 首次接管 | 资源可报告 `save_original`。`backup_path` 表示预览的存储目录，`actual_backup_path` 表示实际保存的文件。 |
| 撤回结果 | `apply` 有处置结果时输出 `withdrawal_results` |

`actions` 列出本轮预计执行、待重试或已经执行的动作。每项给出名称、账号（系统动作为 `null`）、状态、路径、超时秒数和声明来源。预览中的路径来自内容差异或已登记触发，应用结果中的路径来自实际变化及待重试记录。之前执行中断且未记录结果时显示 `unknown`，明确失败显示 `failed`。

<a id="配置仓库状态与拉取"></a>

### 配置仓库状态、拉取与推送

省略子命令的 `dotm repo` 执行 `repo status`，可直接传入 `--fetch` 和 `--json`。`repo status`、`repo pull` 和 `repo push` 均要求工作区本身是 Git 仓库根目录。状态和拉取报告隐藏 `.current/` 下的文件路径，Git 操作使用当前账号的凭据。默认的 `repo status` 持工作区共享锁，并禁止 Git 刷新索引。`repo status --fetch` 和 `repo pull` 持工作区排他锁。获取上游更新会写入 Git 对象、`FETCH_HEAD` 和匹配的跟踪引用。对 `/etc/dotm`，写入时使用 Git 共享组配置。`repo status --fetch`、`repo pull` 和实际执行的 `repo push` 对齐本次写入且由调用者持有的 Git 元数据权限。`repo pull` 也对齐本次更新的工作树文件权限。

`repo status` 发现未提交改动、分叉、正在进行的 Git 操作、跟踪 `.current/` 或疑似明文 age 私钥时仍返回 `0`。它检查工作树的改动文件和 Git 暂存区的普通文件，只报告疑似私钥所在路径。`repo pull` 遇到脏工作区、未完成的 Git 操作、游离 HEAD 或缺少上游时返回 `4`。本地索引、`HEAD` 或将要检出的提交跟踪 `.current/` 时拒绝拉取。变基时也检查待重放提交。快进或变基可能覆盖被 Git 忽略的本地文件时返回 `4`。上游没有新提交时保留本地提交。分叉时，预演报告无法快进，实际拉取须显式使用 `--rebase`。变基冲突返回 `4`，保留 Git 冲突状态以便继续或中止。运行或获取失败返回 `1`，本地权限不足返回 `3`。

三个子命令的 `--json` 均在标准输出写入一个对象，包含 `schema_version: 1`、`command` 和 `exit_code`。运行失败时包含 `error`。

| `command` | 字段与含义 |
| --- | --- |
| `repo_status` | `workspace`、`workspace_source`（`cli`、`environment`、`cwd`、`user_config` 或 `system`）、`branch`、`detached`、`head`、`upstream`、`ahead`、`behind`、`changes`（`path` 与 `kind`）、`in_progress`（Git 操作标记）、`current_tracked`、`plaintext_age_secret_paths`、`warnings`。无法比较的领先与落后计数为 `null`。 |
| `repo_pull` | `workspace`、`branch`、`upstream`、`old_sha`、`new_sha`、拉取前的 `ahead` 和 `behind`、`can_fast_forward`、`commits`（上游新提交数）、`changes`（文件路径）、`affected_hosts`、`dry_run`、`rebase`、`updated`。分叉的预演中，`new_sha` 为 `null`。 |
| `repo_push` | `workspace`、`branch`、`upstream`、`dry_run`、`no_push`、`commit_sha`、`message`、`changes`（`path` 与 `kind`）、`pushed`、`up_to_date` 和 `error`。创建了提交时，`commit_sha` 保留完整提交 ID，即使随后推送失败。成功时 `error` 为 `null`。 |

<a id="check"></a>

### `dotm check` 离线检查

`dotm check` 采用通用工作区查找顺序和用户级 `jobs` 设置。默认和 `--all` 均按逻辑主机名升序检查 `hosts/<名称>.rb` 和 `hosts/<名称>/host.rb` 所代表的所有主机。可用 `-H` 或 `--host` 限定求值范围，按首次指定的顺序报告。每台主机在当前账号下按现有 Ruby 规则求值，请在信任的工作区运行。命令本身只读工作区，无需连接目标机、读取目标机状态或写入持久配置包缓存。遇到待恢复的敏感项事务时停止检查，由后续构建操作按事务规则恢复。

工作区检查报告重复或失效的主机入口、遗留的 `*.dotm-tree.json`、Git 已跟踪的 `.current/` 和疑似明文 age 私钥。没有逻辑主机或 Git 工作区根 `.gitignore` 缺少 `/.current/` 时报告告警。主机检查执行 DSL 校验、统一端口与磁盘校验、软件包冲突校验及可离线判定的文件资源合并。涉及目标账号的实际 UID、GID、家目录和用户服务目录由目标机解析。 `--build` 另在内存中生成并读回完整的配置包，核对归档和 blob 约束。

敏感项检查验证密文头部格式和工作区公钥对应的原生收件人类型。JSON 中 `recipient_verification: "unverified"` 表示密文的实际收件人未经核验。全仓库模式取得所有主机的敏感项引用后，报告未被引用的密文。通过 `--host` 限定范围或未取得完整引用集合时，`orphan_check` 值为 `"skipped"`。

`--json` 输出一个以换行结尾的对象，包含 `schema_version: 1`、`command: "check"`、`workspace`、`strict`、`exit_code`、`workspace_checks`、`hosts`、`secrets` 与 `elapsed_ms`。主机条目包括 `host`、`status`、`exit_code`、`ports_count`、`declarations_count`、`warnings` 和 `errors`。Ruby 发出的 `warning:` 诊断归入该主机的 `warnings`。 `secrets` 给出 `total`、`referenced`、`orphans`、`errors`、`orphan_check` 与 `recipient_verification`。

完整检查通过返回 `0`。启用 `--strict` 后告警返回 `1`。运行失败返回 `1`，参数、配置或 Ruby 求值失败返回 `2`，检查权限不足返回 `3`，结构冲突或校验失败返回 `4`。同时出现多个错误时返回其中最大值。Fish 补全主机名以及 `--all`、`--build`、`--strict` 和 `--json`。

### `dotm ports` 输出

`ports` 后的首个参数匹配子命令 `get` 时，查询单个端口。`dotm ports --host get` 列出名为 `get` 的主机的端口表。列表查询支持多主机选择，省略选择时使用本机配置。单端口查询需要一个 `<name>`，可与 `--host <name>`、`--json` 交错传入，`--host` 至多一次。两种查询都只接受一次 `--json`。`--host` 的值必须非空，可用 `--host=值` 传入以连字符开头的主机名。

未知选项、非 UTF-8 参数、缺少或多余的参数、空值或重复使用限一次的选项，均在求值前返回 `2`。显式请求 `--json` 时，标准输出为一个对象，包含 `schema_version: 1`、`command`、`exit_code: 2` 和 `errors` 数组。文本模式将诊断写入标准错误。

```text
用法: dotm ports [-H <名称> ... | --all] [--json]
      dotm ports get <名称> [-H <名称>] [--json]
```

列表查询的文本输出按主机分组。没有条目时显示 `(无端口)`。端口按名称升序展示名称、值、状态和 `path:line` 来源，宽度足够时使用 `名称`、`端口`、`状态`、`来源` 列，否则分行缩进。列表用逗号分隔，范围显示为 `start..end`，共享状态附加 `(共享)`。占用来源有多处或与生效来源不同时，另列占用来源。条目状态见[统一端口表](declarations.md#ports)。

`ports --json` 在标准输出写一个 JSON 对象并以换行结束。以下两项分别示例成功和求值失败的主机：

```json
{
  "schema_version": 1,
  "command": "ports",
  "exit_code": 2,
  "hosts": [
    {
      "host": "lab",
      "status": "ok",
      "exit_code": 0,
      "ports": [
        {
          "name": "sshd",
          "status": "active",
          "value": {"kind": "single", "port": 2222},
          "shared": false,
          "source": {"path": "ports.rb", "line": 2},
          "claims": [{"path": "hosts/lab.rb", "line": 1}]
        }
      ],
      "errors": []
    },
    {
      "host": "edge",
      "status": "error",
      "exit_code": 2,
      "ports": [],
      "errors": ["host \"edge\": port 443 conflict: :https at hosts/edge.rb:1 and :web at hosts/edge.rb:2"]
    }
  ]
}
```

`value` 也可以是 `{"kind":"list","ports":[22,2222]}` 或 `{"kind":"range","start":15888,"end":15899}`。每个端口条目的 `status` 取 `active`、`fixed`、`reserved`、`defined`。`claims` 按来源路径和行号去重排序，内置来源带 `builtin: true`。遇到某台主机失败会继续处理后续主机，文本模式把错误写到标准错误，JSON 模式把诊断写入该主机的 `errors`。两种模式的 Ruby 日志均写入标准错误。全部成功返回 `0`，否则返回各主机退出码的最大值。端口冲突属于 Ruby 求值错误，返回 `2`。

#### 单端口查询

`dotm ports get` 的端口名长 1 至 64 个 ASCII 字节，首字符为小写字母，其余字符可以是小写字母、数字或下划线。名称格式错误时，在主机求值前返回退出码 `2`。显式请求 `--json` 时输出一个 `command: "ports_get"` 的错误对象，文本模式将诊断写入标准错误。

| 查询结果 | 文本模式输出 | 退出码 |
| --- | --- | --- |
| 找到端口（含 `defined`） | 标准输出仅含生效值和一个换行符，例如单端口 `2222`、列表 `8080,8081`、范围 `15888..15899`。 | `0` |
| 主机求值成功，端口未定义 | 标准输出为空，标准错误显示 `错误: 主机 "<host>"：端口 "<name>" 未定义`。 | `1` |
| 主机求值失败 | 标准输出为空，诊断写入标准错误。 | 对应的非零退出码，Ruby 求值错误（含端口冲突）为 `2`。 |

`--json` 将查询结果作为单行 JSON 对象写入标准输出，以一个换行符结束。`schema_version` 为 `1`，`command` 为 `"ports_get"`，`host` 和 `name` 是所查的逻辑主机名与端口名，`exit_code` 与进程退出码一致。查询成功时，`status` 为 `"ok"`，`port` 与列表中的单个端口条目（`PortEntry`）结构相同，`errors` 为空数组。

```json
{"schema_version":1,"command":"ports_get","host":"lab","name":"sshd","status":"ok","exit_code":0,"port":{"name":"sshd","status":"active","value":{"kind":"single","port":2222},"shared":false,"source":{"path":"ports.rb","line":2},"claims":[{"path":"hosts/lab.rb","line":1}]},"errors":[]}
```

两种输出模式都将 Ruby 日志原样写入标准错误。端口未定义或主机求值失败时，JSON 中的 `status` 为 `"error"`，`port` 为 `null`，`errors` 包含诊断。下例查询了未定义的端口 `missing`。

```json
{"schema_version":1,"command":"ports_get","host":"lab","name":"missing","status":"error","exit_code":1,"port":null,"errors":["主机 \"lab\"：端口 \"missing\" 未定义"]}
```

### `dotm builtin` 输出

`builtin list` 以名称升序列出内置单元，同名时按类型升序。默认包含两种类型。省略 `list` 时也可直接传入列表选项。`--kind`、`--scope` 与 `--filter` 可以同时使用。关键词按名称、摘要或软件包显示名做大小写不敏感的子串匹配。无匹配时返回空列表和退出码 `0`。

`builtin info` 按名称精确查询。module 和 feature 同名时，传入 `--kind module` 或 `--kind feature` 消歧，否则返回 `2`。目录中没有指定项时返回 `1`。两条命令可在没有配置工作区或 Ruby 的目标机运行。查询 feature 时，如能从当前工作区找到同名 feature，报告工作区覆盖。目录读取失败返回 `1`，权限不足返回 `3`。

显式指定 `--json` 时，标准输出为一行无样式 JSON，包含 `schema_version: 1`、`command`（`builtin_list` 或 `builtin_info`）、`status`（`ok` 或 `error`）、`exit_code` 和 `errors`。列表中的 `units` 包含每项的 `name`、`kind`、`scope`、`summary`、`packages`、`package_source`、`targets` 和 `doc_url`。详情中的 `unit` 包含这些字段和 `params`、`ports`、`dependencies`、`example`、`source_path`、`workspace_override`。失败时 `units` 为空数组，`unit` 为 `null`。

`params` 条目包含 `name`、`required`、`default`、`default_expr`、`values`、`values_expr`、`merge`。声明类型时另含 `type`，值为类型名，如 `port`。`default_expr` 和 `values_expr` 保留 Ruby 源表达式。惰性默认值在 `default_expr` 中保留完整块。字面量默认值同时以 JSON 表示，其中 Symbol 用等名的字符串表示。动态表达式的 `default` 为 `null`。`values` 为静态可选值的 Ruby 表达式数组。`merge` 为声明的合并策略名称。依赖条目包含 `kind` 与 `name`。

<a id="hosts"></a>

## 配置仓库、连接与主机绑定

| 仓库相对路径 | 用途 |
|---|---|
| `hosts.rb` | 可选的 SSH 地址表。 |
| `ports.rb` | 可选的仓库端口表，保存全局覆写和指定主机的覆写，供本机和跨主机查询。 |
| `hosts/<host>.rb` 或 `hosts/<host>/host.rb` | 主机入口。两种写法使用同一个逻辑 host 名。 |
| `hosts/<host>/disks.rb` | 可选的[离线磁盘声明](disks.md#disk-entry)，也可改用主机入口内联的顶层 `disks` 块。 |
| `features/<名称>.rb` 或 `features/<名称>/feature.rb` | feature 入口。两种写法都通过 `use_feature "名称"` 启用。 |
| `modules/<名称>.rb` 或 `modules/<名称>/module.rb` | module 入口。通过 `use_module "@/名称"` 启用。名称支持目录分层，配套文件放在 `modules/<名称>/`。 |
| 工作区内的其他 `.rb` 文件 | 可作为导入声明的目标，通过 `include_file` 从入口显式执行。拆分声明的 `source:` 与 `template(...)` 均相对于声明文件所在目录。 |
| `keys/dotm.pub` 与工作区内的 `.age` 文件 | 唯一的工作区公钥与各路径下的敏感项密文。[age 敏感配置与密钥](secrets.md#secrets) |
| `.current/` | 系统工作区保留的本机运行目录。Git 工作区在根 `.gitignore` 添加 `/.current/`。[工作区载荷和运行文件](install.md#installed-workspace) |

```ruby
# hosts.rb
host "lab", ip: "192.0.2.20"
```

### 简单配置的单文件写法

例如，一台主机只需启用常用工具，仓库里写两个 Ruby 文件即可：

```ruby
# hosts/lab.rb
use_feature "tools"
```

```ruby
# features/tools.rb
packages "git", "ripgrep"
```

执行 `dotm apply --host lab` 时按逻辑名查找入口。主机、feature 和 module 分别选择写法，同一仓库可以混用。对同一个名字，如果单文件和目录内的入口文件同时存在，构建时报错并列出两条路径。根目录的 `hosts.rb` 仍只负责 SSH 地址映射。

标准入口的配套资源以同名目录为基准。比如在 `features/tools.rb` 中写 `template("config.erb")`，会读取 `features/tools/config.erb`；`source:` 遵循相同规则。仅有声明的配置无需创建同名目录。以后可以将 `features/tools.rb` 移至 `features/tools/feature.rb`，入口内的模板路径、配套源路径和调用处均可沿用。入口移动会更新工作区指纹，逻辑 host、feature 身份及主机绑定保持一致。

### 本机配置如何选择

从配置工作区直接运行 `dotm plan`、`dotm apply` 或 `dotm build` 即按本机规则选择配置。首次部署有两种用法：

* **手动指定。** 在本机运行一次 `dotm config set host lab`，将 `lab` 写入 `/etc/dotm/.current/config.toml` 的 `host` 项。命令只保存名称。首次应用建立绑定前，可以再次运行命令更正名称。
* **按系统主机名选择。** 没有预设或既有绑定时，直接使用操作系统返回的完整 hostname 作为逻辑 host 名。例如 hostname 为 `arch-lab` 时，从当前工作区查找 `hosts/arch-lab.rb` 或 `hosts/arch-lab/host.rb`。按原名精确匹配，保留域名部分。

两种用法均要求恰好存在一个配置入口。找不到时，报错列出选用的名称和查找过的两条路径。尚未绑定时提示可用 `dotm config set host <名称>` 指定配置；已绑定时提示检查当前工作区中该名称的入口。若两份入口同时存在，则列出冲突路径，提示只保留一份。已显式指定名称时，即使用系统 hostname 可以找到其他配置，也要报告指定入口的问题。

`plan` 显示选中的名称和入口路径，只做预览。首次 `apply` 通过预检后固定本机绑定，以后沿用该逻辑 host；系统改名也不会使已部署的机器切换配置。由于 `/var/lib/dotm/state/state.db` 按[SQLite 状态、锁与权限模型](target.md#state)约定对本地用户可读，常规情况下选择本机 host 读取绑定记录无需提权；状态库读权限收紧时，本机 `plan` 和 `apply` 可经[本机特权服务](target.md#sudo)读取绑定，再由发起账号构建。状态库损坏、入口冲突等错误直接报告。

<a id="ssh-host"></a>

### SSH 连接与绑定

定义 IP 时，发起端可用 `ssh -o HostName=192.0.2.20 -o ControlPath=none lab` 连接，以便继续使用 SSH 别名 `lab` 的登录用户、端口、跳板和主机密钥设置。显式 IP 连接禁用 OpenSSH 连接复用，避免命中该别名原地址上的连接。未指定 IP 时直接使用 `ssh lab`，由发起端的 OpenSSH 客户端配置解析。省略 `--host` 的本机操作直接访问本机，跳过 SSH 地址查找。包中记录逻辑 host 名；IP 留在发起端连接配置中。目标端从校验过的包读取发起端选定的逻辑 host。已有本机预设或绑定时必须与之相符，系统 hostname 仅用于从工作区自动选择本机配置。

**同一台目标机只接受一个逻辑 host 管理，逻辑名称可以不同于系统 hostname。**

| 状态 | `plan` | `apply` |
|---|---|---|
| 尚未绑定，且本机预设与本次选择相符或无预设 | 正常预览，提示首次应用将绑定，不写绑定记录。 | 在主机锁内重新核对并完成预检；通过后将逻辑 host 写入 SQLite，再修改系统。 |
| 已绑定同名 host | 正常检查。 | 正常应用。 |
| 已预设或绑定其他 host | 报告冲突并列出两个名称。 | 在修改前停止。 |

首次应用中途失败也保留绑定。两个首次应用并发时，后取得锁的一方重新读取绑定。本机和 SSH 使用同一份状态。绑定以目标机保留的 SQLite 状态库为依据；系统重装并丢失状态库后，按首次接管处理。

### 分阶段应用结果

`apply --json` 开始执行后，`changes[].result` 按实际路径报告。完成写入或接管并登记成功的条目为 `completed`，执行或登记失败的条目为 `failed`，尚未尝试的条目为 `pending`。列表保留计划顺序。延迟至管理器重载后处理的环境值文件可能排在已完成项之前。全局错误只在错误列表中报告，不归到尚未执行的资源上。
