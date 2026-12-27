# 软件包、账号与 systemd

<a id="accounts"></a>

## 账号、linger 与登录 shell

`default_user` 指定用户级声明的默认账号，`for_user` 可以为其他用户分别启用 feature，`for_system` 可随时切回系统上下文。`account(name, ...)` 是主机全局声明，创建缺少的账号或校正已有账号的受管属性。主机最终设置的 `default_user` 和 [`system/users` 内置模块](system/users.md) 都调用同一个 `account` 原语。`for_user` 引用缺少的账号时给出提示。

### `account` 属性

| 属性 | 取值与作用 |
| --- | --- |
| `linger:` | 布尔值，开启或关闭 systemd linger。省略时保留现状。 |
| `system:`、`create_home:` | 布尔值，仅影响创建。普通账号默认创建家目录，`system: true` 的账号默认不创建。 |
| `uid:`、`primary_group:` | UID 为 `1..4_294_967_294` 内的整数。主组用 Unix 组名或同范围 GID，须在目标机存在。 |
| `home:`、`move_home:` | 家目录为规范绝对路径，允许 `/`，禁止空路径段、`.`、`..`、冒号、空白和控制字符。`move_home: true` 要求合并后有 `home:`。迁移已有账号的家目录时，目标路径须尚未存在。 |
| `comment:` | UTF-8 GECOS 注释，允许空字符串，禁止冒号和控制字符。 |
| `groups:`、`groups_mode:`、`remove_groups:` | 附加组加入与移除清单见下述合并规则。 |
| `nologin:` | 布尔值，为 `true` 时设置 `/usr/bin/nologin`。此路径须可执行，无需列在 `/etc/shells` 中。 |
| `password_hash:`、`locked:` | `password_hash:` 直接接受 Linux `crypt(3)` 密码哈希字符串（如 `'$y$...'`、`'$6$...'`），不再接受 `secret(...)`。`locked:` 用布尔值控制密码锁定。 |
| `nopasswd:` | 布尔值。为 `true` 时允许该账号免密 sudo 执行任意命令，为 `false` 时取消账号声明授予的免密。省略时继承其他声明。 |

所有可选属性均支持 `default(...)` 与 `force(...)`。标量按属性独立裁决，密码哈希按内容优先级裁决，同一最高优先级的不同哈希报冲突。组名接受单个字符串或字符串数组，去重后按名称排序。

- `groups_mode: :append` 为默认模式。跨声明分别对 `groups:` 和 `remove_groups:` 取并集。应用以当前附加组为基础加入前者、移除后者，两集合重叠时报错。
- `groups_mode: :exact` 把每条 `groups:` 清单作为整体按优先级择一，显式 `groups: []` 清空附加组，省略 `groups:` 则保留。存在 `remove_groups:` 声明时拒绝该模式。两种模式均排除主组，`remove_groups:` 不接受空清单。
- 构建和目标预检均拒绝为 `root` 设置 `system:`、`uid:`、`primary_group:`、`home:`、`create_home:`、`move_home:` 及 `groups_mode: :exact`。

<a id="account-ssh"></a>

### 用户 SSH 密钥

`default_user`、`account` 和 `system/users` 的用户条目接受同一组参数。私钥只需声明密文路径。

```ruby
default_user "alice", identity_secret: "@/secrets/alice.age",
  authorized_keys_files: "keys/ssh/alice.pub"

account "bob", identity_secret: "@/secrets/bob.age",
  identity_file: "~/.ssh/id_ed25519"
```

| 参数 | 行为 |
| --- | --- |
| `identity_secret:` | 工作区中的 age 密文路径。支持相对于声明文件的 `.age` 路径和工作区根路径 `@/`。应用时还原私钥的原始字节。 |
| `identity_file:` | 默认为 `~/.ssh/id_rsa`。随 `identity_secret:` 提供时可指定 `~/.ssh/` 下的直接子文件。文件名须匹配 `[A-Za-z0-9_][A-Za-z0-9_.-]*`，并避开 `authorized_keys`、`authorized_keys2`、`config`、`environment`、`known_hosts`、`known_hosts.old`、`rc`。单独传入该路径时构建报错。 |
| `authorized_keys:` | 单条入站授权公钥、非空数组，或用于接管并清空文件的 `[]`。 |
| `authorized_keys_files:` | 工作区根目录下的相对路径或非空路径数组。每个 UTF-8 文件提供一条 OpenSSH 公钥。 |

两个入站公钥来源在同一调用中互斥。读取文件后去除首尾空白，拒绝超出工作区的文件、证书、授权选项和多行公钥。结果按首次出现去重。公钥文件参与构建指纹。缺少发起端 `ssh-keygen` 时采用 Ruby 校验，并停用本次构建缓存。

同一账号分别裁决私钥路径与密文组合、入站公钥内容。`nil` 等同于省略。`identity_secret:`、`authorized_keys:` 和 `authorized_keys_files:` 支持 `default(...)` 与 `force(...)`。在普通或默认优先级内，主机直接声明优先于 feature 直接声明，后者优先于模块声明，最终同级值须一致。各来源的强制值须一致。`default_user` 的密钥随最终默认账号声明生效。

按目标机账号的实际家目录展开，`~/.ssh` 权限为 `0700`，私钥和授权公钥归目标账号，权限为 `0600`。`~/.ssh/id_rsa` 是 OpenSSH 默认查找路径之一，其他路径可在 [SSH 客户端配置](network/ssh.md) 中引用。额外私钥可用用户作用域的 `file` 与 `secret(...)` 声明。

配置包携带密文，预览隐藏私钥明文。首次覆盖私钥时用工作区公钥加密备份。撤回声明后用 `plan` 核对删除候选，账号与 `~/.ssh` 目录保留。[age 备份与恢复](secrets.md#decrypt)

### 账号免密 sudo

`default_user "alice"` 为最终默认账号声明存在。每次设置仍影响随后的用户级声明。只有最后一次设置的账号参与这项账号声明，使用同名 `account` 或 `system/users` 声明补充家目录、UID、附加组等属性。`default_user` 也直接支持 `password_hash:`，原样转发给底层 `account` 原语校验并按内容优先级合并。

DSL 2 主机和 feature 用 `account "alice", admin: :passwordless` 声明整机免密授权。可用 `:none` 明确关闭此项授权，省略 `admin:` 继续合并其他来源提供的值，全部省略时没有账号免密规则。主机显式值按既有账号标量优先级与 `system/users` 的 `nopasswd:` 合并。`admin:` 支持 `default(...)` 与 `force(...)`。`keep_user_services: true` 让该用户的服务在退出登录后继续运行，Arch 映射到 linger。此选项也支持 `false` 和属性优先级。DSL 2 主机与 feature 使用这两个公开选项，module 中的底层 `nopasswd:` 和 `linger:` 沿用原义。

无 `dsl 2` 标记的主机仍默认为最终账号授予免密 sudo。`default_user "alice", nopasswd: false` 显式关闭默认账号的免密权限，`true` 显式开启。该关键字显式提供时优先于同名账号的其他声明。省略时，先按 `account` 标量优先级合并其他显式值，随后才采用默认用户隐式的 `true`。其余账号仅当合并值为 `true` 时获得授权。`root` 无需生成免密规则。

存在免密授权时，dotm 声明依赖 Arch 官方 `sudo` 软件包，并管理 `/etc/sudoers.d/50-dotm-account-sudo`。目标端核对受权账号是唯一且与 NSS 一致的本地账号。文件按账号名排序，每个账号一条 `ALL=(ALL:ALL) NOPASSWD: ALL`。目标机主配置须加载 `/etc/sudoers.d`。该文件以 `root:root`、`0440` 在 `visudo -cf` 校验后原子发布。sudo 按系统配置解析账号规则和其他 sudoers 授权。

取消或撤回账号声明授予的免密，在下一次成功应用时更新规则。最后一条规则撤回后自动移除该文件。`system/sudo` 及其他文件中的授权按各自声明生效。专用路径已由其他配置占用、或生成的文件被本地修改时，预览报告冲突并保留现有文件。

迁移到 DSL 2 时，先保留独立的管理通道，再用 `plan` 核对账号和授权变更。需要保留账号免密时，在 `default_user "alice"` 之外写明 `account "alice", admin: :passwordless`。由其他来源管理授权时，可以使用 `account "alice", admin: :none` 关闭这项规则。已有的其他 sudo 授权仍按各自来源生效。账号凭据继续由相应声明管理。

### 比对与应用

目标端按 NSS 与本地 `/etc/passwd` 核对已有账号的身份。管理扩展属性时，已有账号须对应唯一的本地条目。预览比较本地账号、组成员关系及需要读取的 `/etc/shadow` 条目，拒绝 UID 冲突或缺失的主组、待加入组。有包待装时，缺失组延至安装后复核。账号尚待创建时，依赖其身份的资源在预览中列为待处理。

构建和目标端均按 UTF-8 检查密码哈希：至少 13 字节，以 `$` 开头，仅含可打印且非空白、非冒号的 ASCII 字符，拒绝尾部 CR/LF 与其他控制字符。设置哈希后默认启用该密码，`locked: true` 保持锁定。未另设哈希时，`locked: false` 要求已有可用哈希。读取 `/etc/shadow` 遇到权限不足时报告提权需求。密码哈希仅通过 `chpasswd -e` 的标准输入交给系统工具，命令行参数、预览、应用报告、日志和 SQLite 均不记录哈希。

应用在主机锁内安装软件包并复核组后，用 `useradd` 创建账号，随后用 `usermod`、`chpasswd -e` 同步属性、密码和锁定状态并回读核验。创建账号或改变 UID、主组、家目录后，用实机身份重新比较同轮的依赖资源。新建用户文件默认使用该账号的 UID 和主 GID，已有文件未声明组时保留实机组。此后校正 linger，再处理文件、systemd 和变更动作。撤回 `account` 声明会保留账号、数据和实机属性。

### 登录 shell

`dsl 2` 主机和 feature 通过 `system/users` 的 `shell:`、`shell_on_withdrawal:` 或对应 shell module 管理登录 shell。以下原语适用于 module 及旧版声明。

`login_shell(path, on_withdrawal: nil)` 声明 `default_user` 或 `for_user` 指定账号的登录 shell。路径须为绝对路径，切换只适用于系统账号库与本地 `/etc/passwd` 对应的账号。可用 `account` 创建在 `for_user` 中引用的账号。在 `path` 上使用 `default(...)` 或 `force(...)` 可为路径和撤回设置一起指定优先级。同一账号的声明按现有属性优先级合并。`nologin: true` 与同一账号的有效登录 shell 路径互斥，允许同时使用解除管理的 `login_shell(nil)`。

预览显示现有路径、目标路径及计划操作。应用在主机锁内安装本轮声明的软件包，核对所需 shell 可执行且已登记于 `/etc/shells`。账号属性、配置文件、systemd 与动作处理完毕后，使用 `/usr/bin/usermod --shell` 切换并回读确认。已使用目标路径的账号无需再次切换。需要切换时使用管理员权限。

设置 `on_withdrawal:` 并实际完成切换后，dotm 在仅管理员可写的 `/var/lib/dotm/login-shells.db` 记录账号名、UID、受管路径和撤回路径。撤回声明时，账号身份及当前路径仍与记录匹配才切至撤回路径。用户手工改换 shell 或账号身份变化时保留实机状态。调用 `login_shell(nil)` 会解除管理并清除撤回登记，保留现有登录 shell。中断后，dotm 在锁内按实际账号及路径核对待完成操作，再决定是否重试。

<a id="packages"></a>

## 软件包管理（pacman 与 paru / AUR）

软件安装与配置文件可分别声明。主机与所有 feature 的官方软件包（`packages`）和 AUR 软件包（`aur_packages`）分别按主机取并集（均支持变参或数组）；无论多少用户引用，每个缺失包只需补装一次。已安装的包跳过，撤回软件包声明后保留已安装的软件。

* **本地状态核对**：预检统一通过目标机 `pacman` 本地数据库核对包是否已满足，正确识别软件包组（package group，所有成员均已安装视为满足，缺少部分成员则只补装缺失成员）、虚拟提供项（`provides`）以及已安装的 AUR 外部包（foreign packages）。已满足项跳过，不构成提权或调用 `paru` 的理由。

  软件包组从目标机同步库展开，按本地库中的实际成员名核对。单包或虚拟提供项使用 pacman 的依赖核对。
* **官方仓库包（`packages`）**：仅执行 `pacman -S --needed --noconfirm <缺失官方包列表>`。**严禁执行 `pacman -Sy <包>`（避免部分升级）**，也不自动触发全系统升级。若因本地同步库索引陈旧导致镜像返回 404，或遇到包冲突，本次应用直接报错停止并提示先在目标机执行 `pacman -Syu`。
* **Arch Linux CN 引导**：常规应用通过内置 [`package-manager/arch`](package-manager/arch.md) 补装 `paru` 时，先校验并发布模块的 pacman 配置，再单独同步 `archlinuxcn`。随后使用 pacman 按依赖顺序安装缺失的密钥环和 `paru`。该流程使用目标机原有的签名信任及官方同步数据库。只读预览报告引导安装，JSON 的 `packages.archlinuxcn` 按安装顺序列出待装的 `仓库/包名`。
* **AUR 软件包（`aur_packages`）**：在官方仓库包补装完成后，针对仍缺失的 AUR 包通过 `paru` 安装：
  * **非 `root` 构建账号**：由于 `makepkg` / `paru` 严禁以 `root` 身份运行，目标端按以下优先级确定构建账号：`/etc/dotm/.current/config.toml` 中的 `aur_user` → 主机声明的 `default_user` → 若目标端本身以非 `root` 启动则使用当前账号。安装软件包先于创建账号和应用 sudo 规则，同轮安装 AUR 时使用已存在且已授权的构建账号。若最终仍无法确定存在的非 `root` 账号，预检报错停止。
  * **构建与安装方式**：目标端在降权至上述构建账号（加载其家目录与基本环境）后调用 `paru -S --aur --needed --noconfirm --skipreview <缺失 AUR 包列表>`。paru 使用系统 pacman 和非交互 sudo，目标机的 sudo 策略判定实际命令及有效的缓存认证。AUR 安装阶段不刷新数据库或执行全系统升级。预检报告缺少必要的 `paru` 命令、构建环境或已能确认缺失的非交互安装权限。归档路径或随命令参数而变的授权在安装时由 sudo 核对，预览报告这一状态。
  * **安全与预览**：`plan` 明确区分“官方仓库待安装”与“AUR（paru）待安装”及预计使用的 `aur_user`。同一包名同时出现在 `packages` 和 `aur_packages` 时在构建阶段报冲突。

<a id="systemd"></a>

## systemd 与文件变更动作

### 顶层服务和定时任务

新版主机与 feature 用 `service` 和 `schedule` 声明自定义进程。默认按当前目标账号推断作用域，可以用 `scope: :system` 指定系统管理器。显式 `scope: :user` 需要目标账号。

```ruby
dsl 2

service :collector, command: ["/opt/lab/collect", "--format", "json"], enabled: true
for_user "backup" do
  schedule :archive, command: ["/opt/lab/archive"], every: :daily
end
```

Arch 将 `service` 编译成 `dotm-<名称>.service`，以 `Type=exec` 运行。系统服务由 `multi-user.target` 拉起，用户服务由 `default.target` 拉起。周期任务对应同名前缀的 `.service` 和 `.timer`，采用日历触发并通过 `timers.target` 启用定时器。服务进程按作用域由系统或用户管理器运行。命令参数按字面值传递。

同一作用域和账号下，同一逻辑名不得同时定义服务和周期任务。模块不能重复声明对应完整单元或其启停状态。`enabled: false` 停止并禁用常驻服务或定时器。准备退出管理时，先应用该状态，再移除声明并核对文件删除候选。选项、管理器路径和原生模块配置参见[顶层 DSL 规范](top-level-dsl.md#packages)和下文。

### 单元启停、专用环境与用户管理器

下文的 `systemd.*` 入口供 module 使用。无版本标记的主机和 feature 也可以直接调用。

```ruby
# features/backup-client/feature.rb 中的用户级声明
systemd.enable "backup.timer", scope: :user

# hosts/lab/host.rb 中覆盖启用状态或注入服务专用环境
for_user "backup" do
  systemd.disable "obsolete.timer", scope: :user
  systemd.env "backup.service", { "RUST_LOG" => "info" }, scope: :user
end
```

所有 systemd 声明统一组织在 `systemd` 命名空间下，既支持单条点号调用（如 `systemd.enable`、`systemd.service`），也支持通过 `systemd(scope: :system | :user) { ... }` 块为块内所有声明设置共同作用域。在块内可直接访问 `host_id`、`target_user`、`params` 与优先级修饰符。

单元的启停统一使用 `systemd.enable` 与 `systemd.disable`，支持一次传入多个单元名（或数组），涵盖 `service`、`timer`、`socket`、`path`、`target`、`slice`、`mount`、`automount`、`swap` 九种受管单元类型。`scope: :system` 指向系统管理器，`scope: :user` 指向目标用户的管理器；省略 `scope` 时与 `env`、`action` 一致——存在目标用户时默认为 `:user`，无目标用户时默认为 `:system`。`mount`、`automount` 与 `swap` 仅支持 `:system` 作用域，省略 `scope:` 时（即使主机设置了 `default_user`）默认使用 `:system`（直接写在显式 `for_user` 块内时输出 `warning:` 提示并采用 `:system`），显式传入 `scope: :user` 或在 `systemd(scope: :user)` 块内调用时在构建阶段报错。

* `systemd.enable` 表示将单元设为开机自启，并在 `apply` 后确保单元处于运行状态；`systemd.disable` 表示关闭开机自启并在 `apply` 后确保停止。两者通过 `priority: :default` / `priority: :force` 参与优先级裁决（不再用修饰符包裹单元名），同级冲突报错。从配置移除启停声明不会自动禁用或停止对应单元。
* 系统级 `.service` 的 `systemd.enable` 可用 `refuse_if_active:` 声明其他具体 `.service` 单元组成的非空数组。预览和应用预检按声明的单元名查询 systemd，别名由目标机的 systemd 配置解析。单元处于 `active`、`activating`、`reloading` 或 `refreshing` 时报告冲突并拒绝应用。dotm 在改变启用状态前和启动前重新核对，查询无法确认状态时也会阻断。受保护的启动使用 `--job-mode=lenient`，systemd 会移除事务中非必需的活跃冲突停止任务，并拒绝必须停止活跃冲突单元的事务。启用或运行的最终值为 `true` 时，同一服务的保护列表取并集，包含不同优先级启用声明中的保护。最终值均为 `false` 时可以继续禁用和停止服务。此参数不会管理其他单元，也不附加 systemd 单元依赖。
* `systemd.enable` 可用 `restart_on:`、`reload_on:` 和 `try_restart_on:` 为具体单元（不支持未实例化的模板单元，如 `foo@.service`）声明变更触发路径，接受单个路径字符串或非空路径数组；系统级要求绝对路径，用户级额外支持 `~/`，路径不得含 `..` 或 NUL。三种模式仅在 `apply` 期间监听本轮资源的内容、类型（目录新建除外）或符号链接目标变更，仅修改权限/属主不触发；`systemd.disable` 不接受这些参数。同一单元的多种模式各自独立监听，同轮多项命中时合并执行一次最强操作（强度序：`reload` < `try-restart` < `restart`）；同一路径同时出现在多种模式时按最强操作记录。若同一单元的最终 `enabled` 与 `running` 均为 `false`（例如被 `systemd.disable` 覆盖），则不触发重启或重载。执行时序位于 `daemon-reload`、`systemd-tmpfiles --create` 和单元运行状态同步之后；`restart` 与 `refuse_if_active:` 并存时，重启前重新校验冲突并使用 `--job-mode=lenient`。失败或结果未知记录在 SQLite 待重试队列中，下次 `apply` 即使文件未再变更也会按命中路径对应的最强操作重试；安装期记为 `skipped_install`，离线用户管理器记为 `skipped_offline`。
* `systemd.env`（及完整 `systemd.service` 块内的 `env` 快捷方法）仅适用于 `.service`，按变量名逐键合并（支持 `default` / `force`），并生成 `<unit>.d/60-dotm-environment.conf` 及独立 `EnvironmentFile=`（详见[环境变量规范](environment.md#environment)）。
* 配置包通过版本 2 清单中的 `systemd_unit` 能力声明启停控制，涉及 `.service`/`.timer` 以外的新后缀时额外声明 `systemd_unit_types`，使用服务专用环境时额外声明 `systemd_environment`，使用 `refuse_if_active:` 时额外声明 `systemd_unit_refuse_if_active`，使用 `restart_on:`、`reload_on:` 或 `try_restart_on:` 时额外声明 `systemd_unit_triggers`。

当本轮变更了以下任一路径时，自动标记对应管理器需要执行 `daemon-reload`：

* 系统管理器：`/etc/systemd/system/` 下由普通 `file`/`symlink` 或 unit DSL 写入的 unit 文件、drop-in 文件，或被撤回删除的受管 unit 文件。
* 用户管理器：该目标用户实际配置目录（缺省 `~/.config/systemd/user/`）下的 unit 文件、drop-in 文件，或用户级 `environment.d` 配置文件变更。

处理声明的启用状态变更后，dotm 按受影响的 systemd 管理器分别合并 `daemon-reload`。同一轮中系统管理器只需处理一次，各用户管理器分别处理。重载成功后再同步运行状态。已运行的服务只有在声明了 `restart_on:`/`reload_on:`/`try_restart_on:` 或显式 `action` 且命中变更路径时才会重启或重载。管理器重载失败时，下次先重试，已经写好的 unit 无需重写。

新建或未登录用户的管理器可能处于离线状态。调用 `systemd.enable` 时，离线用户通过目标账号及其实际配置目录完成离线 `enable` 并核实启用链接，`daemon-reload` 与本次 `start` 记为 `skipped_offline`（不阻断 `apply`）；用户管理器下次启动或开启 `linger` 后自动加载并启动已启用的单元。账号是否启用 linger 只服从 `account` 中的显式声明。

### 服务、定时器与 drop-in 声明

```ruby
systemd scope: :system do
  service "worker.service", enabled: true do
    description "后台任务处理器"
    type "simple"
    after "network-online.target"
    working_directory "/opt/worker"
    user "worker"
    exec_start ["/opt/worker/bin/worker", "--config", "/etc/worker.toml"]
    restart "on-failure"
    restart_sec "5s"
    env "RUST_LOG" => "info"
    service "ProtectSystem" => "strict", "PrivateTmp" => true
    wanted_by "multi-user.target"
  end

  timer "backup.timer", enabled: true do
    description "每日备份定时器"
    on_calendar "daily"
    randomized_delay_sec "15m"
    persistent true
    target_unit "backup.service"
    timer "FixedRandomDelay" => true
    wanted_by "timers.target"
  end

  dropin "nginx.service", "50-restart.conf" do
    restart "on-failure"
  end

  dropin "backup.timer", "50-schedule.conf" do
    on_calendar "hourly"
  end
end
```

`systemd.service`、`systemd.timer` 与 `systemd.dropin` 沿用作用域推断规则（`mount`/`automount`/`swap` drop-in 仅限 `:system`）。`systemd.service` 与 `systemd.timer` 支持可选关键字 `enabled: true / false`（支持 `default` / `force`），等价展开为同时声明同作用域的 `systemd.enable` / `systemd.disable`。完整 `systemd.service` 必须声明 `exec_start`；完整 `systemd.timer` 必须声明至少一个触发条件（`on_calendar`、`on_boot_sec`、`on_startup_sec`、`on_active_sec`、`on_unit_active_sec`、`on_unit_inactive_sec` 或通过 `timer` 逃生舱声明 `OnClockChange`/`OnTimezoneChange`）；`systemd.dropin` 支持上述全部 9 种受管单元类型，必须声明至少一个字段，且片段名必须是单个以字母、数字、下划线或连字符开头的 `.conf` 文件名。同 section 内同一指令最多出现一次。

| 入口 | Ruby 字段 | 写入位置 | 取值 |
| --- | --- | --- | --- |
| 通用 | `description` | `[Unit] Description=` | 单行文本（按字面值转义 `%` → `%%`） |
| 通用 | `after` / `wants` / `requires` | `[Unit] After=` / `Wants=` / `Requires=` | 单个合法 unit 名称或其非空数组 |
| 通用 | `wanted_by` | `[Install] WantedBy=` | 单个 `.target` 名称或其非空数组 |
| 通用 | `unit` / `install` | `[Unit]` / `[Install]` | 受控逃生舱哈希（字符串/布尔/整数/数组，保留 `%` specifier 原样） |
| `systemd.service` / `.service` drop-in | `type` | `[Service] Type=` | `simple`、`exec`、`forking`、`oneshot`、`dbus`、`notify`、`notify-reload` 或 `idle` |
| `systemd.service` / `.service` drop-in | `working_directory` | `[Service] WorkingDirectory=` | 绝对路径（可选 `-/` 前缀，按字面值转义 `%` → `%%`） |
| `systemd.service` / `.service` drop-in | `user` / `group` | `[Service] User=` / `Group=` | 合法账号/组名或数字 ID（仅限 `scope: :system`） |
| `systemd.service` / `.service` drop-in | `dynamic_user` | `[Service] DynamicUser=` | 布尔值，渲染为 `yes` 或 `no`（仅限 `scope: :system`） |
| `systemd.service` / `.service` drop-in | `sysuser` | `[Service] User=`、`Group=`、`DynamicUser=no` | 需创建或复用的系统账号名（仅限 `scope: :system`） |
| `systemd.service` / `.service` drop-in | `exec_start` | `[Service] ExecStart=` | 单条命令的字符串数组，首项为可执行文件的绝对路径（按字面值转义） |
| `systemd.service` / `.service` drop-in | `restart` | `[Service] Restart=` | `no`、`on-success`、`on-failure`、`on-abnormal`、`on-watchdog`、`on-abort` 或 `always` |
| `systemd.service` / `.service` drop-in | `restart_sec` | `[Service] RestartSec=` | 非负数值字符串，可带 `us`、`ms`、`s`、`m`、`min`、`h`、`d` 或 `w` 单位；省略单位时按秒处理 |
| 完整 `systemd.service` | `env` | `systemd.env` 专用环境文件 | 非空环境变量哈希（等价于同作用域的 `systemd.env`，不可在 drop-in 中使用） |
| `systemd.service` / `.service` drop-in | `service` | `[Service]` | 受控逃生舱哈希 |
| `systemd.timer` / `.timer` drop-in | `on_calendar` | `[Timer] OnCalendar=` | 单行日历表达式字符串或其非空数组 |
| `systemd.timer` / `.timer` drop-in | `on_boot_sec` / `on_startup_sec` / `on_active_sec` / `on_unit_active_sec` / `on_unit_inactive_sec` | `[Timer] On*Sec=` | 时长字符串或其非空数组 |
| `systemd.timer` / `.timer` drop-in | `accuracy_sec` / `randomized_delay_sec` | `[Timer] AccuracySec=` / `RandomizedDelaySec=` | 单个时长字符串 |
| `systemd.timer` / `.timer` drop-in | `persistent` / `wake_system` | `[Timer] Persistent=` / `WakeSystem=` | 布尔值（渲染为 `yes` / `no`） |
| `systemd.timer` / `.timer` drop-in | `target_unit` | `[Timer] Unit=` | 单个 `.service` 单元名 |
| `systemd.timer` / `.timer` drop-in | `timer` | `[Timer]` | 受控逃生舱哈希 |
| 其他类型 drop-in | `socket` / `path` / `slice` / `mount` / `automount` / `swap` | 对应类型主段 | 仅在匹配后缀的 drop-in 中可用的受控逃生舱哈希（`.target` 无独立主段） |

命令参数通过 `exec_start` 按字面值传递，包括空参数、空格、美元符号和百分号。受控逃生舱校验指令名（`[A-Za-z][A-Za-z0-9-]*`）、禁止控制字符与末尾反斜杠续行、布尔值序列化为 `yes`/`no`；在 drop-in 中允许空字符串 `""` 显式清空列表指令。drop-in 中的 `exec_start` 与定时器触发器专用方法（`on_calendar`、`on_*_sec`）自动先输出 `Key=` 清除已有值，再写入新值。省略字段时由 systemd 继承主文件及其他片段。不同文件名的片段按 systemd 顺序读取。

系统 unit 写入 `/etc/systemd/system/`，用户 unit 使用在线管理器的配置目录，离线时沿用缺省目录 `~/.config/systemd/user/`。片段写入 `<unit>.d/<片段名>.conf`。发起端渲染文件内容，目标端按最终路径把整份内容作为普通文件合并。`.service` 的 `60-dotm-environment.conf` 保留给 `systemd.env`，使用此名称的 DSL 片段在预检阶段报错。文件和片段的撤回复用受管文件的删除确认。配置变化由对应管理器合并重载，已运行的进程可通过显式动作重启。`.service` 与 `.service` drop-in 继续要求清单 v2 的 `systemd_service` 能力；`systemd.timer`、`systemd.mount`、`systemd.automount` 及非 `.service` drop-in 要求 `systemd_unit_file` 能力。

<a id="service-users"></a>

### 服务运行身份

`dynamic_user true` 让 systemd 在服务启动时分配临时用户与组，服务停止后释放。可以配合 `user` 指定名称。systemd 在指定名称已有静态身份时复用该身份。`dynamic_user false` 写入 `DynamicUser=no`，可在 drop-in 中覆盖上游设置。动态用户使用现有 `systemd_service` 包能力。[systemd.exec](https://www.freedesktop.org/software/systemd/man/latest/systemd.exec.html)

`sysuser "worker"` 声明显式创建或复用静态系统账号及同名主组。名称由 1 到 31 个 ASCII 字母、数字、下划线或连字符组成，以字母或下划线开头，且排除 `root`、`nobody`。同一个服务块内，`sysuser` 与 `user`、`group`、`dynamic_user` 互斥，`service({...})` 中对应的原始指令也参与重复校验。主机上多个服务可共用同一个 `sysuser`。同名 `account` 声明构成冲突。对同一账号，`login_shell` 的配置或撤回若会指定 `/usr/bin/nologin` 及其等价路径之外的 shell，也构成冲突。`login_shell(nil)` 可以解除管理。

每个 `sysuser` 对应 `/etc/sysusers.d/dotm-<名称>.conf`，归属为 `root:root`，权限为 `0644`。该路径由 `sysuser` 专用，同轮其他资源声明写入此路径会报冲突。片段内容为 `u! <名称> - - / /usr/bin/nologin`，新建账号锁定登录，自动分配 UID 和 GID，家目录字段为 `/`。目标端核对同名账号和组在 NSS 中对应唯一的本地条目，UID 和 GID 均在 `1..999`，shell 为 `/usr/bin/nologin`（接受其等价路径），主组为同名组。账号缺失但同名组已存在时，首次声明报告冲突。若 dotm 已登记对应片段且片段内容匹配，重试时可复用符合条件的同名本地系统组，前提是组无显式成员，也没有其他账号以其为主组。其他同名身份报告冲突。[sysusers.d](https://man.archlinux.org/man/sysusers.d.5.en)

`plan` 在文件变更中列出片段，在账号明细中报告用户和组的创建计划。JSON 账号条目的 `create` 和 `sysuser.group_create` 分别表示待创建用户和待创建同名组。`apply` 在主机锁内安装软件包后，复核身份、写入受管片段，仅用受管规则调用 `systemd-sysusers` 创建缺少的身份。目标端回读用户和组并重新解析依赖资源，再处理依赖这些身份的文件和服务。创建失败时保留已写入的片段。重试按实机状态继续，账号仍缺失且通过上述身份核对时，即使片段内容相同也会执行创建。离线安装时在目标根内完成创建，已启用的服务由首次启动加载。

最后一条 `sysuser` 声明撤回时，片段进入普通文件的删除确认流程。账号、主组及数据保留。[删除候选与交互](target.md#withdrawal) · [配置包能力](bundle.md#bundle)

### 挂载单元与 tmpfiles 声明

```ruby
systemd.mount "/mnt/my-data", enabled: true do
  description "数据卷挂载"
  what "/dev/disk/by-label/data"
  type "ext4"
  options ["noatime", "nofail"]
  directory_mode 0o755
  timeout_sec "30s"
  wanted_by "local-fs.target"
end

systemd.automount "/mnt/my-backup", enabled: true do
  directory_mode 0o755
  timeout_idle_sec "5m"
  wanted_by "local-fs.target"
end

systemd.tmpfiles "my-app.conf", scope: :system do
  entry "d", "/run/my-app", mode: 0o755, owner: "alice", group: "alice"
  entry "f", "/run/my-app/ready", mode: "0644", owner: "alice", group: "alice", argument: "ok"
end
```

* **`systemd.mount` 与 `systemd.automount`**：第一个参数为规范的绝对挂载路径（不含 `.`、`..`、连续 `/` 或非根尾随 `/`）。发起端按 `systemd-escape --path` 规则自动推导 `<escaped>.mount` / `<escaped>.automount` 文件名并写入 `Where=`，调用返回该 unit 名字符串。两者默认且仅允许 `scope: :system`（即使主机设置了 `default_user`，直接写在显式 `for_user` 块内且未显式指定 `scope: :system` 时输出 `warning:` 提示并采用 `:system`，显式传 `:user` 报错）。`systemd.mount` 必须声明 `what`，支持 `type`、`options`（字符串或数组）、`directory_mode`、`timeout_sec`、`description`、`after`/`wants`/`requires`、`wanted_by` 及 `unit`/`mount`/`install` 逃生舱；`systemd.automount` 支持 `directory_mode`、`timeout_idle_sec`、`description`、`after`/`wants`/`requires`、`wanted_by` 及 `unit`/`automount`/`install` 逃生舱。传入 `enabled: true / false` 等价展开为同作用域的 `systemd.enable` / `systemd.disable`（`apply` 后自动挂载/激活）。
* **`systemd.tmpfiles`**：第一个参数为合法的 `.conf` 文件名，沿用常规 `scope` 推断规则，块内至少调用一次 `entry(type, path, mode: "-", owner: "-", group: "-", age: "-", argument: nil)`。系统级写入 `/etc/tmpfiles.d/<name>`，用户级写入目标用户在线管理器的 `<XDG_CONFIG_HOME>/user-tmpfiles.d/<name>`（离线沿用 `~/.config/user-tmpfiles.d/<name>` 并经 `validate_config_home` 校验），按普通文件合并与撤回。当受管 tmpfiles 配置发生内容或类型变更（或 SQLite 存有待重试记录）时，目标端在写入文件后、启动 systemd 单元前按管理器合并执行 `systemd-tmpfiles --create -- <paths...>`（用户级加 `--user` 并降权设置账号与 XDG 环境），失败记录并支持重试；撤回删除 `.conf` 不触发 `--create`。配置包通过清单 v2 的 `systemd_tmpfiles` 能力声明该特性。

<a id="actions"></a>

### 变更动作与重试

```ruby
# features/nginx/feature.rb
file "/etc/nginx/nginx.conf", source: "nginx.conf"
file "/etc/nginx/conf.d/site.conf", source: "site.conf"

action "reload-nginx",
       scope: :system,
       watch: ["/etc/nginx/nginx.conf", "/etc/nginx/conf.d/site.conf"],
       command: ["systemctl", "reload", "nginx.service"]
```

动作可通过 `scope: :system` 或 `scope: :user` 显式指定作用域，省略时随当前声明的目标用户选择作用域。`watch:` 接受单个路径字符串或非空路径数组；系统动作使用绝对监听路径，用户动作还可使用 `~/`，由目标机账号库按真实家目录解析。命令为参数数组，是否经 shell 执行由数组的程序决定。

动作独立于提供文件的声明，按**最终目标路径**监听本轮应用造成的内容变化。主机覆盖 feature 的文件内容后，只要动作仍有效，监听关系就保留。在一次正常应用中，多个关联文件均处理成功后只执行一次动作；某个关联文件写入失败时先保留待执行记录。权限或属主变化不会触发内容动作。

动作执行上下文遵循以下约定：

* **运行身份与目录**：系统作用域动作以 `root` 身份在 `/` 下运行；用户作用域动作在对应目标用户的 UID/GID（含附加组）身份下于该用户真实家目录运行，并设置基本账号环境变量（`HOME`、`USER`、`LOGNAME`）及该账号已部署的受管环境变量。
* **超时与输出**：默认单次动作超时 120 秒（可通过 `timeout:` 覆盖），超时按动作失败处理。标准输出与标准错误均被捕获，失败时随诊断摘要返回发起端。

每个动作以**声明来源、目标用户（或系统作用域）、动作名**定位，并记录真正触发它的文件路径。同一作用域同名且定义相同可以合并；定义不同应指出冲突位置。声明来源以入口文件定位，行号用于诊断，编辑命令或移动同文件中的声明行不会丢失待重试记录。进入可能触发动作的写入前，应持久化必要的变更意图，防止文件已替换而重载记录丢失。恢复按实机设备、inode 与出生时间识别已发布的对象。仅修改可变文件属性不影响该判断。同一 inode 编号缺少可比出生时间时，仍声明并关注该路径的动作保留写入意图，报告恢复证据不足。

| 上次结果 | 下次 `plan` 与 `apply` |
|---|---|
| 动作明确失败 | 预览列出失败动作及触发路径。若当前仍关注其中任一路径，按当前声明的命令重试一次。修正命令后无需改动文件来触发重试。 |
| 动作已启动，结果未及写入 SQLite | 标记“上次执行结果未知”，列出触发路径。默认以当前声明重试一次；命令跨中断可能实际执行两次。 |
| 动作被移除，或不再关注任何触发路径 | 清除待重试记录。 |
| 文件已删除，重载失败 | 保留动作与触发路径，文件删除记为已完成。重试不要求原文件存在。 |

### 安装动作

`action` 接受 `on_install: :run` 或 `:skip`，默认 `:skip`。安装器完成静态资源写入与验证后，以声明的身份运行选中的动作。每个新安装标识会运行一次 `:run` 动作，保留家目录且监听文件内容相同时也会执行。同一安装标识重试时，已记录成功的动作返回 `already_succeeded`。失败或结果未知的动作可以重试，动作编写者须保证重复执行安全。被跳过的动作返回 `skipped_install`，携带声明来源，且不进入普通应用的待执行记录。

安装期动作和 `validate:` 命令收到 `DOTM_INSTALL_MODE=1`、`SYSTEMD_OFFLINE=1` 和 `DOTM_INSTALL_RUST_DIST_DIR=/var/lib/dotm/install-resources/rust`。安装期运行环境没有外部网络与 LiveCD 运行时套接字。正常 `apply` 继续按 `watch` 触发。安装报告用退出状态、动作名称、目标账户和声明来源定位失败，且省略子进程输出。

安装期用目标系统的 `systemctl --root=/` 写入和回读启用链接。用户级配置使用目标账号家目录下的 `.config`，linger 使用 logind 的磁盘标记。安装期求值 `refuse_if_active` 时，检查目标系统已启用或声明将启用的冲突服务。运行状态、即时启停、管理器重载和即时 `systemd-tmpfiles --create` 在安装期记为跳过。启用的单元在对应管理器启动后加载，tmpfiles 声明由启动流程处理。
