# 命令行、本地设置与主机选择

<a id="commands"></a>

## 使用方式与配置来源

**每次操作以发起端当前工作区为准，包含未提交修改。** 用户既可以在管理机上集中维护多台主机，也可以在目标机上以本机作为发起端独立更新。第一版不提供按历史 Git 提交或快照部署、回滚配置的功能。

```bash
# 可选：本机要使用的配置名与系统 hostname 不同时，先指定一次
dotm config set host lab

# 在本机配置工作区执行。未手动指定且尚未绑定时，按系统 hostname 查找
dotm plan
dotm apply

# 从管理机通过 SSH 部署
dotm apply --host lab
dotm apply --host lab --host workstation

# 只想查看变更或只需要构建包时，可单独执行
dotm plan --host lab
dotm build
dotm build --host lab

# 在发起端查看各主机的端口声明
dotm ports
dotm ports --host lab --host workstation --json
dotm ports get sshd --host lab
```

| 命令或选项 | 行为 |
|---|---|
| `build` | 离线读取当前工作区，构建每台指定主机的包并写入本地包缓存目录，输出路径和 SHA-256。省略 `--host` 时按本机配置选择规则构建当前主机。 |
| `dotm ports [--host <name> ...] [--json]` | 在发起端按参数顺序离线求值并列出端口表。工作区与默认主机的选择规则同 `build`，无需连接目标端或生成配置包。 |
| `dotm ports get <name> [--host <name>] [--json]` | 在发起端离线读取指定主机的单个生效端口值。工作区与默认主机的选择规则同 `build`。 |
| `dotm disk generate --host <名称> [--output <脚本>] [--arch-packages <目录>]` | 从主机声明生成独立的离线 Bash 脚本，默认写到当前目录的 `disk-<名称>.sh`。见[磁盘布局与离线安装](disks.md#disk-entry)。 |
| `dotm disk prepare-packages --arch-root <目录> --output <目录>` | 为匹配的 Arch 基线准备签名的 Snapper 包集。见[离线软件安装](disks.md#disk-offline-setup)。 |
| `plan` | 在目标端比较声明与实际状态，展示差异、来源、待处理动作及删除候选。完整预览无论有无变化都返回 0。 |
| `apply` | 日常入口。从当前工作区自动准备包，在目标端自动计算并展示本轮计划，通过预检后执行。普通变更自动应用；删除候选按[删除候选](target.md#withdrawal)处理。 |
| `config` | 显示 dotm 的有效设置、来源与配置文件路径。用 `set` 或 `unset` 修改指定项。 |
| `--host <名称>` | `plan` 和 `apply` 省略此选项时操作本机，显式指定时通过 SSH 访问指定主机，即使名称与本机配置名相同。`plan` 和 `apply` 可重复指定多个 host。`build --host <名称>` 仅在发起端构建该主机的配置包。 |
| `--bundle <摘要或路径>` | 优先复用指定包。找不到或已失效时按当前工作区重新选包或构建，并给出提示。 |
| `--strict-bundle` | 必须与 `--bundle <摘要或路径>` 同用。指定包缺失或不再匹配时返回 4，停止该主机的部署。不能与 `--bundle -` 同用。 |
| `--bundle -` | 目标端从标准输入按两段式帧协议接收控制请求头与完整包，核对整包摘要后，从清单读取逻辑 host，在接收端执行。 |
| `--sudo` | 对 `plan`、`apply` 请求目标端提权，对 `import` 请求本机读取进程提权。省略时仅从工作区发起的本机 `apply` 按需提权。 |
| `import <本机路径> <目标.rb>` | 从本机路径导入文件、目录或符号链接，将声明写入工作区内指定的 Ruby 文件。整目录导入可重复指定 `--exclude <模式>`。见[导入现有配置](import.md#import)。 |
| `decrypt <文件>` | 在本机用 age 私钥解密单个文件。默认输出原始明文字节到标准输出，也可指定输出文件；支持加密的原位备份。 |
| `env exec -- <程序> [参数...]` | 在当前账号已部署的环境中启动单个程序，可在纯目标机运行。 |
| `key init`、`key edit`、`key public` | 在本机生成或编辑 age 私钥文件，或从中导出公钥。默认操作当前用户的密钥。 |
| `secret set`、`secret edit`、`secret rekey` | 按当前公钥授权创建、编辑或重新加密指定的敏感项，并同步更新主机敏感项授权元数据。 |

### Fish 补全

安装 dotm 的 Arch 包后，新启动的 Fish 会话会自动加载补全。在源码检出目录手动加载时，运行 `source ./completions/dotm.fish`，并确保构建好的 `dotm` 在 `PATH` 中。

`--host` 和 `config set host` 的候选名称来自工作区入口。`import` 的第一个位置参数补全本机文件与目录，包括带冒号的名称。第二个位置参数补全本机目录和 `.rb` 路径，`--user` 补全本机账号。dotm 先从当前目录向上寻找工作区，再查询用户设置的 `repo`。名称查询只读取本地设置和文件元数据。`plan --host` 和 `apply --host` 的候选遵循 SSH 别名规则。`env exec --` 后由 Fish 按所选程序的补全规则提供候选。

`dotm ports` 补全子命令 `get`。端口查询的 `--host` 与 `dotm build --host` 均补全本地工作区的逻辑主机名，名称作为独立参数传入。列表查询可重复补全 `--host`，`--json` 只补全一次。`dotm ports get` 的 `--host` 与 `--json` 各最多补全一次，输入端口名时不会触发 Ruby 求值。

`dotm disk` 补全 `generate` 和 `prepare-packages`。生成命令的 `--host` 查询本地工作区主机名，不运行 Ruby。包集路径与 Arch 基线目录按本机目录补全。

### dotm 自身的本地设置

第一版提供以下可选设置。程序用 Rust 直接读取 TOML，纯目标机也能读取自己的设置。配置仓库中的主机、feature 和 module 使用 Ruby。默认值足够时，两个 TOML 文件均可省略。

| 键 | 写入位置 | 取值与用途 |
|---|---|---|
| `host` | 机器级 `/etc/dotm/config.toml` | 本机预设的逻辑 host 名，对所有账号和 SSH 部署生效。缺省时沿用已建立的绑定，尚未绑定时按系统 hostname 选择本机配置。 |
| `aur_user` | 机器级 `/etc/dotm/config.toml` | 本机调用 `paru` 构建 AUR 软件包时使用的非 `root` 账号（可选；未设置时按[软件包管理](system-resources.md#packages)规则回退）。 |
| `repo` | 当前账号的用户配置 | 发起端默认使用的配置仓库绝对路径。在 dotm 仓库或其子目录中执行时优先使用所在工作区，离开仓库时才使用此项。两处都没有可用工作区时，提示进入仓库或设置 `repo`。 |
| `jobs` | 当前账号的用户配置 | 一次批量操作中同时处理的主机数上限，取正整数，默认 4，设为 1 时依次处理。 |
| `age_identity` | 当前账号的用户配置 | 本机密钥命令使用的用户私钥绝对路径。 |
| `host_age_identity` | 机器级 `/etc/dotm/config.toml` | 本机命令和目标端部署使用的主机私钥绝对路径。 |
| `user_age_identities.<账号>` | 机器级 `/etc/dotm/config.toml` | `[user_age_identities]` 表成员，指定该账号的部署私钥绝对路径，也作为该账号在本机运行密钥命令的默认设置。 |

用户配置位于 `$XDG_CONFIG_HOME/dotm/config.toml`，未设置或为空时使用 `~/.config/dotm/config.toml`。每个键有固定归属。读取配置时若发现键写错文件、名称未知或值无效，指出文件和键。部署时只有目标端可由 sudo 启动，读取配置仓库和用户设置的进程始终使用发起账号。SSH 收包的目标端只需机器级设置。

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

直接运行 `dotm config` 显示有效值及其来源，包括 host 是手工预设、已绑定还是取自系统 hostname。`dotm config set <键> <值>` 和 `dotm config unset <键>` 按键选择文件，在成功校验后原子保存该项，保留同文件内的其他设置。写入 `/etc/dotm/config.toml` 需要相应权限，用户级设置由当前账号自行维护。

用 `sudo dotm config set user_age_identities.alice /srv/home/alice/.keys/deploy.key` 设置单个账号，用 `sudo dotm config unset user_age_identities.alice` 移除该项。配置接受含文件名、无 `..` 段的绝对路径。文件可在设置后创建。各命令的查找顺序见[私钥选择](secrets.md#identity-paths)。

系统文件保存 host 预设，SQLite 保存首次实际应用建立的绑定。`config unset host` 只在应用锁保护下清除 TOML 中的键，不因机器已绑定而拒绝。手工编辑 TOML 后若预设与绑定冲突，`plan` 和 `apply` 报告两个名称并停止。SSH 地址继续由仓库根目录的 `hosts.rb` 管理，默认编辑器沿用 `VISUAL` 和 `EDITOR`。

### 直接执行 apply

`dotm apply --host lab` 可以作为一台新主机的第一条操作命令。发起端按当前工作区自动构建；如果已有配置包且工作区指纹校验仍一致，可以直接复用。目标端验证包，在应用锁内读取实际状态，调用与独立 `plan` 共用的差异计算逻辑。普通交互输出先列出将要进行的变更，再报告执行结果；常规变更无需额外确认。此前手工运行过 `plan` 也要重新检查实机状态。

构建失败、host 绑定冲突或必需项目预检不完整时，该主机在写入前停止。首次接管、待重试动作、撤回声明后的删除决定仍按[目标端应用](target.md#apply)、[动作重试](system-resources.md#actions)、[状态与恢复](target.md#state)处理。通过 SSH 以 `--bundle -` 接收本轮包时，构建已由发起端完成，远程目标只负责校验、计划和应用。

<a id="exit-codes"></a>

## 退出码与 `--json` 契约

命令行统一按以下退出码分类，便于脚本与自动化验收判定：

<!-- #region cli-exit-code-table -->

| 退出码 | 含义 |
|---|---|
| `0` | 成功完成（包括 `plan` 完整检查后发现待变更项，或 `apply` 存在“稍后决定”的删除候选但其余操作均成功）。 |
| `1` | `ports get` 查询的端口未定义、一般运行时失败、I/O 错误或应用阶段写入/动作失败。 |
| `2` | 命令行参数错误、本地 TOML 配置无效或 Ruby 构建求值错误。 |
| `3` | 预览不完整（如缺少必需权限、无法读取状态库或无法解开必要密文）。 |
| `4` | 声明冲突、host 绑定冲突、包校验失败或敏感项授权过期需要 `rekey`。 |

<!-- #endregion cli-exit-code-table -->

所有主机成功时，批量命令返回 `0`。部分或全部失败时，按严重程度返回对应的非零码，并逐台输出结果。

`plan --json` 与 `apply --json` 在标准输出写入一个 JSON 对象。诊断写入标准错误，交互提示使用发起端终端。

| 层级 | 字段与含义 |
| --- | --- |
| 顶层 | `schema_version`、`command` 和按请求顺序排列的 `hosts` 数组 |
| 主机 | `host`、`status`、`exit_code`、`bundle_sha256`、`workspace_fingerprint`、`changes`、`delete_candidates`、`actions`、`incomplete_reasons`、`errors` |
| 删除候选 | 最终路径、对象类型、预检指纹、本地修改提示和待决定记录 |
| 撤回结果 | `apply` 有处置结果时输出 `withdrawal_results` |

`actions` 列出本轮预计执行、待重试或已经执行的动作。每项给出名称、账号（系统动作为 `null`）、状态、路径、超时秒数和声明来源。预览中的路径来自内容差异或已登记触发，应用结果中的路径来自实际变化及待重试记录。之前执行中断且未记录结果时显示 `unknown`，明确失败显示 `failed`。

### `dotm ports` 输出

仅当 `ports` 后的首个参数为 `get` 时查询单个端口。`dotm ports --host get` 列出名为 `get` 的主机的端口表。列表查询可重复指定 `--host <name>`。单端口查询需要一个 `<name>`，可与 `--host <name>`、`--json` 交错传入，`--host` 至多一次。两种查询都只接受一次 `--json`。`--host` 的值必须是独立的非空参数，可以以 `--` 开头。

未知选项、非 UTF-8 参数、缺少或多余的参数、空值或重复使用限一次的选项，均在求值前返回 `2`。标准输出为空，标准错误给出两行用法。

```text
Usage: dotm ports [--host <name> ...] [--json]
       dotm ports get <name> [--host <name>] [--json]
```

列表查询的文本输出以 `Host <name>:` 开头，每个成功主机之间空一行。没有条目时显示 `(no ports)`。端口按名称升序列出名称、值、状态和 `path:line` 来源。列表用逗号分隔，范围显示为 `start..end`，共享状态附加 `(shared)`。占用来源有多处或与生效来源不同时，额外显示 `claims:`。条目状态见[统一端口表](declarations.md#ports)。

`ports --json` 在标准输出写一个 JSON 对象并以换行结束。以下两项分别示例成功和求值失败的主机：

```json
{
  "schema_version": 1,
  "command": "ports",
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

`dotm ports get` 的端口名长 1 至 64 个 ASCII 字节，首字符为小写字母，其余字符可以是小写字母、数字或下划线。名称格式错误时，命令在主机求值前将诊断写入标准错误，标准输出为空，退出码为 `2`。

| 查询结果 | 文本模式输出 | 退出码 |
| --- | --- | --- |
| 找到端口（含 `defined`） | 标准输出仅含生效值和一个换行符，例如单端口 `2222`、列表 `8080,8081`、范围 `15888..15899`。 | `0` |
| 主机求值成功，端口未定义 | 标准输出为空，标准错误显示 `host "<host>": port "<name>" is not defined`。 | `1` |
| 主机求值失败 | 标准输出为空，诊断写入标准错误。 | 对应的非零退出码，Ruby 求值错误（含端口冲突）为 `2`。 |

`--json` 将查询结果作为单行 JSON 对象写入标准输出，以一个换行符结束。`schema_version` 为 `1`，`command` 为 `"ports get"`，`host` 和 `name` 是所查的逻辑主机名与端口名，`exit_code` 与进程退出码一致。查询成功时，`status` 为 `"ok"`，`port` 与列表中的单个端口条目（`PortEntry`）结构相同，`errors` 为空数组。

```json
{"schema_version":1,"command":"ports get","host":"lab","name":"sshd","status":"ok","exit_code":0,"port":{"name":"sshd","status":"active","value":{"kind":"single","port":2222},"shared":false,"source":{"path":"ports.rb","line":2},"claims":[{"path":"hosts/lab.rb","line":1}]},"errors":[]}
```

两种输出模式都将 Ruby 日志原样写入标准错误。端口未定义或主机求值失败时，JSON 中的 `status` 为 `"error"`，`port` 为 `null`，`errors` 包含诊断。下例查询了未定义的端口 `missing`。

```json
{"schema_version":1,"command":"ports get","host":"lab","name":"missing","status":"error","exit_code":1,"port":null,"errors":["host \"lab\": port \"missing\" is not defined"]}
```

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
| `hosts/<host>/secrets/` | 主机级和用户级敏感项的独立密文，以及集中记录授权公钥和密文摘要的 `metadata.json`。密钥位置见[age 敏感配置与密钥](secrets.md#secrets)。 |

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

* **手动指定。** 在本机运行一次 `dotm config set host lab`，将 `lab` 写入 `/etc/dotm/config.toml` 的 `host` 项。命令只保存名称。首次应用建立绑定前，可以再次运行命令更正名称。
* **按系统主机名选择。** 没有预设或既有绑定时，直接使用操作系统返回的完整 hostname 作为逻辑 host 名。例如 hostname 为 `arch-lab` 时，从当前工作区查找 `hosts/arch-lab.rb` 或 `hosts/arch-lab/host.rb`。按原名精确匹配，保留域名部分。

两种用法均要求恰好存在一个配置入口。找不到时，报错列出选用的名称和查找过的两条路径。尚未绑定时提示可用 `dotm config set host <名称>` 指定配置；已绑定时提示检查当前工作区中该名称的入口。若两份入口同时存在，则列出冲突路径，提示只保留一份。已显式指定名称时，即使用系统 hostname 可以找到其他配置，也要报告指定入口的问题。

`plan` 显示选中的名称和入口路径，只做预览。首次 `apply` 通过预检后固定本机绑定，以后沿用该逻辑 host；系统改名也不会使已部署的机器切换配置。由于 `/var/lib/dotm/state.db` 按[SQLite 状态、锁与权限模型](target.md#state)约定对本地用户可读，常规情况下选择本机 host 读取绑定记录无需提权；仅当站点主动收紧了状态库读权限时，本机 `apply` 才按[本机按需提权](target.md#sudo)提示需要通过 sudo 读取绑定，再由发起账号构建。状态库损坏、入口冲突等错误直接报告。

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
