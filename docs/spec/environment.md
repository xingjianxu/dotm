# 系统与用户的环境变量

<a id="environment"></a>

在主机或 feature 中以变量名和值声明环境。系统作用域给登录用户和 systemd 用户服务提供共同默认值，用户作用域只影响指定账号。某个服务专用的变量声明在实际启动进程的 `.service` 上。目标端将同一份声明分别写成对应入口可读的格式。

```ruby
# hosts/lab.rb
default_user "alice"
login_env "login", "sshd"               # 为这两个白名单 PAM 登录入口启用会话环境（主机顶层任意位置均可调用）
env "EDITOR", "vim", scope: :system
env "PATH", prepend: "/opt/lab/bin", scope: :system

env "EDITOR", "nvim"
env "PATH", prepend: [first("~/.local/bin")], append: "/opt/alice/tools"

systemd.env "backup.service", { "RUST_LOG" => "info" }, scope: :system
```

有目标用户时，省略 scope 的 `env` 属于该用户；没有目标用户时属于系统。普通环境变量先在同一作用域内按变量名执行[声明合并与目标端判定](declarations.md#merge)的普通优先级、`default` 和 `force` 规则，再将账号自身的值覆盖到系统默认值上。unit 的 `environment` 同样逐键合并。

`PATH` 支持三种声明模式：

* **完整替换**：`env "PATH", ["/opt/lab/bin", "/usr/bin"]`，按单个整体值参与普通优先级、`default` 和 `force` 裁决。
* **前插与后插**：`env "PATH", prepend: ...` 和 `env "PATH", append: ...`（可同时指定，单路径或数组均可），允许不同 feature 各自贡献目录片段，通过[声明合并与目标端判定](declarations.md#merge)的 `first` / `last` 控制前后顺序，并自动去除重复目录项（保留首次出现位置）。
* **模式合并规则**：同一作用域内，若生效的是完整替换，则仅采用该完整列表（与普通声明冲突按[声明合并与目标端判定](declarations.md#merge)优先级处理，与 `force` 冲突按强制规则报错）；若仅存在 `prepend` / `append` 片段，则在运行入口继承的基础 `PATH` 前后依次拼接。用户作用域的 `prepend` / `append` 叠加在系统作用域结果之上。当前发起端进程的 `PATH` 不参与构建。
* **用户家目录**：用户级 `prepend` 和 `append` 允许以 `~/` 开头的路径，例如 `~/.local/bin`。斜杠后的路径各段不得为空、`.` 或 `..`。目标机按账号库中的真实家目录展开，在去重前转换为绝对路径。系统级、完整替换和服务专用的目录项仍要求绝对路径。所有路径都禁止冒号。

首版普通变量使用名称合法的单行字面值，写入各后端时分别编码；无法无损表示的值在预检时报错。不得把字面值交给 shell 求值，也不把普通变量中的 `$HOME`、`$PATH` 解释为通用插值。敏感凭据继续通过目标端的敏感文件或服务凭据交付。

| 生效入口 | 目标端的处理方式 |
|---|---|
| TTY、SSH 和显示管理器的 PAM 登录会话 | 主机用 `login_env` 列出接入的标准 Arch 白名单 PAM 服务名。为每个受支持服务接入 dotm 管理的 `session` 规则，用 `pam_env` 按登录账号装载 root 管理的系统和用户值。使用独立文件和可辨识的标记块，保留既有登录及认证规则；不启用读取用户可写的 PAM 环境文件。对 Arch 系统需注意，TTY `login`（`/etc/login.defs`）和 `/etc/profile` 在后续阶段可能改写或重置 `PATH`，`plan` 与验收需区分 PAM 会话阶段值与登录 shell 启动后的最终值。 |
| Bash、Zsh、Fish 及其他 shell | 从已接入的登录会话继承环境，同一会话中换 shell 也沿用父进程传入的值。dotm 不需要改动 `.bashrc`、`.zshrc` 或 Fish 配置。shell 自己的启动文件仍可能覆盖同名值。 |
| systemd 用户服务 | 系统默认值生成 `/etc/environment.d/60-dotm-system.conf`；用户覆盖值写入该用户服务管理器实际配置目录的 `environment.d/70-dotm-user.conf`，缺省位于 `~/.config` 下。使用不同文件名以保留系统的其他键。重载可用的受影响用户管理器，新启动的服务继承新值；尚未启动的管理器在启动时读取。 |
| 系统服务和 unit 专用值 | 为指定系统或用户服务写入 unit drop-in 和专用 `EnvironmentFile=`。复用[systemd 管理](system-resources.md#systemd)的重载、显式重启规则。系统作用域的登录默认值不自动注入所有系统守护进程。 |
| GUI 启动器、非交互 SSH 命令、cron、自定义启动器 | 检查实际启动程序的父进程。经已接入 PAM 或导入了 systemd 用户环境的桌面程序可继承相应值；SSH 远程命令需核实 SSH 会话环境。另提供目标机命令 `dotm env exec -- <程序> [参数...]`，将已应用的系统和当前账号变量（含 `PATH` 的完整替换或前插/后插）叠加到继承环境，直接启动指定程序。这个入口只读取已发布的数据，可在无 Ruby、无仓库的机器上使用。 |

`plan` 按作用域和变量名显示增删改、声明来源、受影响的入口和生效时间。已运行的 shell、桌面和服务继续持有原环境，用户可开新会话或用 `env exec` 立即启动单个程序。撤回变量时只移除 dotm 管理的条目，保留其他来源的设置。首次接管、文件冲突、原子写入及备份沿用[声明合并](declarations.md#merge)与[目标端应用](target.md#apply)规则。

## 配置包与 Rust 数据结构

Ruby 子进程沿用已有的结构化输出通道。`env` 发出一条候选赋值，`systemd.env`（及 `systemd.service` 块内 `env`）按键拆为 unit 环境属性。旧版 `login_env` 发出一组主机允许接入的 PAM 服务名。DSL 2 主机把登录场景写为 `login_scenarios` 声明，固定 `handler: "arch_pam"`，包要求 `target_platform` 和 `login_scenarios` 能力。DSL 2 的系统 module 可以通过 `login_env` 生成含具体白名单服务名的历史资源。发起端把候选项及现有优先级、排序元数据放入 `manifest.json`。普通变量用 UTF-8 字符串，`PATH` 使用独立的值类型（区分 `replace`、`prepend`、`append`）。示例主机入口 `hosts/fields.rb` 如下。

```ruby
for_user("alice") do
  env "EDITOR", "nvim"
end
```

在生成的 `manifest.json` 中，`declarations` 包含以下条目。

```json
{
  "kind": "env",
  "arguments": ["EDITOR"],
  "attributes": {"scope": "user", "value": "nvim"},
  "target_user": "alice",
  "source": {"path": "hosts/fields.rb", "line": 2},
  "feature_calls": []
}
```

* 名称使用 `[A-Za-z_][A-Za-z0-9_]*`。空字符串是一个有效值，撤回声明表示恢复到下层值。拒绝 NUL、CR、LF 和敏感引用。`PATH` 片段在目标端展开后必须为不含冒号的绝对路径。用户路径片段使用 `~/` 时，配置包还须声明 `env_user_home` 能力，旧目标在写入前拒绝该包。
* 目标端在 `target::environment` 中将候选项分别按“系统＋键”“账号＋键”“管理器＋账号（若有）＋服务名＋键”归并，调用[声明合并与目标端判定](declarations.md#merge)的同一套优先级与排序解析器。用户名通过目标端账号库解析为 UID、GID 和实际家目录。已声明 `account` 的新用户在预检中保留对账号的依赖，创建后复核实际身份再写入。通过 NSS 解析到同一账号的多个名字按同一对象检查冲突。
* 解析器输出系统默认表、各账号覆盖表和各 unit 专用表，使用按键排序的映射保证同一输入重复生成相同字节。CLI、PAM、systemd 都复用这些表。`plan` 输出来源、覆盖关系、入口和生效时点；`apply` 在主机锁内使用同一解析器重新检查。新种类在清单版本中显式标识，旧目标端遇到无法识别的必需声明应在写入前说明所需能力。

## 目标端的文件与调用入口

系统环境文件由 root 写入。环境快照和 PAM 文件的上级目录须由 root 拥有，并禁止组及其他账号写入。系统快照和系统服务值文件使用 `root:root 0644`，普通账号可读取公共环境。

| 用途 | 写入及读取约定 |
|---|---|
| PAM 登录环境 | 普通字面变量生成 `/etc/security/dotm/system.env` 和 `users/<uid>.env`；涉及 `PATH` 的 `prepend`/`append` 动态拼接时，另生成符合 `pam_env.conf` 语法的 `/etc/security/dotm/system.conf` 和 `users/<uid>.conf`（利用 `PATH OVERRIDE=...:${PATH}:...` 叠加既有值）。所有文件及父目录由 root 管理，普通账号不能改写，PAM 引用路径绝不指向用户家目录。预检同时核对当前包对活动或仍被引用路径及其祖先所声明的最终类型和权限，避免由同包的目录声明放宽保护。 |
| systemd 用户服务 | 按上表生成 `60-dotm-system.conf` 和 `70-dotm-user.conf`。用户片段只含该账号的覆盖项。`PATH` 的 `prepend`/`append` 使用 systemd `environment.d` 原生支持的 `${PATH:+:${PATH}}` 语法安全拼接。按目标用户管理器启动时采用的 XDG 配置目录定位，避免使用发起端或 sudo 进程自己的 XDG 值。预览按每个键实际所属的文件优先级，报告较高优先级的配置对已知账号的覆盖及其声明来源。已知账号包括声明了用户环境或 systemd 用户单元的账号，覆盖检查也包含这些账号继承的系统键。 |
| 指定的服务 | 在对应系统或用户 unit 配置目录写 `<unit>.d/60-dotm-environment.conf`。其 `[Service]` 段通过 `EnvironmentFile=` 引用同目录的 `60-dotm-environment.env`。系统服务使用 `/etc/systemd/system/<unit>.d/`，用户服务使用该账号实际配置目录中的 `systemd/user/<unit>.d/`。用户服务的值文件权限为 `0600`。引用路径按 systemd 规则转义。由于 `EnvironmentFile=` 不支持运行期变量展开，unit 专用 `PATH` 使用完整替换。预检拒绝 `prepend` 和 `append`。只接受适用的 `.service`，定时任务的环境写到被触发的服务。 |
| 显式启动程序 | 系统默认值另写 `/var/lib/dotm/environment.json`。有覆盖项的用户另有一份仅自己可读写的 `~/.local/state/dotm/environment.json`，固定相对路径以目标账号的实际家目录为准。两份 JSON 均含格式版本、普通变量映射和结构化的 `path` 规则（`replace` 或 `prepend`/`append` 数组），由 `env exec` 和以指定账号执行的 dotm action 在进程启动时叠加到继承环境。用户快照只为实际执行账号读取。 |

声明 `systemd.env "backup.service", { "PATH" => ["/opt/service/bin", "/usr/bin"] }` 时，路径列表为该服务的完整替换。该入口的动态前插或后插在构建或目标端预检时拒绝，并指出变量与声明来源。普通变量值独立适用 `default`、`force`。服务专用值的清单额外要求 `systemd_environment`；尚未实现该能力的目标端会在写入前拒绝。既有 v2 `env` 清单仍可读取。升级到发布 systemd 环境的目标版本后，同一 `env` 声明也生成 `environment.d`，较早目标仍按其支持范围发布显式运行和动作环境。

固定 Arch 基线的环境生成器会忽略右侧直接为空的赋值。dotm 将空值写成恒为空的展开式，并转义普通字面值中的美元符号。服务使用独立的 `EnvironmentFile=` 编码。每个已运行的服务进程继续持有启动时获得的环境。

沿用上例，假设 Alice 的家目录为 `/home/alice`。系统的 `environment.d` 文件包含 `EDITOR=vim` 及系统的 `PATH` 前插规则，Alice 的文件只含 `EDITOR=nvim` 及她的 `PATH` 前插/后插规则。她的显式启动数据为 `{"version":1,"vars":{"EDITOR":"nvim"},"path":{"prepend":["/home/alice/.local/bin"],"append":["/opt/alice/tools"]}}`；Bob 没有个人声明时无需生成这份文件。备份服务的值文件只有 `RUST_LOG=info`。

每个后端独立编码。`environment.d` 会展开美元符号，`pam_env` 的简单值文件、`pam_env.conf` 和 systemd 的 `EnvironmentFile=` 各自使用其支持的语法。对固定的 Arch 基线，用真实解析器核对空值、空格、等号、井号、反斜杠、引号、美元符号和中文值。实现只采用验证过的编码；遇到某个已选入口不能无损表示的值，在该主机写入前标出变量名、入口及 Ruby 来源。生成内容不经过 shell。若最终路径与手写 `file`、目录导入或其他生成项重合，进入同一份资源计划；不能由两套写入逻辑先后覆盖。

<a id="pam"></a>

## PAM 登录入口接入规范（第一版 Arch 白名单）

在 `dsl 2` 主机顶层用 `login_env :console, :ssh, :desktop` 选取登录场景。控制台和 SSH 分别对应 `login` 和 `sshd`。桌面由目标系统管理器确认，检查 `display-manager.service` 指向的 manager 及已活动的受支持 manager。GDM 对应 `gdm-password`，LightDM 对应 `lightdm`，SDDM 对应 `sddm`。结果须唯一且状态可确认，同一目标重复匹配只计一次。只有 PAM 文件存在、没有活动或默认入口时无法确认。安装尚未启动目标系统管理器时，可在首次启动后预览桌面接入。[systemd 显示管理器约定](https://www.freedesktop.org/software/systemd/man/latest/systemd.special.html#display-manager.service) · [GDM 包](https://archlinux.org/packages/extra/x86_64/gdm/files/) · [LightDM 包](https://archlinux.org/packages/extra/x86_64/lightdm/files/) · [SDDM 包](https://archlinux.org/packages/extra/x86_64/sddm/files/)

应用在锁内重新确认落点，发现多项、未知入口、状态不确定或没有可用登录栈时拒绝。已有块继续按真实服务路径记录和撤回，移除 `:desktop` 后无需查询显示管理器即可处理原有标记。逻辑场景与系统 module 声明的具体服务若落到同一路径，共用同一份标记块。

1. **白名单与只读厂商文件处理。** 第一版仅对 Arch Linux 标准布局的白名单 PAM 服务执行自动接入（包含 `login`、`sshd` 以及常见标准显示管理器如 `sddm`、`gdm-password`、`lightdm`）。按 PAM 查找顺序先查 `/etc/pam.d/<服务>`，若仅存在 `/usr/lib/pam.d/<服务>` 中的发行版厂商只读文件，则先将其完整复制到 `/etc/pam.d/<服务>`（属 `root:root`、模式 `0644`）再插入受管标记块，绝不修改 `/usr/lib/pam.d/` 下的厂商文件，也不改动公共 `system-login`。
2. **明确落点与 `pam_env` 安全参数。** 在受支持服务的 `session` 段中，将带标记的 `session substack dotm-env-session` 置于 `pam_systemd.so` 之前（或无 `pam_systemd` 时置于 `session` 段既有 `pam_env` 之后），确保 systemd 用户会话初始化及后续登录 shell 均可见新变量。Linux-PAM 的 `substack` 本身占用控制字段，片段内环境读取规则使用 `optional`。标准公共栈通过 `include` 间接调用 `pam_systemd` 时，在登录入口的对应 `include` 前插入，不改动公共栈。独立片段 `/etc/pam.d/dotm-env-session` 中的每条 `pam_env.so` 均显式指定 `conffile=/dev/null readenv=1 user_readenv=0 envfile=...`（使用 `pam_env.conf` 处理 `PATH` 拼接时则显式指定 `conffile=/etc/security/dotm/... readenv=0 user_readenv=0`），杜绝二次导入系统默认 `/etc/security/pam_env.conf` 或读取用户可写文件。对 SSH 核对服务端有效配置的 `UsePAM yes`。同包声明 `/etc/ssh/sshd_config` 的文件内容时按计划配置核对，未声明或仅管理文件权限、属主时核对目标机当前有效配置。若该路径的计划状态无法确认，预检拒绝继续。Arch 基线的 `pam_env` 会在井号处截断字面值，PAM 启用时在预检中拒绝该变量和来源。若动态 PATH 叠加前 PAM 句柄没有可用 PATH，先使用 `/usr/local/sbin:/usr/local/bin:/usr/bin` 作为登录阶段的基础值，避免引入空搜索项；声明的完整替换不使用该缺省。
3. **非标准布局保护。** 预检核对目标服务是否匹配标准 Arch 布局模板（包括文件归属、所需模块与插入锚点）。遇到不在白名单内的服务、包含复杂跳转或提前返回逻辑的自定义 PAM 栈、或无法确认锚点的配置时，**拒绝自动修改**，在错误报告中列出发现的实际文件路径，并直接输出供管理员参考的手工接入配置片段。
4. **修改、冲突与撤回。** 独立片段稳定落盘后才接入各登录服务。现有文件只管理标记块，保留权限模式并在修改前复核原文，首次修改 `/etc/pam.d/` 既有文件按[首次覆盖备份](target.md#backups)备份。发现块内被手工改动或存在重复标记时报告冲突并停止，绝不将整个登录入口列入删除候选。撤回单个登录入口时只移除其标记块；最后一个引用解除后，才可清理私有规则与数据文件。整个过程无需重启 sshd，也不中断已有会话。

<a id="env-inspect"></a>

## 查询、导出与执行

`dotm env` 读取系统和当前账号的环境快照，分别显示每层已部署的变量与 PATH 规则，并给出合并结果。缺少的层按空配置处理，快照格式无效或不可读时报错。命令在纯目标机运行，直接使用已部署快照。

`dotm env --json` 输出包含 `schema_version: 1`、`command: "env"`、`exit_code`、`system`、`user` 和 `effective` 的 JSON 对象。`system` 和 `user` 为带 `version`、`vars` 和可选 `path` 的快照对象，未部署的层为 `null`。`effective.vars` 是用户层覆写系统层后的变量。`effective.path` 是将两层已部署规则应用到调用进程的 PATH 后得到的目录数组，未部署 PATH 规则时为 `null`。

`dotm env export [--shell fish|sh]` 将生效的已部署变量和值输出为可载入的 shell 语句。有 PATH 规则时也输出重组后的 PATH。每个值和路径按指定 shell 的语法转义。省略 `--shell` 时，`$SHELL` 的文件名为 `fish` 则输出 Fish 格式，否则输出 POSIX sh 格式。两种查询只读取调用账号对应的数据。

`dotm env -- <程序> [参数...]` 与 `dotm env exec -- <程序> [参数...]` 使用相同的环境叠加和执行逻辑。

## 服务生效、撤回与 env exec

* **写入顺序。** 将值文件、JSON、用户片段和 drop-in 列入统一计划。先准备被引用的数据，再更新其引用；撤回时顺序相反。对单文件使用原子替换，只写发生变化的内容。分别记录已完成写入和待执行的管理器重载；发生中途失败按[目标端应用](target.md#apply)、[动作重试](system-resources.md#actions)、[状态与恢复](target.md#state)恢复。用户目录中的写入严格遵循[安全写入](target.md#writes)防符号链接攻击规范。
* **局部受管记录。** SQLite 为 PAM 标记块保存服务名、文件路径及上次写入的块摘要，为独立生成文件沿用[SQLite 状态、锁与权限模型](target.md#state)的受管文件记录。比较共享文件时以实机最新正文为基底，只替换自己的块。保留块外手工调整；发现块本身已变或归属不明时列出差异，停止修改该入口。
* **生效时间。** 按受影响的管理器合并重载。系统默认用户环境变化时覆盖当前需要更新且在线的用户管理器；离线管理器下次启动时读取。unit 的值文件随服务进程下次启动读取，drop-in 变化要重载。已经运行的服务只在声明重启动作时重启。对桌面仅报告能验证的启动路径。生成器、其他来源的导入或 shell 启动文件也可能覆盖变量，`plan` 区分“已部署到入口”和“已从进程验证”。
* **撤回。** 撤回用户声明时删除该用户各生效入口中的对应键，系统值继续存在。若独立生成文件的最后一项撤回，先使 dotm 的内容或引用失效，再按[声明撤回](target.md#withdrawal)处理空的自有文件；保留文件也不会重新激活该项。共享 PAM 文件只撤销自己的块，从手写文件或其他环境来源继承的变量继续有效。
* **撤回与重试顺序。** 共享 PAM 入口在锁内核对局部标记，移除块后保留完整文件。最后一条引用解除后，移除其私有片段中的赋值。撤回预检检查同包计划更新或新增后的 PAM 栈，`/etc/pam.d` 中的同名配置优先于 `/usr/lib/pam.d`。独立引用仍在或最终栈无法确认时停止撤回。先移除 systemd drop-in 中的引用，受影响的在线管理器完成重载后，再中和对应的值文件；离线管理器在下次启动时读取。已经中和的自有文件从后续预览进入普通删除候选。无论保留、延期还是确认指纹变化，已中和的文件都不恢复旧值。普通手写文件按其自身声明及普通撤回规则处理。
* **已发布文件的来源。** 在替换生成文件前记录待发布对象的身份，在落库时记录实际生成类型和摘要。恢复按原盘上的对象及当前声明继续处理。旧目标数据库若只有普通文件摘要，且相关专用路径无法判定来源，预检报告具体路径并保持现状。先用新版重应用原环境声明记录来源，再撤回；普通手写声明重应用后也会记录其普通来源。
* **显式启动。** `dotm env exec -- <程序> [参数...]` 根据实际调用账号解析家目录，读取系统与该账号的已部署 JSON，在继承环境上依次叠加普通变量并按 `replace` 或 `prepend`/`append` 规则重组 `PATH`。缺少某一层表示该层没有配置；格式错误或权限不足则报出对应路径。Rust 通过 `std::process::Command` 设置环境，以 Unix `CommandExt::exec` 交接进程并保留参数边界、信号与程序退出状态。该命令不启动登录 shell、不执行变量中的文本，也不读取其他账号的快照。

技术参考见 [Linux 进程环境](https://man.archlinux.org/man/environ.7.en)、[PAM 环境模块](https://man.archlinux.org/man/pam_env.8.en)、[PAM 账号条件](https://man.archlinux.org/man/pam_succeed_if.8.en)、[OpenSSH 服务端配置](https://man.archlinux.org/man/sshd_config.5.en)、[systemd 用户环境](https://man.archlinux.org/man/environment.d.5.en)、[PAM 服务栈](https://man.archlinux.org/man/pam.d.5.en)、[systemd 环境生成器](https://man.archlinux.org/man/systemd.environment-generator.7.en)及 [systemd 服务执行环境](https://man.archlinux.org/man/systemd.exec.5.en)。
