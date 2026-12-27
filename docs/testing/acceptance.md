# 实施顺序与验收

新版顶层 DSL 与 Arch 后端的预期行为见[分域及集成验收矩阵](top-level-dsl.md)。实测证据按[任务依赖](https://github.com/xingjianxu/dotm/issues/525)分批登记。

<a id="first-milestone"></a>

## 首个里程碑：一份包在本机与远程完成应用

使用一个 feature 为测试用户生成 `~/.config/dotm-demo/config`。选用同一逻辑 host 和两个独立目标环境，先验证本机，再把同一份包传给 Arch 测试机。目标用户在两处可以使用不同的真实家目录。验收记录见 [#9](https://github.com/xingjianxu/dotm/issues/9)。

| 步骤 | 验收条件 |
|---|---|
| 1. 构建 | 当前工作区输入 Ruby 与 ERB 后产出 `.tar.zst`、工作区指纹、负向探测路径清单和整包摘要，并落入默认缓存目录。Ruby 中的 `puts` 进入日志，结构化声明独立读取。 |
| 2. 本机预览 | 对不存在的文件显示新增；已有同内容文件显示首次接管。完整预览返回 `0`；缺少必需权限时给出部分结果并返回 `3`。在干净客体中准备与系统 hostname 同名的入口，直接运行 `dotm plan` 列出该入口且不写绑定。再运行 `dotm config set host lab`，预览选用 `lab`。移除该入口后报告两条查找路径，不能改用仍存在的 hostname 同名配置。 |
| 3. 本机应用 | 在系统 hostname 为 `lab` 的干净测试环境中，直接运行 `dotm apply`，省去预设、手工构建和预览。自动生成包、显示本轮计划，并在预检通过后于锁内绑定 host，创建或接管文件。绑定后直接运行 `dotm plan` 和 `dotm apply`，从当前工作区选择 `lab` 入口并仅在本机执行。变更系统 hostname 后仍选用原绑定；尝试用 `config set host` 改为其他名字时返回 `4` 报冲突；运行 `config unset host` 清除预设后绑定仍有效。再次应用不重写相同文件；手工修改后可准确预览差异；单独修改权限只需校正属性。 |
| 4. 失败恢复 | 用两个文件，在替换第二个文件前注入写入故障。第一个文件及接管记录保留，第二个文件保留原内容，成功记录不前移。解除故障后只补做剩余操作。 |
| 5. 远程验收 | 同一份仍属当前工作区的包经两段式 SSH 标准输入流送达，目标机只安装 `dotm` 即可预览和应用。远端报告实际收到的摘要；包截断、摘要错误或 host 冲突不得修改配置。 |
| 6. 最新内容校验 | 先预览，再修改 ERB，或在原本不存在的候选路径新建冲突入口。`apply` 识别旧缓存过期并重新构建，目标机得到最新内容。工作区未变时复用原包。 |

另在发起端用 `File.read` 读取声明 API 之外的工作区文件生成内容。修改该文件后再次构建，确认 Ruby 重新求值并生成更新的内容。

**最小验收配置示例。** 两端的测试账号均存在，测试数据可只包含以下三个文件。目标端只有接收配置包的环境，不需要保存这些源码。

```ruby
# hosts/lab/host.rb
default_user "alice"
use_feature "demo", greeting: "hello"
```

```ruby
# features/demo/feature.rb
param :greeting, required: true
directory "~/.config/dotm-demo", mode: 0o700
file "~/.config/dotm-demo/config", content: template("config.erb"), mode: 0o600
```

```erb
host=<%= host_id %>
user=<%= target_user %>
greeting=<%= params[:greeting] %>
```

首次应用后，配置内容应当是三行 `host=lab`、`user=alice` 和 `greeting=hello`。修改发起端工作区中的问候语，即可检验旧预览的失效与重新构建。

### 复跑首个里程碑

按 [KVM 实验室规程](kvm.md#kvm)准备一个已有构建记录的 Arch 包。为本次运行新建一组双机覆盖盘，以及一台用于直接按 hostname 应用和原盘故障恢复的独立 VM-A。先将变量 `arch_package` 和 `product_commit` 设为此次构建的包路径和 Git 提交。

```bash
scripts/kvm/lab.sh up milestone-1
scripts/kvm/lab.sh up milestone-1-hostname --a-only
tests/e2e/milestone.sh milestone-1 milestone-1-hostname "$arch_package" "$product_commit"
```

入口会检查客体角色，在三台客体安装同一份 Arch 包，并将 [三文件 demo](../../tests/e2e/milestone/) 复制到两台 VM-A。双机中的 A 使用预设 `lab`，先在本机应用，再通过 SSH 向 B 发送同一摘要的配置包。独立 VM-A 以 hostname `lab` 执行首次应用，并通过限制 tmpfs 容量让第二个文件写入触发 `ENOSPC`。用例在同一覆盖盘解除故障后重试。

每次运行的命令、退出码、输入指纹、包摘要及目标状态写入 `/data/dotm/runs/<双机运行 ID>/milestone.*/`。客体和覆盖盘保留现场。复跑用新的两个运行 ID，或按 [实验室复位规程](kvm.md#实验室入口)复位本用例的两个运行后再执行。

<a id="environment-tests"></a>

## 环境变量的实施与验收顺序

| 交付步骤 | 通过条件 |
|---|---|
| 1. 声明、解析及显式执行 | 从简写主机入口启用嵌套 feature，构建并检查真实清单。以不同家目录的 Alice、Bob 验证同名覆盖、两个强制值冲突、空值、普通字面值，以及 `PATH` 的整表替换、`prepend`/`append` 叠加与 `first`/`last` 排序去重。运行 `dotm env exec` 启动探针，按字节核对普通变量、重组后的 `PATH`、argv、实际 UID 和退出状态。在无配置仓库的 VM-B 使用同一探针。 |
| 2. systemd 两级环境 | 使用真实的系统服务与两名用户的服务运行探针。Alice 得到用户覆盖及 `PATH` 前插/后插结果，Bob 得到系统默认值，专用键只出现在指定服务。覆盖 `linger` 已开、用户管理器当前离线、有自定义 XDG 目录的情况。重载前已运行的进程保留旧值，新进程得到新值；再执行一次 apply 不重写或重复重载。 |
| 3. 新登录会话（Arch 白名单 PAM） | 在 KVM 验证仅存在 `/usr/lib/pam.d/` 厂商只读文件时正确复制到 `/etc/pam.d/` 后接入标记块。新建 TTY 登录、SSH 交互登录及 `ssh lab printenv EDITOR` 的单命令会话，分别以 Bash、Zsh、Fish 作为账号 shell；使用真实显示管理器登录一次，从桌面菜单启动探针。明确区分 PAM 会话阶段值与 Arch `/etc/login.defs`、`/etc/profile` 改写 `PATH` 后的登录 shell 最终值。使用 `scripts/kvm/lab.sh up <run-id> --desktop b` 和 `tests/e2e/pam.sh /data/dotm/runs/<run-id>` 复验；独立客体需先安装本轮同一原生包。对非白名单服务、非标准自定义 PAM 栈、关闭 `UsePAM` 设置反例，验证报错并输出手工接入指引且不改动原文件。 |
| 4. 撤回和中断恢复 | 分别撤回用户覆盖、最后一个系统键、单个 PAM 服务及 unit 的最后一个专用键。模拟值文件写后、接入登录入口前和重载前中断；复跑只补缺项。检查 `.bak`、手改 PAM 标记冲突、无关配置保留、用户选择保留空文件及错误 unit 的诊断。只读预览检查同包新增的 PAM 引用、无法确认的 PAM 栈及本地同名配置对厂商配置的覆盖。 |

探针直接读取目标进程的环境和参数，用测试变量产生 JSON，只记录指定键。仓库保存探针、KVM 生成脚本和期望值。复用[KVM 测试环境](kvm.md#kvm)两台 Arch 虚拟机，桌面测试在带显示管理器的单独覆盖盘运行；镜像、实测记录和故障现场存入 `/data/dotm/runs/<run-id>/`。运行结果按入口、账号、shell、变量名分别判定，文件成功生成不能代替端到端结果。

<a id="v1-tests"></a>

## 第一版其余能力的集成验收

在新建的 Arch 双机组运行 [`tests/e2e/packages.sh /data/dotm/runs/<run-id> <本轮 Arch 包>`](../../tests/e2e/packages.sh) 单独复跑软件包补装。在 A 安装与 Arch 快照匹配的 `paru`，确认 A 有 `base-devel`，A、B 均有 `sqlite`。脚本使用实际 pacman 本地库、快照同步库和 AUR 的 `hello`，并在本机镜像替身返回 404 时核对失败和 SQLite 记录。向本轮接收端发送摘要正确、清单版本超出支持范围的配置包，核对退出码 4 以及目标状态未变化。运行在 `/data/dotm/runs/<run-id>/package-acceptance/` 保存包摘要、命令退出码、软件包日志和 B 的纯目标端核验。

| 场景 | 通过条件 |
|---|---|
| dotm 本地设置 | 两份 TOML 都不存在时验证默认行为。以两个账号验证共用一个 host、各自使用自己的 repo 和 jobs。验证仓库内优先选当前工作区、仓库外按 repo 查找、jobs 为 1 时串行。删除 host 预设后绑定仍有效，手工改成异名时本地和 SSH 的预览与应用均报错。 |
| `dotm` 组与本机特权服务 | 用 `dotm` 组成员通过本机和 SSH 预览、应用和回收受保护系统资源，核对发起账号构建、目标机 socket 与包摘要。关闭 socket 时核对可用当前权限完成的操作。非组成员可只读预览其有权读取的资源，无法读取受保护资源时预览不完整。权限不足的应用在写入前停止。 |
| 提权防符号链接安全 | 在目标用户目录下预置指向 `/etc/` 敏感路径的恶意符号链接作为父目录或目标路径，以 `root` 身份执行文件写入、目录创建及原位备份，验证 dotm 拒绝跟随越界且不修改或 `chown` 外部系统文件。 |
| 多机与同机并发 | 两台目标机可并行；同一目标的本机与远程应用通过 `/run/dotm/apply.lock` 串行。交互批量删除验证先并行预检、再串行采集确认、最后并行应用。某台冲突、权限不足或 Ruby 异常不妨碍其他主机更新。 |
| 入口发现与迁移 | 对两种主机入口和两种 feature 入口交叉验收。验证同名双入口报错并列出两条路径，单文件与仅含配套资源的同名目录可以共存。迁移入口后检查逻辑名称、最终资源、模板及入口内的导入声明。 |
| Module 组合 | 在本地模板派生的 Arch A/B 安装同一构建，运行 `tests/e2e/module.sh <运行目录> <旧版 Arch 包>`。多入口引用同一 module，验证逐项传参、逐键合并、host 裁决、同级资源冲突预检、模块导入、模板缓存失效及重复应用。核对旧目标端拒绝需要新能力的包。 |
| 文件原件恢复 | 在本地模板派生的 Arch A/B 安装同一构建，运行 [restore-originals.sh](../../tests/e2e/restore-originals.sh)。核对内容相同接管、后续改写、非交互延期、交互恢复权限及符号链接、保留并归档、再次预览无候选。使用目标端测试注入存储及操作记录故障。 |
| 账号登录 shell | 在本地模板派生的 Arch A/B 安装同一构建，运行 [login-shell.sh](../../tests/e2e/login-shell.sh)。核对 `account` 创建缺少的账号，`for_user` 保持引用语义，并验证 `plan` 的新旧路径、实际登录、坏配置阻止切换、重复应用、撤回恢复、手工改动保留，以及显式 `nil` 解除管理后的实机结果。 |
| 默认账号及免密 sudo | 在本地模板派生的 Arch A/B 安装同一构建。核对 `default_user`、`account` 和 `system/users` 走同一个账号创建入口，使用 `sudo -n` 验证逐账号授权、显式关闭、默认用户切换、幂等和自动撤回，并验证专用文件冲突与校验失败时保存当前配置。离线安装在目标根内生成账号与规则，首次启动后核对实际权限。 |
| 功能组合与属性合并 | 相同 feature 在不同参数或账号下独立展开；仅当前调用路径的循环报错。同一路径选择最终类型后分别合并内容和属性。验证主机覆盖内容但继承 feature 的执行位；无目标用户时声明 `~` 路径构建期报错。 |
| 强制值与排序 | 两个相同 `force` 值合并；不同属性可分别强制；同属性或类型的不同强制值在修改前报错。`PATH` 的 `prepend`/`append` 配合 `first`/`last` 保持同组相对顺序并去重。 |
| pacman、paru（AUR）、账号、systemd | 验证官方包只补装缺少项、不触发 `-Sy` 和全系统升级，正确识别 package group 与 `provides`，索引过期或包冲突时报错提示执行 `pacman -Syu`。验证 `aur_packages` 降权至 `aur_user` 调用 `paru` 补装缺失 AUR 包、已安装外部包跳过、缺少 `paru` 或无有效非 `root` 构建账号时预检报错，且与 `packages` 重名时构建报错。只创建显式声明的用户，复用已有用户时仍校正 `linger`。独立核实 `systemd.enable`/`systemd.disable` 省略 `scope` 的推断、离线用户平滑启用、unit/drop-in 路径变更触发按管理器合并 `daemon-reload` 及运行状态。 |
| Ruby 服务、定时器与通用 drop-in | 用 [systemd-dsl.sh](../../tests/e2e/systemd-dsl.sh) 与 [systemd-unit-dsl.sh](../../tests/e2e/systemd-unit-dsl.sh) 在双 Arch 目标核对系统与用户服务/定时器启用、实际 XDG 路径、进程参数、section 逃生舱、`systemd.env`、`systemd.enable`/`systemd.disable`、多类型 drop-in 覆盖、确认删除一个片段、离线用户启用、重复应用和预检冲突。用历史包验证旧目标在任何写入前拒绝新能力。 |
| 系统服务运行身份 | 从本地模板派生 Arch A/B，安装同一构建，在宿主机运行 [systemd-service-users.sh](../../tests/e2e/systemd-service-users.sh)，传入运行目录和旧版 Arch 包。核对本机与 SSH 的预览、动态用户实际进程身份和 drop-in 覆盖、静态账号与同名组、首次部署文件归属、重启、共享账号撤回、重复应用、中断恢复、冲突拒绝与旧端拒绝 `systemd_sysusers`。离线安装另核对目标根内已创建身份及首次启动后的实际进程。 |
| 递归目录排除 | 用 [recursive-directory.sh](../../tests/e2e/recursive-directory.sh) 在 Arch A 提权导入，验证 CLI 与 Ruby 排除、子目录作用域、已有配套副本保留、跳过 FIFO 和未收录项缓存复用；在 A/B 的 `plan`、`apply` 中核对撤回候选、独立文件声明和目标实际内容。 |
| Ruby 挂载单元与 tmpfiles | 用 [systemd-mount-tmpfiles.sh](../../tests/e2e/systemd-mount-tmpfiles.sh) 在双 Arch 目标核对带连字符路径的 `systemd.mount`/`systemd.automount` 转义命名、`apply` 自动挂载与按需触发、系统与用户（含自定义 XDG 目录）`systemd.tmpfiles` 在启动服务前自动执行 `systemd-tmpfiles --create`、重复应用幂等、撤回删除及旧包拒绝 `systemd_tmpfiles` 能力。 |
| 普通导入 | 通过 `dotm import <本机路径> <目标.rb>` 导入四种标准入口、新建的拆分文件及两个 feature 共用的声明。导入本机文件 `lab:config` 后核对配套文件的字节，导入缺失的 `lab:/etc/example.conf` 应报告本机路径错误。两次均核对 SSH 调用次数为零。检查源路径、模式、相对链接和目录层级，重复导入只更新静态源文件。核对 ERB 和生成内容的跳过报告，验证条件歧义与同名冲突给出位置且保留声明和源文件，使用 `--as` 重试。 |
| 本机与 SSH 反向同步 | 在本地模板派生的 Arch A/B 安装同一构建，从带 `jq` 的宿主机运行 [reverse-sync.sh](../../tests/e2e/reverse-sync.sh) 并传入本轮运行目录。A 持有测试仓库，B 不安装 Git。从 A 分别对本机和 SSH 目标运行 `dotm apply`、`dotm sync diff` 和 `dotm sync pull`，核对实际输出和退出码，覆盖未变、仅工作区变更、仅目标变更、同改一致、冲突和未知基线。核对覆盖手工改动的警告、按路径选择、预演、实机状态摘要及 `git diff`。验收记录见 [#254](https://github.com/xingjianxu/dotm/issues/254)。 |
| 反向同步来源和授权 | 在同一用例核对此前接管的静态源、递归目录中的二进制修改、新增执行文件、排除与删除确认。共用来源写入前报告受影响的主机，确认后在另一台主机 `plan` 看到待部署。核对 ERB 和 Ruby 字面量的来源诊断，确认 `dev/git` 唯一映射可回写并通过 `build` 和 `plan`，歧义时保留声明。使用临时密钥和合成数据核对敏感正文隐藏，显式授权后仅修改整份文件对应的密文，通过 `secret decrypt` 回读原始字节。 |
| 整目录导入和 Git 克隆 | 在 Arch A 导入本机目录，提交并全新克隆后，在 A 本机和 SSH 目标 B 预览、应用同一份配置。核对普通文件、链接、空目录、Ruby 权限例外和覆写顺序。空 `.keep` 仅保留目录，配套目录旁没有旧 JSON。来源权限漂移及缺项有报告，旧格式与冲突在写入前停止。 |
| 敏感导入 | 在 Arch A 上以无权访问 socket 的账号执行 `import --secret` 导入受保护文件，核对权限错误及工作区内容。以 `dotm` 组成员执行同一命令，核对本机特权服务加密整份文件，发起账号将声明写入指定的 Ruby 文件（含拆分文件）。核对密文路径、声明的相对路径和文件属主，在 SSH 目标 B 核对部署结果，并检查路径冲突。 |
| 导入命令、构建与补全 | 核对帮助中的本机来源说明。用 Fish 补全本机带冒号的文件和目录、第二个参数的 Ruby 目标以及 `--user` 的本机账号。检验额外的 `imports.rb` 不会自动求值或影响缓存；显式执行拆分文件后，编辑它或引用的配套源应在下次构建生效。 |
| 敏感项路径与换钥 | 从隔离工作区根目录、子目录和外部用 `secret encrypt`、`secret edit` 写入密文。核对相对路径、绝对路径与公钥选择，并验证换钥只包含工作区内条目。核对 Ruby 与 ERB 的相对路径、`@/` 和同名文件，验证未引用项不入包、密文更新使缓存失效，Ruby 引用拒绝符号链接和工作区外路径。错误口令及中断换钥后仓库可恢复。对 `secret(...)` 调用字符串方法构建期报错。远程预览、冲突及失败结果均隐藏敏感正文。 |
| 密文路径参数来源 | 用 Ruby 3.4.x 离线构建，核对 PPPoE 账号和密码引用主机入口旁不同的密文。验证经 feature、module、拆分文件、默认值、模块输出、数组、映射及 ERB 转发时保持来源。核对同路径别名合并或去重、同名不同文件不混用、歧义时报错和普通字符串参数行为。通过安装脚本生成核对 NetworkManager Wi-Fi 口令指向与配置包相同的密文。 |
| 敏感项编辑 | 在隔离工作区通过 `secret edit` 从空白创建、修改及清空已有条目。用 `secret decrypt` 核对明文，并比较无变化退出前后的密文字节。验证空白退出、编辑器失败或中断时保留原状态并清理临时副本。通过真实终端核对编辑器挂起与恢复。 |
| 首次覆盖与原位备份 | 预置未受管的 `app.conf`，分别验证备份名为 `.bak`、已占用时顺延为 `.bak.1`、前两者均占用时使用 `.bak.2`。核对原内容及既有备份；单独预览不写盘，后续常规应用不增加备份。备份失败保留原件；敏感文件使用随包公钥在目标端加密备份，解密后与原始字节相同。 |
| 工作区密钥管理与独立解密 | 在 Arch A 的测试仓库验证 `key init/public/import/export/rotate` 的公钥、口令和权限规则。用显式私钥路径和默认系统路径核对密钥选择，验证旧加密私钥可经显式路径迁移。在无配置仓库的 Arch B 使用 `secret decrypt` 解密普通 `.age` 密文与编号加密备份。用显式的旧加密导出复核历史备份可离线恢复。 |
| 仓库与目标机单一私钥 | 在本地模板派生的 Arch A/B 客体安装同一构建，运行 `tests/e2e/age-identity.sh <运行目录>`。在 A 通过终端初始化仓库密钥和导出加密副本，在 B 核对唯一部署私钥的路径、属主权限、错误私钥、多私钥和无私钥的普通资源场景。对同一包执行远程预览与应用并恢复加密备份，核对结果和状态记录隐藏明文。 |
| 删除与动作重试 | 三种删除选择分别验证（含远程两段式 stdin 帧传递确认及锁内指纹复核）。确认后文件变化时跳过；非交互待决定也可记录本轮成功；目录始终保留。验证用户作用域 `action` 降权到目标用户执行、超时控制与 stderr 捕获。删除后重载失败仅重试动作，执行结果未知时显示状态并按当前声明处理。 |

### 跨卡验收

按 [KVM 双机验收顺序](kvm.md#two-vms)分配覆盖盘。取得同一构建的实测证据后，在验收卡回写版本、运行记录、结果与完成日期。

| 验收场景 | 关联任务 |
| --- | --- |
| 首个里程碑六步、同一份包在两个真实家目录应用 | [#9](https://github.com/xingjianxu/dotm/issues/9) |
| 两种入口迁移、配置来源、绑定与缓存最新性 | [#2](https://github.com/xingjianxu/dotm/issues/2)、[#3](https://github.com/xingjianxu/dotm/issues/3)、[#4](https://github.com/xingjianxu/dotm/issues/4)、[#9](https://github.com/xingjianxu/dotm/issues/9) |
| 功能组合、属性合并、强制值与列表排序 | [#2](https://github.com/xingjianxu/dotm/issues/2)、[#5](https://github.com/xingjianxu/dotm/issues/5)、[#21](https://github.com/xingjianxu/dotm/issues/21) |
| 组权限与按需提权、安全写入、故障与恢复 | [#6](https://github.com/xingjianxu/dotm/issues/6)、[#7](https://github.com/xingjianxu/dotm/issues/7)、[#10](https://github.com/xingjianxu/dotm/issues/10) |
| 多机绑定、同机锁、两段式传输与交互删除 | [#8](https://github.com/xingjianxu/dotm/issues/8)、[#11](https://github.com/xingjianxu/dotm/issues/11)、[#12](https://github.com/xingjianxu/dotm/issues/12) |
| pacman、paru、账号、linger、系统与用户服务 | [#14](https://github.com/xingjianxu/dotm/issues/14)、[#15](https://github.com/xingjianxu/dotm/issues/15)、[#16](https://github.com/xingjianxu/dotm/issues/16) |
| 导入普通与敏感文件、递归目录、Ruby 声明及源冲突 | [#13](https://github.com/xingjianxu/dotm/issues/13)、[#20](https://github.com/xingjianxu/dotm/issues/20)、[#57](https://github.com/xingjianxu/dotm/issues/57)、[#59](https://github.com/xingjianxu/dotm/issues/59)、[#73](https://github.com/xingjianxu/dotm/issues/73) |
| 密钥与授权、纯目标机解密、首次覆盖及加密备份 | [#10](https://github.com/xingjianxu/dotm/issues/10)、[#18](https://github.com/xingjianxu/dotm/issues/18)、[#19](https://github.com/xingjianxu/dotm/issues/19)、[#20](https://github.com/xingjianxu/dotm/issues/20) |
| 删除决定、确认后变化、动作失败或未知结果的重试 | [#11](https://github.com/xingjianxu/dotm/issues/11)、[#12](https://github.com/xingjianxu/dotm/issues/12)、[#17](https://github.com/xingjianxu/dotm/issues/17) |
| 环境四步：显式执行、systemd、PAM、撤回与恢复 | [#21](https://github.com/xingjianxu/dotm/issues/21)、[#22](https://github.com/xingjianxu/dotm/issues/22)、[#23](https://github.com/xingjianxu/dotm/issues/23)、[#24](https://github.com/xingjianxu/dotm/issues/24) |
| 同一构建的整版回归与结果归档 | [#25](https://github.com/xingjianxu/dotm/issues/25) |

### 复跑第一版双机集成验收

整版验收记录见 [#25](https://github.com/xingjianxu/dotm/issues/25)。

从待验收的产品提交在锁定日期的 Arch VM-A 上构建一个原生安装包，并记录完整提交、源码归档、安装包和包内 `/usr/bin/dotm` 的 SHA-256。准备与 Arch 快照 libalpm 匹配的 `paru` release 归档。按 [KVM 实验室规程](kvm.md#kvm)准备宿主工具和可写的 `/data/dotm`。使用尚未分配的实验网段，`DOTM_V1_NETWORK_PREFIX` 选择这些独立 `/24` 的前两个八位组。

```bash
DOTM_V1_NETWORK_PREFIX=10.215 tests/e2e/v1.sh v1-run \
    "$arch_package" "$product_commit" "$paru_archive"
```

入口用同一安装包执行首个里程碑、环境四步及其余场景，并按场景启动专用覆盖盘。每个场景使用独立运行 ID，故障与复跑发生在同一覆盖盘。PAM 场景使用带私有 VNC 的 VM-B 和真实 LightDM/Xfce 桌面。所有运行继续保留。需要单独复测时，在命令末尾列出案例名称，并使用新的运行前缀及未分配网段。前缀最长为九个字符。

| 案例参数 | 对应验收 |
| --- | --- |
| `milestone` | 六步、真实 `ENOSPC` 恢复、双机同摘要、声明外 `File.read` 的重新求值 |
| `environment`、`systemd-env`、`pam`、`environment-withdrawal` | 环境四步，分别观察实际进程、真实服务与登录，以及中断后的原盘恢复 |
| `config`、`socket`、`ssh`、`batch` | 本机设置、入口迁移、声明合并、备份及路径保护、提权与传输、多机部分失败和逐机恢复 |
| `packages`、`accounts`、`systemd` | 实际 pacman/paru、系统账号及系统和用户服务 |
| `import`、`keys`、`sensitive` | 普通导入、目标端密钥和独立解密、敏感项校验与故障恢复 |
| `withdrawal`、`actions` | 撤回决定、按实际变更触发动作及重试 |

每个案例在 `/data/dotm/runs/<run-prefix>-v1/` 保存产品树、包摘要、退出码、前后 Git 状态、双机 ELF 指纹和 SQLite 摘要，详细命令与证据保存在对应实验室运行目录。分发后核对每台机器实际运行的 ELF；B 在验收前后都检查无 Git、测试配置仓库或宿主工作树挂载。加密测试只使用合成凭据，详细输出由脚本核对不包含测试秘密。

**贯穿验收的三个问题**：本轮实际使用的是当前工作区生成的哪份包？目标机已成功处理了哪些资源？下一次应用需要补做哪些操作？预览、应用结果和 SQLite 记录应能分别回答，并对敏感内容遵循同一套显示规则。


## 内置 module 与 feature

按 [KVM 测试环境](kvm.md#local-vm-templates) 从现有模板启动两台客体。在 VM-A 将待验收源码复制到临时目录，从 `packaging/arch` 运行 `makepkg` 生成发行候选包。先在 A 安装上一版本包并从工作区构包，再用 `pacman -U` 升级发行候选包。保持同一工作区和缓存再次构包，核对缓存重新生成和已安装资源归属。在干净的 B 上用同一发行候选包完成首次安装的发布冒烟。

随后在构建副本执行 `cp -a tests/e2e/builtin/{modules,features} builtin/`，重新打包，在 A、B 安装同一份含夹具的测试包，并创建名为 `other` 的普通目标用户。夹具仅加入这份测试包。再从宿主机运行 `tests/e2e/builtin.sh /data/dotm/runs/<run-id>`。脚本核对 pacman 文件清单及二进制摘要，用安装后的发起端构包，并在两台客体预览、应用和再次预览。B 在验收期间暂移 `/usr/share/dotm`，用于验证配置包与生成的磁盘和 LiveCD 脚本可以独立运行。

随后核对显式工作区封装、来源隔离、诊断与导入。脚本使用同一二进制，修改 A 上未用定义、已用依赖的素材和 Ruby 求值器，分别核对缓存命中和失效。移去磁盘与 LiveCD 生成所需的素材时，核对报错路径和输出未发布。结束时恢复两端资料并回读包文件状态，归档命令、状态、清单和摘要。

## Fish 内置模块

从本地 Arch A/B 基线创建覆盖盘，在 A 构建本次原生包并安装到 A、B。运行 `tests/e2e/fish-module.sh /data/dotm/runs/<run-id>`，在两个目标应用同摘要配置包。脚本用新启动的交互与非交互 Fish 进程验证环境、PATH、别名和缩写，调用函数并使用 `complete -C` 检查实际候选。另行核对语法错误时的原件与备份、重复应用、逐项撤回及备份恢复。在运行目录的 `fish-module.*/` 中查阅实测输出和各步退出状态。[本地 VM 模板](kvm.md#local-vm-templates) · [Fish 验收脚本](../../tests/e2e/fish-module.sh)

## NetworkManager 内置模块

从本地角色模板启动一组新的 Arch A/B 覆盖盘，在 A 构建原生包并将同一包安装到 A、B。B 初始由 systemd-networkd 管理网络，须支持 `mac80211_hwsim`。运行 [networkmanager-module.sh](../../tests/e2e/networkmanager-module.sh)，传入 `/data/dotm/runs/<run-id>`。脚本为测试安装 dnsmasq、iw 和 hostapd，使用隔离网络及虚拟无线接入点。验收连接文件、冲突服务阻断、静态双栈与自动地址、Bond 主备切换、VLAN、网桥、无线认证、激活与重试、幂等、隐藏备份、坏配置保护和撤回恢复。证据在运行目录的 `networkmanager-module.*/`。LACP 协商需要另一个配置了链路聚合的对端。

## PPPoE DHCPv6-PD 与 LAN 路由通告

从本地角色模板启动新的 Arch VM-A，安装待测的原生 dotm 包以及 `ppp`、`rp-pppoe`、`dhcpcd`、`dnsmasq`、`nftables`、`iproute2`、`age` 和 Python。运行 [pppoe-pd-module.sh](../../tests/e2e/pppoe-pd-module.sh)，传入 `/data/dotm/runs/<run-id>`。上游 PPPoE 接入、DHCPv6 服务与 LAN 客户端都在客体的独立网络命名空间内运行。

测试从实际 dotm 应用入口覆盖默认关闭、启用时已在线的拨号、仅申请 IA_PD、无可用前缀、/60 派生 /64、单个 /64、续租、重复应用、换号、到期、断线重连与保留撤回文件时关闭 PD。核对网关地址及路由、LAN 客户端的 SLAAC 地址和默认路由、旧前缀的 RA，以及 IPv6 转发白名单的目标、协议和端口。日志与退出状态保存在运行目录的 `pppoe-pd-module.*/`。

## nftables 内置模块

从本地角色模板启动一组新的 Arch A/B 覆盖盘，按 [KVM 环境规程](kvm.md#local-vm-templates)在 A 构建原生包，并将同一包安装到 A、B。用 [nftables-module.sh](../../tests/e2e/nftables-module.sh) 传入 `/data/dotm/runs/<run-id>`。A 经 SSH 在 B 预览和应用，并重连管理入口。B 使用独立网络命名空间核对双栈入站、仅指定接口的 IPv4 转发、限定源或目标的源地址转换、入站端口转发、默认转发边界、重载、幂等、重启、撤回和备份恢复。脚本在对端核对转换后的源地址，保留未受管规则的对照，并检查非法配置无法替换文件。证据保存在运行目录的 `nftables-module.*/`。

## dae 内置模块

从本地 Arch A/B 模板派生覆盖盘，在 A 构建 dotm 原生包，并安装同一版本到两台客体。A 使用 Ruby 3.4.x，B 从已同步的 Arch 官方仓库满足 `dae` 和 `python` 包依赖。使用合成节点与隔离网络，从宿主机运行 `tests/e2e/dae-module.sh /data/dotm/runs/<run-id>`。[本地 VM 模板](kvm.md#local-vm-templates) · [dae 验收脚本](../../tests/e2e/dae-module.sh)

从 A 构包并通过 SSH 在 B 预览和应用。核对官方包首次部署及加密备份预览、配置与权限、开机启用与运行状态、受控扩展、内容变更后重启、幂等、直连与代理路径及管理连接。解密后的坏输入应在替换前拒绝，保留原文件，没有新备份或凭据诊断。另核对安装时跳过重启动作、撤回服务与 drop-in、从加密备份恢复原件。

用 `direct:`、`proxy:` 和 `routing_rules:` 混合声明分流，核对生成顺序、`dae validate` 和服务状态。通过合成 GeoIP 数据和可观测的两个出口核对 IP 分流，通过受控 DNS 响应验证 GeoSite。加入重叠的显式域名、GeoSite、GeoIP 和原生规则，核对首次命中。分别应用内置数据、关闭 Geo 更新、切换工作区数据及撤回最后一条 Geo 引用。核对定时器停用、受管资源撤回与管理连接可用性。用一个不存在的分类验证拒绝替换，检查原配置、既有备份和运行中的服务。保存命令、版本、包摘要、观测结果和未覆盖项至运行目录 `dae-module.*/`。

## OpenSSH 内置模块

从双机本地模板的新覆盖盘启动，按 [KVM 环境规程](kvm.md#local-vm-templates)在 Arch A 构建原生包并安装到 A、B。从宿主机运行 `tests/e2e/openssh-modules.sh /data/dotm/runs/<run-id>`。脚本在 A 构建和应用系统级 `network/ssh` 配置，通过 `default_user` 和工作区 age 项部署私钥。B 从同版本的 A 接收账号授权公钥与 `network/sshd` 服务配置，验收前后核对纯目标角色。

核对用户真实家目录、权限、敏感项清单和预览、首次备份及再次预览。测试公钥在初始端口登录，切换模式和端口后验证可信证书、非受信证书、裸公钥以及旧端口的实际连接结果。将错误配置写到测试机上，验证 `sshd -t` 阻止重载，修正后验证重试。脚本使用新生成的测试密钥和独立的管理连接。归档命令结果、客体日志与包摘要，再清理本轮覆盖盘。

## Samba 内置模块

从本地模板启动一组全新的 Arch A/B 覆盖盘，按 [KVM 环境规程](kvm.md#local-vm-templates)在 A 构建原生包并将同一包安装到两台客体。从宿主机运行 [smbd-module.sh](../../tests/e2e/smbd-module.sh)，传入 `/data/dotm/runs/<run-id>`。该入口用 A 构建、预览并通过 SSH 应用到 B，从 A 验证认证、访客和两种发现协议，并在 B 核对监听、校验失败原件保留、幂等、撤回和备份恢复。结果保存在该运行目录的 `smbd-module.*/` 下。

## system 内置模块

从本地模板执行 `scripts/kvm/lab.sh up <run-id> --desktop b`。在 A 构建 Arch 包，将同一包安装到 A/B 后，从宿主机运行 [system-module.sh](../../tests/e2e/system-module.sh)，传入 `/data/dotm/runs/<run-id>`。脚本核对主机名、时区、sysctl、locale、名称解析、B 的实际虚拟终端、内核模块跨重启加载、非法配置保护、同包重试、幂等以及撤回恢复。命令和证据保存在 `system-module.*/` 下。

## timesyncd 内置模块

从本地模板启动 Arch A/B，在 A 构建原生包并安装到两台客体。使用固定快照的 `chrony` 包准备授时夹具，在 B 的临时目录保留上一版 dotm 可执行文件。从宿主机运行 [timesyncd-module.sh](../../tests/e2e/timesyncd-module.sh)，传入 `/data/dotm/runs/<run-id>` 和 B 上旧版 dotm 的绝对路径。

脚本在隔离 LAN 上提供本地授时源，核对旧版拒收、预览与应用的活跃冲突，以及预检通过后实际启动前出现的冲突。另核对 systemd 拒绝需停止活动冲突单元的启动任务。两台客体应用同一摘要的包后，从实际服务检查 NTP 同步、参数生效、重复应用、停用、撤回与恢复。结果保存在运行目录的 `timesyncd-module.*/` 下。

### GitHub CLI 登录验收

从现有本地模板启动新的 Arch A/B 覆盖盘，在 A 构建 dotm 原生包并安装到两端。从宿主机运行 `tests/e2e/gh-module.sh /data/dotm/runs/<run-id>`。A 本机应用，并通过 SSH 向 B 应用同一摘要的配置包。脚本以目标用户运行原生 `gh auth token`，在本地比对合成令牌，检查安装、文件归属与权限、配置选项、脱敏、轮换、幂等及加密备份恢复。应用非法令牌应保留旧文件。逐项撤回及整模块撤回后检查保留的站点或删除候选。实测版本、包摘要和分步输出保存在运行目录。 [本地 VM 模板](kvm.md#local-vm-templates) · [验收脚本](../../tests/e2e/gh-module.sh)

## Xray 内置模块

两组分别从同一对本地 Arch A/B 模板派生新的覆盖盘。两组安装同一份候选 dotm 原生包。固定 Xray 归档及 AUR 来源，每组在两台客体安装同一归档。A 使用 Ruby 3.4.x 构建配置包，通过 SSH 在 B 应用服务端配置，并在本机应用客户端配置。B 从目标端入口接收配置包。[本地 VM 模板](kvm.md#local-vm-templates) · [验收脚本](../../tests/e2e/xray-module.sh)

| `XRAY_PACKAGE` | `XRAY_PACKAGE_VERSION` | `XRAY_PACKAGE_AUR_COMMIT` | 原生服务入口与属性 |
| --- | --- | --- | --- |
| `xray-bin` | `26.12.22-1` | `24e9abcd0031b81d263cd88df2749ec69c54229d` | `xray run -config /etc/xray/config.json`，继承原文件 `root:root 0644`。 |
| `xray` | `26.11.9-1` | `cc94037edd05180035f17f73b33f0ad0f1df3f3a` | `xray run -confdir /etc/xray/`，从服务身份推导 `root:xray 0640`。 |

从宿主机为两组分别执行下列命令，将变量设为该组的固定值、归档绝对路径及 SHA-256。安装前核对摘要和归档 `.PKGINFO` 的包名、版本。客体内核对 `pacman -Q`、`xray version`、二进制摘要及软件包自带 unit。

```bash
XRAY_PACKAGE="$xray_package" \
  XRAY_PACKAGE_VERSION="$xray_version" \
  XRAY_PACKAGE_AUR_COMMIT="$xray_aur_commit" \
  XRAY_PACKAGE_FILE="$xray_archive" \
  XRAY_PACKAGE_SHA256="$xray_sha256" \
  tests/e2e/xray-module.sh "/data/dotm/runs/$run_id"
```

- 比较两端各自的 `build` 和 `plan` 包摘要，核对敏感预览与只读行为。应用后检查平铺客户端出站、服务端入站、凭据注入和扩展配置，核对目标文件属性与首次接管备份。检查有效单元、实际进程参数和监听端口，并分别从 A 通过 SOCKS5、HTTP 请求 B 上的本轮探针。
- 注入错误路由配置，核对落盘前拒绝、诊断脱敏，以及原配置、备份、进程和代理流量持续可用。恢复声明后确认重复应用幂等。切换到仅 TPROXY 入站，检查平铺出站与 5200 的 TCP 和 UDP 监听，并确认原 SOCKS 和 HTTP 监听撤除。
- 另用独立源码包组验证已受管配置迁移。在同一固定 Xray 输入下，同时传入 `DOTM_BASELINE_PACKAGE_FILE`、`DOTM_BASELINE_PACKAGE_SHA256`、`DOTM_CANDIDATE_PACKAGE_FILE` 和 `DOTM_CANDIDATE_PACKAGE_SHA256`。基准 dotm 使用 #450 对应的已发布原生包，先部署并验证旧 `vnext` 配置和代理流量。升级 A/B 的 dotm 后用同一声明重新预览与应用，核对出站迁移、已有属性、备份和凭据、服务重启、流量及再次应用幂等。[#450 的交付记录](https://github.com/xingjianxu/dotm/issues/450)

提交、包摘要、各步退出状态及脱敏诊断保存在运行目录的 `xray-module.*/` 下。归档后按实验室规程清理本轮覆盖盘。[任务虚拟机清理](kvm.md#task-vm-cleanup)

## 离线磁盘脚本

从 [#199](https://github.com/xingjianxu/dotm/issues/199) 查执行记录和已覆盖的场景。使用本地 Arch 模板派生测试客体。用 Ruby 3.4.x 从发起端生成 Bash 文件，通过只读介质将同摘要脚本带入无 dotm、Ruby 和网络的目标机。磁盘写入限于额外挂载的可丢弃虚拟盘，验收前后核对其他盘未被修改。

- 运行生成命令验证独立和内联入口、预设必须的 ESP、自定义标签、分区和 Btrfs Snapper 源。对同一主机运行普通构建，确认磁盘块不被求值。运行 `fish -n completions/dotm.fish` 和 `tests/e2e/fish-completion.sh completions` 核对 CLI 补全。
- 通过实际 Bash 入口测试固定设备、现场映射、预览、取消及整盘重建。核对原布局、写入后的分区和标签、真实 UUID、源和快照子卷、父子挂载及卸载顺序。预检拒绝项验证首次写盘前数据未改变。
- 在安装根落盘匹配版本的基础系统后，从脚本运行 `setup --plan` 和 `setup`。核对签名安装、挂载表合并、配置索引、根与家目录独立快照、只手动和混合时间线策略、失败后仅重试设置。未知快照仓库和外部配置冲突应拒绝写入。开机后核对实际挂载、配置和定时器的作用。
- 对比运行版本、Arch 基线、包与脚本摘要，保存命令、退出状态、结果和未覆盖场景。使用结束后按[本地 VM 模板约定](kvm.md#local-vm-templates)归档并清理覆盖盘。

<a id="livecd-acceptance"></a>

## Arch LiveCD 安装联合验收

现行安装行为以安装规范为准，验收以本节为准。[安装规范](../spec/install.md)

以下文档链接固定到清理前的提交，供历史追溯。[LiveCD 设计稿](https://github.com/xingjianxu/dotm/blob/a93cb8f5f56815313867c8d897a5a838bdc85bec/docs/superpowers/specs/2026-12-13-arch-livecd-install-design.md) · [LiveCD 实施计划](https://github.com/xingjianxu/dotm/blob/a93cb8f5f56815313867c8d897a5a838bdc85bec/docs/superpowers/plans/2026-12-13-arch-livecd-install.md)

从仓库根目录运行，先准备本地 Arch LiveCD、VM-A 和同一提交的已验签发行包。环境参数、介质准备和客体隔离见 [LiveCD 联合验收环境](kvm.md#livecd-acceptance-environment)。产品结果以 [#215](https://github.com/xingjianxu/dotm/issues/215) 及其分场景记录为准。

```bash
bash -n tests/e2e/livecd-acceptance.sh
run_id="livecd-$(date +%Y%m%d-%H%M%S)"
env -u DOTM_LIVECD_CASES bash tests/e2e/livecd-acceptance.sh "$run_id"
```

联合验收为每个场景在专用 VM-A 安装已验签包，并在独立工作区生成输入。VM-A 核对传入包摘要、pacman 安装完整性、已安装版本及二进制摘要。每例从独立空白系统盘启动真实 Arch LiveCD。

运行 ID 长度为 1 至 24 个字符，以小写字母或数字开头，其余可用小写字母、数字和连字符。`DOTM_LIVECD_CASES` 可选空格分隔的 `online` 和 `offline`，方便用新运行 ID 单独排查。子集运行记为 `partial`，整卡须核对完整矩阵的 `full` 汇总为 0。

| 场景 | 安装方式 | 通过条件 |
| --- | --- | --- |
| `online` | 有网卡，UEFI，ESP 挂在 `/boot`，XFS 与独立 XFS `/home` | 从已验签渠道和 Arch pacman 镜像源预取后安装空盘。冷启动后核对 systemd-boot、普通内核及 initramfs、目标联网和登录。验证并安装随测试介质提供的签名内核升级包，再冷启动，核对新内核版本及刷新后的引导产物。 |
| `offline` | 无网卡，UEFI，ESP 挂在 `/boot`，Btrfs | 从实际配套包完成空盘安装。目标开机后核对 systemd-boot、普通内核和 initramfs、Rust 工具链、AUR `hello`、Snapper 历史、nftables 和用户状态。在同一客体完成中断后续装与选择性重装，比较安装 ID、分区 UUID、保留子卷和快照的身份及数据标记。 |

- 错误口令、版本不兼容、缺依赖、损坏资源包、误选介质盘、用不同磁盘续装和尝试保留 ESP 逐例走实际安装入口。保存预期拒绝原因和非零退出码，比较客体测试盘前后的写入与丢弃计数、分区或盘面摘要及数据标记。`plan` 的只读结果也用盘面证据核对。BIOS 和 ESP 未挂到 `/boot` 的拒绝由 `tests/e2e/install-boot.sh` 检查。
- 在同一客体注入磁盘阶段完成后的配置动作失败，保存阶段报告、安装 ID 和磁盘证据。用原脚本、配对资源、设备绑定和状态执行 `--resume`，核对沿用安装 ID、已完成的磁盘操作与动作没有重做，失败的动作成功补做。选择性重装明确授权重建 ESP，核对 `@root` 和 ESP 已重建，分区表、HOME、已有快照及数据盘标记保留。[安装恢复规范](../spec/install.md#暂存阶段报告和恢复)
- 每例拔除安装 ISO 和资源 ISO 后从实际系统盘冷启动，通过串口登录 root，核对已装 dotm 包版本和二进制摘要。按矩阵检查内核、挂载、登录账号、目标网络、身份文件权限、服务和已加载规则。离线客体使用 QMP 和客体接口清单证明无网卡，检查 LiveCD 无预装包缓存或配置工作区，目标系统也无管理端工作区或宿主目录挂载。从目标接收入口运行常规 `plan` 和 `apply`，核对无虚假接管、资源变更或待重跑动作。
- 在线场景嵌入普通 Git 工作区，离线场景嵌入链接工作树。冷启动后核对 `/etc/dotm` 的权限、HEAD、历史、分支、标签、远端、暂存区和修改，并运行 `git fsck`、`sudo git -C /etc/dotm status` 及工作区外的 `dotm config`。核对发起端的 `.current` 不进入目标。离线续装遇到已修改目录和符号链接时均拒绝写入并保留原内容，恢复原仓库后沿用仓库、`.current` 和私钥。工作区嵌入与发现的验收记录见 [#378](https://github.com/xingjianxu/dotm/issues/378)。

### 裸盘镜像的工作区验收

在独立 Arch VM-A 安装本轮 dotm 包及镜像构建依赖，准备 Git、Fish、jq、Ruby 3.4.x 和 ERB。root 与 socket 场景各用一台测试客体或分别复位覆盖盘。将 `tests/e2e/install-repository-image.sh` 和 `tests/e2e/livecd-acceptance/repository.sh` 保持目录结构复制进测试客体，按场景执行其一。下例的 `runner` 是 VM-A 中具备 socket 访问权限的普通账号。

```bash
sudo bash tests/e2e/install-repository-image.sh root runner
sudo bash tests/e2e/install-repository-image.sh socket runner
```

脚本经 `dotm installer image build` 构建后只读挂载磁盘，核对仓库和 Ruby 求值账号。再用 VM-A 的 Ruby、Fish 和镜像中的仓库核对 `dotm config`、`dotm plan` 和主机名补全的发现顺序。

### 安装故障注入与目标根专项

用 [`install-flow.sh`](../../tests/e2e/install-flow.sh) 专门验证装机容量拒绝、状态漂移、引导阶段中断后续装、续装磁盘标识变化，以及安装后更新内核参数并真实重启。使用独立的离线 UEFI 客体，挂接 `DOTM-SYSTEM`、`DOTM-DATA` 测试盘和只读输入介质。

- 在 VM-A 分别运行 `prepare-capacity DOTM OUTPUT_DIR /usr` 和 `prepare-capacity DOTM OUTPUT_DIR /var`，生成介质的 `usr/` 和 `var/` 输入。两例的测试分区分别为 64 MiB 和 32 MiB。在独立 LiveCD 客体以 `exercise-capacity INPUT_MOUNT /usr` 或 `exercise-capacity INPUT_MOUNT /var` 验证空间不足时停止写入。
- 在 VM-A 用 `prepare-native DOTM OUTPUT_DIR PACMAN_SYNC_DIR` 准备原生专项输入，从标准输入读取测试密码。复制脚本时保留 `livecd-acceptance/offline/payload.py` 的相对位置，以便取出安装器内嵌的配置包供首次启动后的普通预览使用。在 LiveCD 客体运行 `exercise-native INPUT_MOUNT`，核对目标状态数据库、安装报告、磁盘标识、引导故障和续装后的安装 ID。
- 拔除输入介质，从已安装的盘冷启动。用 `python3 tests/e2e/install-flow/boot-login.py SERIAL_SOCKET verify-native < FIXTURE_PASSWORD_FILE` 登录、核验并应用引导参数更新。再次重启后以相同入口的 `verify-native-reboot` 核对生效值。

以下脚本在从本地模板派生的独立 Arch VM 内以 root 运行。每例准备全新的目标根，并在 VM 和目标根安装同一个 dotm 包。复制脚本时保留 `tests/e2e/install-chroot/common.sh` 的相对位置。

| 脚本及参数 | 验收范围 |
| --- | --- |
| [`install-chroot.sh TARGET_ROOT INSTALL_APPLY_SH`](../../tests/e2e/install-chroot.sh) | 拒绝无效目标根和主机绑定冲突。检查从安装应用到首次日常计划的状态、文件和服务。 |
| [`install-modules-chroot.sh TARGET_ROOT INSTALL_APPLY_SH RUST_DIST CODEX_PROBE_PY PACMAN_SYNC`](../../tests/e2e/install-modules-chroot.sh) | 使用已核验的 Rust 镜像、Codex 探针和同批 pacman 资料，检查模块安装、敏感资源、失败恢复和离线日常应用。 |
| [`install-kernel-modules-chroot.sh ROOT INSTALL_APPLY_SH MODULE_TREE_A MODULE_TREE_B`](../../tests/e2e/install-kernel-modules-chroot.sh) | 准备从两个 Arch 内核包提取并已执行 `depmod` 的目录，检查目标内核覆盖和日常配置校验。 |
| [`account-sudo-install-chroot.sh TARGET_ROOT INSTALL_APPLY_SH`](../../tests/e2e/account-sudo-install-chroot.sh) | 检查目标账号与免密 sudo 的授权和显式关闭。 |

### 记录结果与复测

在数据根的 `runs/<run-id>/` 保存 Git 提交、发行包版本和 SHA-256、安装脚本与配套包的 SHA-256、ISO 来源与摘要、模板链、QEMU 和固件。对照 `results.tsv` 和脱敏阶段日志，核对准备与清理状态、各串口阶段的宿主和客体退出码，以及 `T2-EXERCISE-OK`、`T2-VERIFY-OK` 和在线例的 `T2-UPDATED-OK` 对应的场景。检查安装报告的阶段、授权选择、失败或跳过动作和最终结果，以及 QMP 挂载、网卡和关机后的磁盘标记报告。分场景的实验室报告、摘要和清理方法见 [LiveCD 联合验收环境](kvm.md#livecd-acceptance-environment)。

缺介质、模板、匹配发布或必需证据时，在原 Issue 记录失效阶段及未覆盖项。语法检查、chroot、模拟启动和场景子集分别记录其覆盖范围。修复后先复验失败入口，再固定修复后的产品提交重跑完整矩阵。复跑使用新运行 ID 和从本地模板派生的全新客体。场景内的中断恢复继续复用该例原覆盖盘，保留脱敏证据后按实验室规程归档和清理。

## 代码与文档的持续检查

在仓库根目录构建后，运行 `ruby --disable-gems scripts/check-docs.rb "$CARGO_TARGET_DIR/debug/dotm"`。脚本检查内置单元的四个共享片段和七处登记，编译 README 与文档中的 Ruby 代码块，并在临时工作区构建内置目录首页和环境变量示例。后者与实际配置包中的 `declarations` 逐字段比对。纯参数示意使用 `text` 代码块。需要多个文件或本机资源的示例仍须按对应验收步骤准备环境。

在仓库根目录运行 `bash scripts/check.sh`，执行 Rust 格式检查、Clippy、测试、文档示例、Fish 补全和文档站构建。脚本用独立进程再以 `umask 0077` 执行导入测试。本地检查与 Arch VM-A 验收统一使用 Ruby 3.4.x，补全验收使用 Fish 4.9.3。

同一入口运行发行渠道、安装资源与引导、镜像传输进度，以及安装网络和在线探测夹具。网络与在线探测使用本地替身和隔离的挂载、网络命名空间，需要宿主支持 `unshare`，普通用户还需要可用的用户命名空间。运行 `bash scripts/check.sh --skip-docs` 可跳过 VitePress 构建。

LiveCD 密钥预检和与 Arch age 互操作的专项使用已核验的 age 归档。把归档放入 Arch 的 pacman 缓存，或用 `DOTM_INSTALL_AGE_PACKAGE` 指定其绝对路径，再从仓库根目录运行以下入口。

```bash
cargo test --locked --test install_generate livecd_age_ -- --ignored
```

### 彩色报告与机器输出

| 场景 | 验收观察 |
| --- | --- |
| 终端布局 | 以 40、80、120 列伪终端执行 `plan`、`apply`、`build` 和 `ports` 列表。比较宽窄布局并核对长路径、中文路径和表格对齐。关闭颜色后仍可辨认变更和错误。带控制字符的报告字段以可见文本展示。 |
| 输出控制 | 覆盖管道、重定向、`NO_COLOR`、`TERM=dumb`、三个 `--color` 取值及缺值、重复和非法取值。确认 `build` 在管道和重定向中仍默认输出文本。显式传入 `--json` 时，核对 `build`、`plan`、`apply` 和 `ports` 的单对象报告及逐主机结果。另核对 `ports get` 的原始值、退出码和标准错误。 |
| JSON 参数错误 | 对支持 `--json` 的入口显式请求 JSON，再传入非法参数。核对退出码 `2`、标准输出的单个对象及其 `schema_version`、`command` 和 `exit_code`。省略 `--json` 后，核对诊断写入标准错误。 |
| 标题图标 | 在真实 CLI 和伪终端覆盖 `plan`、`apply`、`build`、`check`、`doctor` 和 `status` 的 `--icons`。普通终端自动使用 Unicode 图标，重定向和 `TERM=dumb` 自动省略。显式图标模式独立于颜色。无图标时保留文字与状态符号。覆盖非法、重复、缺值和显式 JSON。组合颜色或图标选项时，JSON 仍可直接解析。 |
| 计划与执行 | 核对新增、更新、接管、无变更、待处理动作、备份、撤回候选、预览不完整、冲突和应用部分失败。详细模式补充未变项、差异与来源，密码和敏感数据继续脱敏。 |
| 本机特权服务、SSH 与多机 | 从本地模板启动 Arch A/B，运行本机和远程应用。核对锁内预览在实际写入前刷新，提权后沿用发起端的颜色、图标和宽度设置，SSH 按发起端设置渲染报告，内部接收入口使用同一版本的 `__target`。最终汇总按请求顺序列出成功、失败和待处理结果。 |
| 应用前确认 | 在 Arch A/B 验证本机 socket 与 SSH 的 `apply --confirm`。记录预览和实际应用的包摘要。取消、预检失败和无交互终端时核对目标文件与应用历史，整批无变化时检查是否直接返回 `0`。核对 `confirm = true` 加 `--json` 返回 `2`，再用 `--no-confirm --json` 检查自动化入口。 |
| 补全 | 用 [Fish 补全验收](../../tests/e2e/fish-completion.sh) 检查新增选项的命令范围、颜色及图标模式、重复选项、附带等号和等待单独参数时的候选。 |

### 求值器拆分与构建计时

运行 `cargo test --locked --test import build_port_prescan`。同一工作区先读取监听端口，再启用提供默认值的模块。验证条件分支不占用端口，导入后来源和可复用标记不变。引入循环后检查诊断文件、行号和原入口内容。

编译预热后连续三次测量 `cargo build --locked`。在独立工作区分别测试空主机、单个内置模块和八个同配置主机。每组使用七个新缓存目录，每次连续构建两遍，分别记录首次构建和缓存命中的中位耗时。保留仅变更内置配套文件可执行位的重建检查，同时确认未引用定义的变更不会使该主机缓存失效。
