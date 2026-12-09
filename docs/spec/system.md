# 软件包、账号与 systemd

<a id="accounts"></a>

## 账号与 linger

`default_user` 指定用户级声明的默认账号，`for_user` 可以为其他用户分别启用 feature。`ensure_user` 显式声明创建缺少的用户；若账号已存在，则复用该账号并继续校正显式声明的属性（如 `linger`）。仅引用一个不存在的账号时给出提示，只有声明了创建意图才创建账号。`linger: true` 和 `linger: false` 分别开启和关闭该账号的 linger，省略时保留现状。

预览将尚未创建的账号及依赖该账号的资源列为待处理项。应用在主机锁内先创建账号，再用系统账号库返回的家目录、UID 和主 GID 重新比较依赖资源。新建用户文件默认使用该账号的 UID 和主 GID，已有文件未声明组时保留实机组。撤回账号声明保留账号和当前 linger 状态。

<a id="packages"></a>

## 软件包管理（pacman 与 paru / AUR）

软件安装与配置文件可分别声明。主机与所有 feature 的官方软件包（`packages`）和 AUR 软件包（`aur_packages`）分别按主机取并集；无论多少用户引用，每个缺失包只需补装一次。已安装的包跳过，撤回软件包声明后保留已安装的软件。

* **本地状态核对**：预检统一通过目标机 `pacman` 本地数据库核对包是否已满足，正确识别软件包组（package group，所有成员均已安装视为满足，缺少部分成员则只补装缺失成员）、虚拟提供项（`provides`）以及已安装的 AUR 外部包（foreign packages）。已满足项跳过，不构成提权或调用 `paru` 的理由。

  软件包组从目标机同步库展开，按本地库中的实际成员名核对。单包或虚拟提供项使用 pacman 的依赖核对。
* **官方仓库包（`packages`）**：仅执行 `pacman -S --needed --noconfirm <缺失官方包列表>`。**严禁执行 `pacman -Sy <包>`（避免部分升级）**，也不自动触发全系统升级。若因本地同步库索引陈旧导致镜像返回 404，或遇到包冲突，本次应用直接报错停止并提示先在目标机执行 `pacman -Syu`。
* **AUR 软件包（`aur_packages`）**：在官方仓库包补装完成后，针对仍缺失的 AUR 包通过 `paru` 安装：
  * **非 `root` 构建账号**：由于 `makepkg` / `paru` 严禁以 `root` 身份运行，目标端按以下优先级确定构建账号：`/etc/dotm/config.toml` 中的 `aur_user` → 主机声明的 `default_user` → 若目标端本身以非 `root` 启动则使用当前账号。若最终仍无法确定存在的非 `root` 账号，预检报错停止。
  * **构建与安装方式**：目标端在降权至上述构建账号（加载其家目录与基本环境）后调用 `paru -S --aur --needed --noconfirm --skipreview <缺失 AUR 包列表>`。paru 使用系统 pacman 和非交互 sudo，目标机的 sudo 策略判定实际命令及有效的缓存认证。应用不执行 `-Sy` 或全系统升级。预检报告缺少必要的 `paru` 命令、构建环境或已能确认缺失的非交互安装权限。归档路径或随命令参数而变的授权在安装时由 sudo 核对，预览报告这一状态。
  * **安全与预览**：`plan` 明确区分“官方仓库待安装”与“AUR（paru）待安装”及预计使用的 `aur_user`。同一包名同时出现在 `packages` 和 `aur_packages` 时在构建阶段报冲突。

<a id="systemd"></a>

## systemd 与文件变更动作

### 服务、定时器和用户管理器

```ruby
# features/backup-client/feature.rb 中的用户级声明
systemd_unit "backup.timer", scope: :user, enabled: true

# hosts/lab/host.rb 中为同一账号补充运行状态
for_user "backup" do
  systemd_unit "backup.timer", scope: :user, running: true
end
```

服务和定时器统一使用 `systemd_unit`。`scope: :system` 指向系统管理器，`scope: :user` 指向目标用户的管理器；省略 `scope` 时与 `env` 一致——存在目标用户时默认为 `:user`，无目标用户时默认为 `:system`。`enabled` 和 `running` 各自合并并应用；只有同一属性发生冲突时才比较优先级。所有声明均未设置的属性保持现状。从配置移除 unit 声明也不会因此自动禁用或停止它。配置包通过版本 2 清单中的 `systemd_unit` 能力声明目标端需要支持这些操作。

当本轮变更了以下任一路径时，自动标记对应管理器需要执行 `daemon-reload`：

* 系统管理器：`/etc/systemd/system/` 下由普通 `file`/`symlink` 写入的 unit 文件、由 `systemd_unit` 生成的 drop-in 文件，或被撤回删除的受管 unit 文件。
* 用户管理器：该目标用户实际配置目录（缺省 `~/.config/systemd/user/`）下的 unit 文件、drop-in 文件，或用户级 `environment.d` 配置文件变更。

处理声明的启用状态变更后，dotm 按受影响的 systemd 管理器分别合并 `daemon-reload`。同一轮中系统管理器只需处理一次，各用户管理器分别处理。重载成功后再核对 `running`。已运行的服务只有显式声明重启动作才会重启。管理器重载失败时，下次先重试，已经写好的 unit 无需重写。

新建用户的管理器可能尚未运行。只声明 `enabled` 时，能够离线设置并核实该属性即可完成。需要启动 unit 而该用户管理器不可用时，预览报告具体账号和 unit；在本轮仍无法完成时保留待处理项，成功版本不前移。离线启用使用目标账号及其实际配置目录更新并确认启用链接。用户管理器启动时会读入已经落盘的配置。账号是否启用 linger 只服从 `ensure_user` 中的显式声明。

### 服务文件与 drop-in 声明

```ruby
systemd_service "worker.service", scope: :system do
  description "后台任务处理器"
  exec_start ["/opt/worker/bin/worker", "--config", "/etc/worker.toml"]
  restart "on-failure"
  restart_sec "5s"
  wanted_by "multi-user.target"
end

systemd_dropin "nginx.service", "50-restart.conf", scope: :system do
  restart "on-failure"
end

systemd_unit "worker.service", scope: :system, enabled: true, running: true
```

两个入口沿用 `systemd_unit` 的作用域推断。完整定义必须声明 `exec_start`。drop-in 必须声明至少一个字段，且名称必须是单个以字母、数字、下划线或连字符开头的 `.conf` 文件名。各字段在同一个块中最多出现一次。

| Ruby 字段 | 写入位置 | 取值 |
| --- | --- | --- |
| `description` | `[Unit] Description=` | 单行文本 |
| `exec_start` | `[Service] ExecStart=` | 单条命令的字符串数组，首项为可执行文件的绝对路径 |
| `restart` | `[Service] Restart=` | `no`、`on-success`、`on-failure`、`on-abnormal`、`on-watchdog`、`on-abort` 或 `always` |
| `restart_sec` | `[Service] RestartSec=` | 非负数值字符串，可带 `us`、`ms`、`s`、`min`、`h`、`d` 或 `w` 单位。省略单位时按秒处理 |
| `wanted_by` | `[Install] WantedBy=` | 单个 `.target` 名称 |

命令参数按字面值传递，包括空参数、空格、美元符号和百分号。drop-in 中的 `exec_start` 先清除已有启动命令，再写入新命令。省略字段时由 systemd 继承主文件及其他片段。不同文件名的片段按 systemd 顺序读取。

系统服务写入 `/etc/systemd/system/`，用户服务使用在线管理器的配置目录，离线时沿用缺省目录 `~/.config/systemd/user/`。片段写入 `<unit>.d/<片段名>.conf`。发起端渲染文件内容，目标端按最终路径把整份内容作为普通文件合并。`60-dotm-environment.conf` 保留给 `systemd_unit environment:`，使用此名称的 DSL 片段在预检阶段报错。文件和片段的撤回复用受管文件的删除确认。配置变化由对应管理器合并重载，已运行的进程可通过显式动作重启。两个新入口都要求清单 v2 的 `systemd_service` 能力。

<a id="actions"></a>

### 变更动作与重试

```ruby
# features/nginx/feature.rb
file "/etc/nginx/nginx.conf", source: "nginx.conf"
file "/etc/nginx/conf.d/site.conf", source: "site.conf"

action "reload-nginx",
       watch: ["/etc/nginx/nginx.conf", "/etc/nginx/conf.d/site.conf"],
       command: ["systemctl", "reload", "nginx.service"]
```

动作随当前声明的目标用户选择作用域。系统动作使用绝对监听路径，用户动作还可使用 `~/`，由目标机账号库按真实家目录解析。命令为参数数组，是否经 shell 执行由数组的程序决定。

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
