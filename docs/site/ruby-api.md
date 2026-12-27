# Ruby DSL 编写指南

dotm 使用系统自带的 Ruby 3.2+ 对配置仓库求值。每台主机的配置写在 `hosts/<名称>.rb`（或 `hosts/<名称>/host.rb`），可复用的功能组合写在 `features/<名称>.rb`（或 `features/<名称>/feature.rb`），独立配置单元写在 `modules/<名称>.rb`（或 `modules/<名称>/module.rb`）。

新主机用 `dsl 2` 作为入口的首条有效语句，默认选择 Arch Linux。主机和 feature 描述所需的网络、站点和服务。dotm 离线选择实现，具体软件配置在 module 中维护。无标记主机沿用旧语法，feature 和拆分文件随调用主机使用同一版本。[顶层 DSL 与迁移](./top-level-dsl.md)

> [!WARNING]
> Ruby 配置会在管理机的当前用户权限下执行，请只运行你信任的配置仓库。求值时 dotm 会自动传入 `--disable-gems` 并清理 `RUBYOPT`/`GEM_*`/`BUNDLE_*`，避免本机 Ruby 开发环境干扰配置结果。

## 目录

- [核心心智模型与全量速查](#核心心智模型与全量速查)
- [上下文、作用域与 SSH 地址](#上下文作用域与-ssh-地址)
- [磁盘布局与快照](#disks)
- [站点和反向代理](#web)
- [统一端口表](#ports)
- [复用与拆分：Feature、Module 与 include_file](#reuse-configuration)
- [构建期校验](#core-dsl-helpers)
- [文件、目录、符号链接与 ERB 模板](#文件目录符号链接与-erb-模板)
- [软件包与系统账号](#软件包与系统账号)
- [自定义服务和定时任务](#tasks)
- [systemd 与变更动作](#systemd-与变更动作)
- [环境变量与登录会话](#环境变量与登录会话)
- [敏感配置与密钥授权](#敏感配置与密钥授权)
- [优先级与排序修饰符](#优先级与排序修饰符)
- [常见误区与推荐写法](#常见误区与推荐写法)

## 核心心智模型与全量速查 {#核心心智模型与全量速查}

### 1. 配置层次与组合方式

| 配置入口 | 可使用的组合方式 |
| --- | --- |
| 主机入口 `hosts/<host>.rb`（最高优先级） | 声明主机期望状态，组合 feature 和 module，裁决配置冲突。 |
| `use_feature` 加载 `features/<name>.rb`（按引用独立展开） | 组合领域意图和 module，或继续组合其他 feature。 |
| `use_module` 按名称加载内置或工作区模块（按主机和用户合并参数） | 引用其他 `module`。 |
| `include_file` | 在当前上下文加载工作区内的 `.rb` 文件。 |

| 手段 | 什么时候用 | 执行次数与参数行为 |
| --- | --- | --- |
| `use_feature "name", ...` | 组合一组相关软件与配置（如 `development`、`desktop`） | 每次调用按当次参数和目标用户**独立展开**，支持嵌套调用其他 feature 或 module。 |
| `use_module "name", ...` | 封装会被多处共用的单一组件（如 `@/git`、`network/ssh`） | 按“解析后的 module + 主机 + 目标用户”**汇总全部调用参数后只执行一次**；支持 `merge: :by_key` 与主机裁决。 |
| `include_file "path.rb"` | 拆分大文件或加载 `dotm import` 生成的共享片段 | 在**当前上下文**原样执行，`source:` 与 `template` 均相对拆分文件所在目录解析，并保持构建缓存可复用。 |

### 2. 统一作用域模型（System vs User）

带作用域的声明（例如 `env`、`service`、`schedule`）遵循相同的账号推断规则。module 中的 `action` 和 `systemd` 也使用这套规则。

- **上下文切换与单元固有作用域**：
  - `default_user "alice"` 在主机入口顶层设置默认目标用户，同时作为 `aur_user` 回退值，并确保最终默认账号存在。已有入口沿用默认免密授权。DSL 2 用 `account` 显式选择管理授权。
  - `for_user("bob") { ... }`：在块内临时切换到用户 `"bob"`，退出后自动恢复。
  - `for_system { ... }`：在块内临时切换到系统上下文（`target_user == nil`），退出后自动恢复。`default_user` 影响后续声明。使用 `for_user` 或 `for_system` 可在块内明确指定作用域，退出时恢复外层设置。
  - `scope :system` / `scope :user`：在 `module` 或 `feature` 入口顶层静态声明该配置单元的固有作用域（最多一次）。`scope :system` 的单元在 `default_user` 下可直接调用而无需包裹 `for_system`（若直接写在显式 `for_user` 块内，仍按系统作用域执行并在标准错误输出 `warning:`）；`scope :user` 的单元要求调用处存在目标用户，否则在构建阶段报错。
- **`scope:` 推断规则**：
  - `scope:` 统一取 `:system` 或 `:user`（省略时：有 `target_user` 推断为 `:user`，否则为 `:system`）。
  - 例外：`systemd.mount`、`systemd.automount` 及 `.mount`/`.automount`/`.swap` 单元省略 `scope:` 时默认且仅支持 `:system`（在 `default_user` 下免写 `scope: :system` 或 `for_system`；直接写在显式 `for_user` 块内时输出 `warning:` 并采用 `:system`；显式指定 `:user` 报错）。
  - 系统级文件/目录/链接在已设置 `default_user` 时建议放在 `scope :system` 单元或 `for_system { ... }` 中，避免误将新建文件的默认属主设为 `default_user`。

### 3. 全量 API 速查表

| 分类 | API | 作用域 | 说明 |
| --- | --- | --- | --- |
| 版本 | `dsl 2` 或 `dsl 2, platform: :arch` | 主机入口首条有效语句 | 启用新版 DSL 并声明目标平台 |
| 上下文 | `default_user(user, password_hash: ...)` | 仅主机顶层 | 设置默认目标用户，创建缺少的账号，管理密码哈希。无版本标记的主机也支持 `nopasswd:` |
| 上下文 | `for_user(user) { ... }` / `for_system { ... }` | 任意 | 临时切换用户 / 系统上下文 |
| 上下文 | `scope :system` / `scope :user` | Feature / Module 顶层 | 静态声明配置单元的固有作用域（`:system` 免包裹 `for_system`） |
| 上下文 | `host_id` / `target_user` / `params` | 只读 | 当前逻辑主机名、目标用户、参数哈希 |
| SSH | `host(name, ip: nil)` | 仅 `hosts.rb` | 覆盖 SSH 别名连接 IP |
| 端口 | `port(name)` / `port(name, host: ...)` | 主机 / Feature / Module / ERB / systemd 块 | 查询本机或指定主机的命名端口 |
| 端口 | `port(name, value)` / `ports` | 主机入口 / `ports.rb` | 单项或批量覆写 |
| 端口 | `port(name, default: ...)` / `fixed:` / `reserve:` / `claim:` | 主机 / Feature / Module | 登记本机实际占用或保留的端口 |
| 复用 | `use_feature(name, **args)` | 主机 / Feature | 启用 feature |
| 复用 | `use_module(name, **args)` | 主机 / Feature / Module 顶层 | 启用 module |
| 复用 | `output(name, value)` / `module_output(name, key, user: nil)` | Module / `use_module` 参数 | 导出模块派生值并跨模块安全引用 |
| 复用 | `param(name, required:, default:, merge:, values:, type:)` | Feature / Module | 声明类型、默认值和白名单，module 可按键或集合合并 |
| 复用 | `param_provided?(name)` | Feature / Module 及其中的 ERB、systemd 块 | 查询调用方是否显式传入已声明的参数 |
| 复用 | `include_file(path)` | 任意 | 在当前上下文执行工作区拆分 `.rb` 文件 |
| 校验 | `validate.*` | 主机 / Feature / Module 及其中的 ERB、systemd 块 | 在构建期校验并规范化参数 |
| 文件 | `file(path, source:, content:, mode:, owner:, group:, validate:, backup:)` | 随上下文 | 管理普通文件，可在发布前校验暂存内容（支持 `default`/`force`） |
| 文件 | `directory(path, source:, mode:, file_mode:, owner:, group:, exclude:)` | 随上下文 | 管理单个目录或整棵递归目录 |
| 文件 | `symlink(path, to:, owner:, group:, validate:)` | 随上下文 | 管理符号链接，可在发布前校验暂存链接 |
| 文件 | `resource_text(path)` | 主机 / Feature / Module | 读取配套 UTF-8 文本，原文可传入模块参数 |
| 文件 | `workspace_resource_text(path)` | 主机 / Feature / Module | 相对工作区根目录读取 UTF-8 文本 |
| 文件 | `workspace_resource_bytes(path)` | 主机 / Feature / Module | 相对工作区根目录读取原始字节 |
| 文件 | `template(name, **locals)` / `concat(*values)` | 随上下文 | 渲染 ERB 模板 / 安全拼接字符串与 `secret` |
| 文件 | `json_content(object, merge: nil)` | 主机 / Feature / Module 及其中的 ERB 模板 | 渲染确定性 JSON，支持深合并与敏感占位 |
| 站点 | [`web { site(address) { ... } }`](#web) | 系统级主机和 feature | 声明反向代理或静态目录，由 Arch 后端选择模块 |
| 软件包 | `packages(*capabilities)` | 主机和 feature | 声明要安装的能力，例如 `:http_client` |
| 软件包 | `packages(*names)` / `aur_packages(*names)` | Module | 请求确切的 Arch 官方包和 AUR 包 |
| 账号 | [`account(name, ...)`](#account) | 主机全局 | 管理本地账号、权限、组、密码、SSH 密钥与跨登出运行 |
| 账号 | `login_shell(path, on_withdrawal:)` | 用户级 module | 设置目标账号的登录 shell，可选撤回路径 |
| 任务 | `service(name, command:, enabled:, scope:)` / `schedule(name, command:, every:, enabled:, scope:)` | 主机和 feature，系统或用户级 | 管理自定义常驻进程和周期任务 |
| systemd | `systemd(scope:) { ... }` / `systemd.*` | 系统或用户级 module | 管理原生的单元、drop-in、启停和环境 |
| 动作 | `action(name, watch:, command:, timeout: 120, scope:, on_install:)` | 系统或用户级 module | 监听文件内容变化或确认撤回后执行命令 |
| 环境 | `env(name, value, scope:, prepend:, append:)` | `:system` / `:user` | 声明系统/用户环境变量与 `PATH` 规则 |
| 环境 | `login_env(*entries)` | 主机顶层，DSL 2 系统 module | 主机用登录场景或旧版 PAM 服务名，系统 module 用具体服务名 |
| 敏感 | `secret(path, format: :raw)` | 路径来源文件目录或 `@/` | 引用加密敏感项，按指定格式填入 |
| 修饰符 | `default(v)` / `force(v)` / `first(v)` / `last(v)` | 任意 | 属性优先级与 `PATH` 列表排序 |

## 上下文、作用域与 SSH 地址 {#上下文作用域与-ssh-地址}

### `default_user`、`for_user` 与 `for_system`

如果日常账号不需要免密 sudo，可以这样写一台开发机的入口。

```ruby
dsl 2
default_user "alice"
use_feature "builtin/shell", login_shell: nil
use_module "dev/git", editor: "nvim"
```

请在主机入口顶层单独写 `default_user`。循环、条件、`include_file` 引入的文件里都不能设置它。`default_user`、`use_feature`、`use_module` 和只接受参数的资源声明会拒绝多余的块。临时切换账号请用 `for_user`。

`default_user`、`account` 和 `system/users` 支持 `identity_secret:`、`identity_file:`、`authorized_keys:`、`authorized_keys_files:`。只提供 `identity_secret:` 时，私钥默认写入该账号的 `~/.ssh/id_rsa`。`for_user` 为块内声明设置目标账号。 [用户 SSH 密钥规范](https://github.com/xingjianxu/dotm/blob/master/docs/spec/system-resources.md#account-ssh)

```ruby
# hosts/lab.rb
dsl 2
default_user "alice"

use_feature "builtin/shell"                         # 显式选择内置功能组，目标用户为 alice

account "backup", keep_user_services: true
for_user "backup" do
  use_feature "backup-client"                       # 目标用户为 backup
end

for_system do
  use_module "@/nginx"                             # 系统上下文（target_user 为 nil）
  file "/etc/motd", content: "Managed by dotm\n", mode: 0o644
end

file "~/.bashrc.local", source: "bashrc.local"      # 自动恢复为 alice
```

- `default_user(user, password_hash: ...)` 只能在主机入口顶层调用。每次设置影响随后的声明，最终默认用户名用于 `account`。无版本标记时，最终账号默认可免密执行任意 sudo 命令，可用 `nopasswd: false` 关闭。DSL 2 用 `account "alice", admin: :passwordless` 明确授予免密权限。传入 `password_hash:` 时按底层 `account` 的校验与优先级规则处理。
- `for_user(user) { ... }`：在代码块内临时切换目标用户，退出块后自动恢复。
- `for_system { ... }`：在代码块内临时切回系统上下文（`target_user == nil`），退出块后自动恢复，支持与 `for_user` 任意嵌套。
- `scope :system` / `scope :user`：**只能在 feature 或 module 入口文件顶层静态声明一次**。`scope :system` 单元（如 `sshd`）会自动在系统上下文求值并合并到唯一系统实例，在 `default_user` 下可直接调用而无需包裹 `for_system`；直接写在显式 `for_user` 块内时仍归一化到系统作用域并输出 `warning:`。`scope :user` 单元（如 `shell/fish`）在无目标用户上下文调用时构建报错。用户级 module 可依赖 `scope :system` module；`scope :system` module 依赖 `scope :user` module 在构建阶段报错。

### 内置上下文变量

在 Ruby 声明、ERB 模板和 `systemd` 块中都可以直接读取：

| 方法 | 含义 |
| --- | --- |
| `host_id` | 当前正在构建的逻辑主机名（字符串）。 |
| `target_user` | 当前生效的目标用户名；系统上下文下为 `nil`。 |
| `params` | 当前 feature 或 module 收到的参数哈希（键为 Symbol，如 `params[:theme]`）。 |

### `host`（仅用于根目录 `hosts.rb`）

在配置仓库根目录的可选文件 `hosts.rb` 中，可以为 SSH 别名覆盖连接 IP：

```ruby
# hosts.rb
host "lab", ip: "192.0.2.20"
host "workstation"                # 省略 ip 时完全交给 OpenSSH 配置解析
```

## 磁盘布局与快照 {#disks}

用 `hosts/<host>/disks.rb` 或主机入口中的顶层 `disks do … end` 写磁盘声明。可选择安装盘预设、用 `gpt` 或 `mbr` 手写 `partition`、指定 `filesystem`、Btrfs 子卷、挂载点及快照策略。新版使用 `snapshots:`，无版本标记的主机使用 `snapper:`。发起端在普通配置包和安装产物中求值磁盘声明。`dotm disk provision` 也可直接读取声明来[初始化本机硬盘](./disks.md#local-provision)。日常部署使用磁盘身份和挂载元数据管理目标的 `/etc/fstab`。完整语法见[磁盘布局、挂载与 Snapper](./disks.md)。

手写可写的 ext4、XFS 或 Btrfs 挂载可以在 `filesystem` 或 `subvolume` 块内使用 `directory(path, mode:, owner:, group:)`。用 `directory "."` 设置挂载后根目录的属性，用 `directory "projects"` 创建子目录。dotm 核对实际挂载之后再处理这些目录。见[磁盘目录示例](./disks.md#disk-directories)。

新版主机用 `boot` 块声明启动策略。

```ruby
dsl 2
boot do
  kernel :lts
  kernel :standard
  params "quiet", "loglevel=4"
end
```

首项是默认内核。Arch 将 `:standard`、`:lts`、`:desktop`、`:hardened` 分别解析为 `linux`、`linux-lts`、`linux-zen`、`linux-hardened`。启动参数按声明顺序应用到各启动项，含分隔空格合计至多 1536 字节。省略 `boot` 时，只有安装使用默认的 `linux` 内核与空参数。无版本标记的主机继续用 `boot bootloader: :systemd_boot, kernels: [:linux], kernel_params: []`。

顶层 `install do … end` 可设置 `dotm_channel` 和 `mirror`（镜像源根地址，默认 TUNA）。安装生成和日常部署共用主机的 `boot` 策略。[从 Arch LiveCD 安装](./install.md)

## 站点和反向代理 {#web}

```ruby
dsl 2
web do
  site "api.example.org" do
    reverse_proxy "127.0.0.1:3000"
  end
  site "http://docs.internal:8080" do
    file_server "/srv/docs"
  end
end
```

`web` 是系统级声明，主机和 feature 可添加多个站点。单站点用一个主机名或 IP，可带 HTTP(S) 协议及端口。反向代理需要单个 `主机:端口`，静态站点需要绝对目录。Arch 生成 Caddy 模块调用。主机可用 `use_module "network/caddy", hosts: { "api.example.org" => nil }` 撤回指定站点。原生正文、插件和已有 Caddyfile 也经该模块配置。防火墙许可使用单独的网络声明。[Caddy 模块参数](./builtin/modules/network/caddy.md)

## 统一端口表 {#ports}

用 `port(:sshd)` 让服务、防火墙和模板读取同一组端口。名称用小写 Symbol，值用 `1..65535` 内的整数或非空整数数组。数组自动去重并升序排列。

```ruby
# ports.rb
ports sshd: 22, metrics: 9100
for_host "build" do
  port :sshd, 2222
end
```

在 `hosts/build.rb` 中，`port(:sshd)` 返回 `2222`。其他主机用 `port(:sshd, host: "build")` 取得同一个仓库值。需要其他主机也知道的端口应写在根目录 `ports.rb`，跨主机查询只看该文件里对应的 `for_host` 和全局值。

主机入口可以逐项覆写，也可以用块批量覆写：

```ruby
# hosts/lab.rb
ports do
  port :sshd, 2200
  ports metrics: 9200
end
use_module "network/sshd"
```

本机按主机入口、`for_host`、仓库全局、模块默认值的顺序取值。建议先写主机覆写，再读取端口。预扫只提供候补值。`use_module "network/sshd", ports: 2222` 要等模块求值后才登记端口。如需在防火墙里读到 2222，请先写 `port :sshd, 2222`，再写 `use_module "network/sshd"`。若 `ports.rb` 已定义同名端口，先读取会冻结仓库中的值，此后改为其他值会报错，即使覆写使用字面量。

编写模块时，用 `port(:api, default: 8080)` 登记可覆写的默认监听，用 `fixed:` 声明固定端口，用 `reserve:` 保留端口或整段范围，用 `claim:` 登记从显式参数解析的实际端口。不同名称占用同号会导致求值失败，只有双方的全部占用声明都标记 `shared: true` 才可共享。保留段不可共享。ERB、`systemd` 和 `networks` 块中均可只读查询。离线检查所有生效条目可运行 `dotm ports --host lab`。[命令行参考](./cli.md#ports)

<a id="复用配置feature-与拆分文件"></a>

## 复用与拆分：Feature、Module 与 `include_file` {#reuse-configuration}

### `use_feature` 与 `param`

```ruby
# features/git/feature.rb
param :email, required: true
param :signing, type: :bool, default: false

file "~/.config/git/config", content: template("config.erb"), mode: 0o644
```

```ruby
# hosts/laptop.rb
dsl 2
default_user "alice"
use_feature "git", email: "alice@example.org", signing: true
```

- `use_feature(name, **arguments)`：启用名为 `name` 的 feature，继承当前 `target_user`，支持嵌套调用其他 feature。同一调用链上出现循环引用（A → B → A）会立即报错；不同分支复用同一 feature 完全允许。
- `param(name, required: false, default: ..., values: ...)` 接受 Symbol 参数名，依次取调用方传入的值、`default:` 或 `nil`。缺少必填参数或传入未声明的参数时构建报错。`values:` 接受非空数组，按 Ruby 的 `eql?` 检查最终值。`values: [1]` 拒绝浮点数 `1.0`。允许 `nil` 时须将它列入白名单。
- `type:` 支持 `:bool`、`:port`、`:integer`、`:string`，不自动转换字符串。可选参数省略且没有默认值时得到 `nil`。显式值和默认值必须符合类型，传入 `nil` 也会检查。向 `params` 写入新键不能替代 `param` 声明。
- Ruby 会立即计算 `default:`。读取可选文件时可以写 `param(:text) { resource_text("optional.txt") }`。块与 `default:` 二选一。所有调用方都省略该参数时才会执行块，显式 `nil` 也会跳过它。
- `param_provided?(:signing)` 在当次 feature 调用显式传参时返回 `true`，包括显式传入 `nil`。省略参数时返回 `false`，即使有默认值。查询未声明的参数或传入非 Symbol 名称时构建报错。ERB 模板和 `systemd` 块也可使用此方法。

#### 通过 feature 配置 module

<!--@include: ../spec/declarations.md#feature-module-options-->

可传入的选项见 [`dev/git` 参数参考](./builtin/modules/dev/git.md#参数参考)。

### `use_module` 与 module 参数合并

用 `use_module("@/git", editor: "nvim")` 从 host 或 feature 启用 module。module 也可以在入口文件顶层用固定字面名称引用其他 module，并用 Ruby 表达式传参，例如 `use_module "@/git", editor: params[:editor]`。

- dotm 先收集所有引用，再按“解析后的 module + 主机 + 目标用户”合并参数并只展开一次。
- 平台适配生成的 module 调用和 feature 引用同级，统一参与合并。主机直接调用可逐键裁决。
- 不同引用提供的参数可互补，相同值合并；参数有分歧时，host 可用自己的 `use_module` 明确裁决。
- `param :components, merge: :set` 适合无序且类型一致的字符串、Symbol 或整数列表。例如 `param :ports, type: :port, merge: :set, default: [22]` 会逐项校验端口。单值与相同的单项数组等价，数组去重再排序。不同集合仍需主机裁决。依赖顺序的列表请保持普通参数。
- `param :aliases, merge: :by_key, default: {}` 按映射的第一层键合并，主机只覆盖显式指定的键。请保留原键类型。例如调整 `builtin/shell` 的 Fish 集成时写 `integrations: {fzf: false}`，字符串键 `"fzf"` 无法覆盖 Symbol 键 `:fzf`。
- `values:` 校验汇总与裁决后的最终值。任一调用方显式传入该参数时，`param_provided?` 返回 `true`。
- 不同 module 为同一资源属性声明了不同普通值时，`dotm plan` 会报冲突，可在 host 直接用对应资源声明裁决该属性。

完整范例见 [两个 feature 共用 Git module](./examples.md#shared-git-module)。

### 引用内置定义 {#引用内置定义builtin}

用 `use_module "network/ssh"` 引用内置模块，或用 `use_module "@/network/ssh"` 选择工作区的同名模块。工作区入口可写成 `modules/network/ssh.rb` 或 `modules/network/ssh/module.rb`。构建报错和预览会显示实际逻辑路径，例如 `builtin/modules/network/ssh/module.rb:1`。

`use_feature "name"` 先查工作区，再查内置。用 `use_feature "@/name"` 只查本地，找不到就报错。用 `use_feature "builtin/name"` 直接引用内置 feature。两处同名时，建议写明来源。

| 内置 feature | 作用域与参数 |
| --- | --- |
| [`base`](./builtin/features/base.md) | `scope :user`。组合主机设置与系统工具、主账号、Fish 和 SSH 公钥登录。必填 `hostname:`，主账号须通过用户 DSL 声明非空授权。 |
| [`dev`](./builtin/features/dev.md) | `scope :user`。用 `git:`、`gh:`、`js:`、`rust:` 转发模块选项，`package:` 选择附加工具。 |
| [`shell`](./builtin/features/shell.md) | `scope :user`。组合 Fish、文本搜索、文件浏览和目录跳转工具，可自选包或保留当前登录 shell。 |

| 内置模块 | 作用域与参数 |
| --- | --- |
| [`ai/antigravity`](./builtin/modules/ai/antigravity.md) | `scope :system`。安装 AUR 包 `antigravity-cli`，可用 `package: nil` 跳过。 |
| [`ai/codex`](./builtin/modules/ai/codex.md) | `scope :user`。用 `access:` 选择访问权限，默认完整访问。用 `api_key_secret:` 和 `chatgpt_auth_secret:` 指定工作区 age 条目，双凭据可用 `default_auth:` 选择默认身份。默认部署多 Agent 配置，可通过 `multi_agent:`、`worker_model:` 和 `explorer_model:` 按用户定制。 |
| [`ai/pi`](./builtin/modules/ai/pi.md) | `scope :user`。用 `providers:` 同时配置多个服务商，`api_key_secret:` 指定工作区 age 条目，`extra_config:` 使用 Pi 原生设置。 |
| [`dev/gh`](./builtin/modules/dev/gh.md) | `scope :user`。用 `credentials:` 按站点部署 GitHub CLI 登录令牌，用 `extra_config:` 设置 CLI 选项。 |
| [`dev/git`](./builtin/modules/dev/git.md) | `scope :user`。管理 `~/.gitconfig`，支持提交身份、编辑器、初始分支、按键合并的别名、HTTPS 凭据助手和原生附加配置。可从工作区 age 条目部署 `~/.git-credentials`。 |
| [`dev/js`](./builtin/modules/dev/js.md) | `scope :system`。通过 pacman 安装 Node.js、npm、TypeScript 及开发工具。`bun: true` 加装 Bun，`package: nil` 跳过全部安装。 |
| [`dev/rust`](./builtin/modules/dev/rust.md) | `scope :user`。用 `default_toolchain:` 和 `toolchains:` 指定默认版本及各版本的组件与编译目标。默认使用清华 TUNA，`manage_cargo: false` 保留用户的 Cargo 配置。 |
| [`dev/tools`](./builtin/modules/dev/tools.md) | `scope :system`。按主机选装 CMake、Ninja、jq 等开发工具。 |
| [`editor/neovim`](./builtin/modules/editor/neovim.md) | `scope :system`。安装 Neovim，`vi_alias:` 和 `vim_alias:` 默认启用，可单独关闭。 |
| [`network/caddy`](./builtin/modules/network/caddy.md) | `scope :system`。管理映射后的站点和原生 Caddyfile，复用软件包提供的服务。 |
| [`network/dae`](./builtin/modules/network/dae.md) | `scope :system`。绑定 WAN 或 LAN 接口，通过 age 节点与 HTTPS 订阅提供透明代理。`direct:` 和 `proxy:` 按域名、GeoSite 或 GeoIP 分流，`routing_rules:` 可声明优先匹配的原生规则。 |
| [`network/ddns-go`](./builtin/modules/network/ddns-go.md) | `scope :system`。按名称合并 Cloudflare 更新条目，支持 A、AAAA 和age Token。 |
| [`network/dnsmasq`](./builtin/modules/network/dnsmasq.md) | `scope :system`。用 `role: :dns` 配置 DNS 上游和本地记录，用 `role: :router` 增加按名称合并的 IPv4、IPv6 地址池。 |
| [`network/easytier`](./builtin/modules/network/easytier.md) | `scope :system`。每台主机一个私有组网，支持静态地址或 DHCP、TCP/UDP 对等节点和监听，以及 `proxy_networks:` IPv4 网段代理。组网密钥使用工作区 age 条目。 |
| [`network/fail2ban`](./builtin/modules/network/fail2ban.md) | `scope :system`。使用 `sshd: { enabled: true }` 启用 SSH jail，省略 `ports:` 时从 `port(:sshd, default: 22)` 读取。 |
| [`network/imnulogin`](./builtin/modules/network/imnulogin.md) | `scope :system`。声明登录凭据和站点密文，管理手动登录、定时器和动态用户服务。 |
| [`network/networkmanager`](./builtin/modules/network/networkmanager.md) | `scope :system`。按名称管理以太网、Wi-Fi、Bond、VLAN 和网桥配置，支持静态双栈和按需激活。 |
| [`network/nftables`](./builtin/modules/network/nftables.md) | `scope :system`。支持主机入站白名单、独立的 IPv4 与 IPv6 网关转发策略和 IPv4 NAT，使用专用表并在落盘前校验。 |
| [`network/pppoe`](./builtin/modules/network/pppoe.md) | `scope :system`。复用 Arch `ppp` 原生拨号配置与模板服务管理单条 PPPoE 线路，可通过 `name:` 定制拨号名（默认 `"pppoe"`），支持 `use_peer_dns:`（`:none` / `:system` / `:file`）、IPv6CP、可选的 DHCPv6 前缀委派与变更重拨。 |
| [`network/smbd`](./builtin/modules/network/smbd.md) | `scope :system`。`shares:` 按共享名合并，可启用 `:wsd` 和 `:netbios`。可通过 `listen_addresses:` 只在固定地址提供 SMB，或配合 `network/nftables` 按网卡与网段限制访问。主配置落盘前由 `testparm -s` 校验。 |
| [`network/ssh`](./builtin/modules/network/ssh.md) | `scope :system`。管理整机 SSH 客户端配置，按键合并 `hosts:`。文本 `extra_config:` 追加到系统配置片段。 |
| [`network/sshd`](./builtin/modules/network/sshd.md) | `scope :system`。`ports:` 接受单端口或非空数组。`authentication:` 默认为 `:public_key`，此时须省略 `trusted_user_ca_keys:`。`:certificate` 模式须提供单条 CA 公钥或非空数组。文本 `extra_config:` 追加到主配置，由 `sshd -t -f` 校验。 |
| [`network/xray`](./builtin/modules/network/xray.md) | `scope :system`。以 `:server` 或 `:client` 选择角色，`log_level:`、嗅探类型和 `tproxy_network:` 使用 Symbol。JSON `extra_config:` 按顶层键合并并保护 `inbounds`、`outbounds`。 |
| [`package-manager/arch`](./builtin/modules/package-manager/arch.md) | `scope :system`。管理 `/etc/pacman.conf` 与 `/etc/paru.conf`，可指定官方仓库共用镜像。默认先配置 Arch Linux CN 仓库，再通过 pacman 补装 `paru`。 |
| [`shell/fish`](./builtin/modules/shell/fish.md) | `scope :user`。配置 Fish 的交互工具、环境、PATH、函数、补全及登录 shell。 |
| [`shell/tools`](./builtin/modules/shell/tools.md) | `scope :system`。按主机选装 ripgrep、fd、fzf 等终端工具。 |
| [`system/base`](./builtin/modules/system/base.md) | `scope :system`。管理主机基础设置与系统监控和管理工具。`package:` 选择工具包，`sysctl:`、`locale:`、`vconsole:` 和 `hosts:` 按键合并。 |
| [`system/sudo`](./builtin/modules/system/sudo.md) | `scope :system`。`rules:`、`defaults:` 支持按键合并，通配符用 `:all`。`env_keep` 接受单值或非空数组。文本 `extra_config:` 追加到规则文件，由 `visudo -cf` 校验。 |
| [`system/sysctl`](./builtin/modules/system/sysctl.md) | `scope :system`。汇总并应用显式的内核参数。 |
| [`system/users`](./builtin/modules/system/users.md) | `scope :system`。`users:` 按用户名合并，主机可覆盖或撤回继承条目。管理本地账号、SSH 密钥、附加组、登录 shell、密码状态、免密 sudo 与 linger。 |
| [`systemd/journald`](./builtin/modules/systemd/journald.md) | `scope :system`。管理 `storage:`、持久与运行时容量上限及保留期。受控 `extra_config:` 追加到 journald 片段。 |
| [`systemd/timesyncd`](./builtin/modules/systemd/timesyncd.md) | `scope :system`。独立管理系统和备用 NTP 来源。可通过 `enabled:` 协调服务状态，并在启用前检查其他授时服务。 |

安装软件包的内置模块可用 `package: nil` 省略软件包声明。行式 `extra_config:` 接受字符串或单行字符串数组。[内置配置单元总览](./builtin/index.md) · [模块配置示例](./examples.md#openssh-modules)

### `include_file`：拆分普通 `.rb` 文件

当配置较长或想在多个 feature 间共享 `dotm import` 生成的声明片段时，使用 `include_file` 加载工作区内的相对路径 `.rb` 文件：

```ruby
# features/editor/feature.rb
include_file "common/keymaps.rb"
```

- 在当前上下文执行，保留拆分文件自身的文件路径与行号用于诊断。
- 读取的文件自动纳入构建指纹，**不会破坏配置包缓存复用**（请勿手写 `instance_eval(File.read(...))`）。
- 在拆分出来的 `.rb` 文件中，`source:`、`template(...)` 和 `resource_text(...)` **统一相对该拆分文件所在的目录**解析（上例中均为 `common/`）。
- 禁止越出工作区根目录的路径以及循环包含。

## 构建期校验 {#core-dsl-helpers}

主机、feature、module 及其中的 ERB 模板和 `systemd` 块可以使用 `validate`。校验失败会在构建阶段报错，诊断包含调用方提供的 `label`。只有 OpenSSH 公钥校验触发纯 Ruby 降级时，这些辅助方法才会将构建标记为不可复用。

| 方法 | 取值与返回结果 |
| --- | --- |
| `port(value, label)` | `1..65535` 内的整数 |
| `ip(value, label)` | IPv4 或 IPv6 字面量，禁止空白、控制字符、`/`、`%`、方括号 |
| `hostname(value, label)` | 符合 `domain` 规则的主机名或 IPv4 写法，也接受符合 `ip` 规则的裸 IPv6。拒绝 `example.org:443`、`#abc` 和 `[::1]` |
| `domain(value, label)` | ASCII 域名。每段以字母或数字开头和结尾，段内可用连字符 |
| `unix_name(value, label)` | 以小写字母或下划线开头，随后可用小写字母、数字、下划线和连字符，末尾可带 `$` |
| `secret_name(value, label)` | `.age` 密文引用路径，支持工作区根目录前缀 `@/` |
| `bool(value, label)` | `true` 或 `false` |
| `enum(value, allowed, label)` | 与非空 `allowed` 数组中某一元素按 `eql?` 相等的值 |
| `list(value, label, allow_single: false, allow_empty: false, uniq: true)` | 按选项接受单值或空数组，可用块转换每项，默认按首次出现顺序去重 |
| `mapping(value, allowed_keys, label, required: [])` | 将 String/Symbol 键转为 Symbol，拒绝重名和未知键，检查必填键 |
| `keyed_entries(hash, label, case_insensitive: true)` | 将 String/Symbol 键统一为字符串，默认转小写，拒绝重名并保留值为 `nil` 的项 |
| `openssh_public_key(value, label)` | 校验带可选注释的单行 OpenSSH 公钥，拒绝证书和非规范 Base64。发起端优先用 `ssh-keygen -l -f -` 校验 |
| `extra_lines(value, label = "extra_config")` | 将 `nil`、字符串或字符串数组转换为行数组。拒绝 Unicode 控制字符，包括 `U+0085`。允许制表符及多行字符串中的换行，数组每项须为单行 |
| `extra_json(value, label = "extra_config")` | 校验最多嵌套 64 层的 JSON 兼容映射，递归将 String/Symbol 键转为字符串并拒绝重名。跳过顶层值为 `nil` 的项，保留嵌套的 `nil` |

有 `ssh-keygen` 时，`openssh_public_key` 支持该工具识别的非证书类型，校验成功时保持构建可复用。缺少 `ssh-keygen` 时，纯 Ruby 校验支持 Ed25519、RSA、DSA、三条 NIST ECDSA 曲线及相应的 `sk-*` 公钥，并校验二进制字段、ECDSA 坐标范围和曲线方程。降级会将当次构建标记为 `reusable: false`，安装工具后再构建会执行工具校验。

`list` 的块接收条目和形如 `ports entry 1` 的标签。`extra_json` 的值可用字符串、整数、有限浮点数、布尔值、`nil`、数组和映射。

```ruby
param :ports, default: [443]
param :extra_config, merge: :by_key, default: {}

ports = validate.list(params[:ports], "ports", allow_single: true) do |port, label|
  validate.port(port, label)
end
config = json_content({listen: ports}, merge: validate.extra_json(params[:extra_config]))
file "/etc/example/config.json", content: config
```

## 文件、目录、符号链接与 ERB 模板 {#文件目录符号链接与-erb-模板}

### 路径与配套文件规则

- **目标路径中的 `~/`**：在目标机上按当前 `target_user` 的真实家目录展开。系统上下文下（`target_user == nil`）使用 `~/` 会在构建阶段报错，绝不偷偷展开为 `/root`。
- **配套文件位置**：单文件入口（`features/editor.rb`）与目录入口（`features/editor/feature.rb`）里的 `source:`、`template(...)` 和 `resource_text(...)` 都默认从同名资源目录 `features/editor/` 读取；主机从 `hosts/<名称>/` 读取，module 从 `modules/<名称>/` 读取；拆分文件从其所在目录读取。
- `resource_text(path)` 读取调用处资源目录下的 UTF-8 文件，返回普通 Ruby 字符串，保留换行和字面的 ERB 标记。可用 `completions: { deploy: resource_text("deploy.fish") }` 将脚本传入 Fish 模块。工作区源文件参与构建指纹，改动后重新求值。
- `workspace_resource_text(path)` 以工作区根目录为基准读取 UTF-8 原文。路径及其符号链接解析后的文件都必须在工作区内。文件内容参与构建指纹。
- `workspace_resource_bytes(path)` 沿用相同的路径与指纹规则，返回原始字节。可将读取结果作为 `file` 的 `content:`。
- **参数早校验**：`file`、`directory`、`symlink` 只接受显式定义的关键字参数，拼写错误（如 `mod:`）或非法属性值在构建阶段即刻报错。
- **属主与权限**：`mode:` 接收 `0..0o7777` 整数；`owner:` 和 `group:` 接收非空字符串或`0..4294967294` 范围内的整数 UID/GID。新建用户文件默认归 `target_user` 所有；已有资源的未声明属性保持原样。

目标路径须以 `/` 开头，或在用户上下文使用 `~`、`~/` 开头的路径，不能含 `..` 分量。符号链接的 `to:` 可以是相对路径。

### `file`

省略 `content:` 可以继承已有内容声明，显式传入 `nil` 会导致构建失败。确实需要清空内容时写 `content: ""`。读取必填值时推荐 `params.fetch(:name)`，以便在缺失时定位参数。

参数示意如下。

```text
file(path, source: ..., content: ..., mode: ..., owner: ..., group: ..., validate: ..., backup: ...)
```

- `source:` 从配套目录复制文件，`content:` 接受字符串及 `template(...)`、`secret(...)`、`concat(...)` 或 `json_content(...)` 的结果。两者可选其一，也可都省略，仅声明权限、归属或校验等属性。

```ruby
# 复制配套文件
file "~/.local/bin/backup", source: "backup.sh", mode: 0o755

# 使用 ERB 模板渲染（可传入额外局部变量）
file "~/.config/app/app.conf",
     content: template("app.conf.erb", port: 8080, env_name: "prod"),
     mode: 0o600

# 直接写内联文本
for_system do
  file "/etc/sysctl.d/99-custom.conf", owner: "root", group: "root", mode: 0o644, content: <<~CONF
    vm.swappiness = 10
  CONF
end

# 只覆盖已有声明的权限（保留原内容）
file "~/.config/app/app.conf", mode: 0o640
```

#### 隐藏旧内容 {#file-backup}

用 `backup: :hidden` 在预览和应用结果中隐藏旧内容。此属性支持 `default(...)` 与 `force(...)`，可用 `backup: nil` 取消隐藏。原件保存在目标端私有目录，敏感原件使用 age 加密。包含该属性的包需要支持 `file_hidden_backup` 的目标端。[原件保存规则](./how-it-works.md#file-backups)

#### 落盘前校验 {#file-validation}

`validate:` 是 `file` 的可选属性。传入非空字符串数组，首项为以 `/` 开头且不含控制字符的程序路径。数组各项均不得包含 NUL，且至少一个参数须精确等于 `"%s"`。dotm 直接执行程序并逐项传参，将所有这样的占位符替换为目标端暂存文件的路径。

```ruby
for_system do
  file "/etc/sudoers.d/60-local",
       source: "sudoers-local", owner: "root", group: "root", mode: 0o440,
       validate: ["/usr/bin/visudo", "-cf", "%s"]
end
```

校验只在 `apply` 新建或替换文件时执行。此时暂存文件已写入完整内容，并设好归属和权限。用户级文件以目标账号运行校验。校验失败或 30 秒超时时，原文件保留，暂存文件清理，本次不创建备份。敏感文件的失败诊断隐藏校验命令输出。只读 `plan` 与仅修正权限或归属时跳过校验。

`validate:` 独立于文件内容选择，支持 `default(...)` 与 `force(...)`。可在主机声明中用 `file "/etc/sudoers.d/60-local", validate: nil` 清除普通优先级的下层命令。包含此属性的包需要支持 `file_validate` 的目标端，显式传入 `nil` 也一样。[内置 sudo 模块](./builtin/modules/system/sudo.md)

### `package_config` {#package-config}

内置 module 在系统上下文使用 `package_config(path, package:, service: nil, source: ..., content: ..., validate: ..., backup: ...)` 声明原生软件包配置文件。无版本标记的主机也允许内置 feature 使用此入口。`path` 为绝对文件路径，`package:` 接受字面包名或 `nil`，`service:` 接受具体的 `.service` 单元名、由不同单元名组成的非空数组或 `nil`。软件包安装沿用 `packages` 或 `aur_packages`。文件内容、校验与备份沿用 `file` 的规则，目标端按软件包配置基线处理未声明的归属和权限，包括敏感文件。需要从多个服务推导时，各服务的结果须一致。

在工作区用普通 `file` 独立设置所需属性，其余属性继续继承。已启用 EasyTier 的主机可按下例仅覆盖配置文件的权限模式。删除此声明后，下一次应用恢复该项基线。

```ruby
for_system do
  file "/etc/easytier/config.toml", mode: 0o640
end
```

### `directory`（单个目录 / 整目录递归部署）

参数示意如下。

```text
directory(path, source: ..., mode: ..., file_mode: ..., owner: ..., group: ..., exclude: ...)
```

**用法一：管理单个目录（省略 `source:`）**

```ruby
directory "~/.config/backup", mode: 0o700
```

**用法二：整棵目录递归部署（指定 `source:`）**

```ruby
# 从当前资源目录的 nvim/ 递归部署到 ~/.config/nvim
directory "~/.config/nvim",
          source: "nvim",
          mode: 0o700,
          file_mode: 0o644,
          exclude: [".git", "*.swp", "lua/local.lua", "cache/**/*.tmp"]

# 对树里的个别文件或子目录单独覆盖权限（书写顺序无关）
file "~/.config/nvim/private.conf", mode: 0o600
directory "~/.config/nvim/cache", mode: 0o700
```

关键规则：
- 递归部署隐藏文件、二进制文件、子目录和符号链接（保留原始链接文本），保留目标机目录中的未受管文件。
- `mode:` 只作用于根目录，子目录默认 `0755`。`file_mode:` 为整棵树的普通文件提供统一默认权限；省略时按工作树可执行位设为 `0644` 或 `0755`。
- `owner:` 和 `group:` 为根目录及全部展开项（含符号链接自身）提供默认归属。
- 在源树中放一个 **0 字节普通文件 `.keep`** 可在 Git 中保留空目录（部署时自动创建目录并跳过该占位文件）。

#### `exclude:` 排除规则 {#directory-excludes}

带 `source:` 的 `directory` 可用 `exclude:` 接收单个模式字符串或字符串数组。无斜杠的模式匹配任意层级的名称，含斜杠的模式从源目录根开始匹配；`*` 与 `?` 匹配同层级字符，单独一段 `**` 可跨任意层级，末尾 `/**` 匹配后代。命中目录即跳过整棵子树，隐藏项和符号链接按自身路径匹配。详见 [导入时的排除选项](./import.md)。

### `symlink`

参数示意如下。

```text
symlink(path, to:, owner: ..., group: ..., validate: ...)
```

```ruby
symlink "~/.local/bin/run-backup", to: "backup"
```

`to:` 保留原始链接文本（支持相对路径与悬空链接）；`owner:` 和 `group:` 作用于符号链接本身。

`validate:` 沿用[落盘前校验](#file-validation)的参数和合并规则，`"%s"` 指向同目录的暂存链接。带此属性的配置包要求目标端支持 `symlink_validate`。

### `template` 与 `concat`

- `template(name, **locals)` 读取当前资源目录（或拆分文件所在目录）下的 ERB 模板并渲染，结果交给 `file` 的 `content:`。模板中可直接使用 `host_id`、`target_user`、`params`、`param_provided?`、`validate`、`secret`、`concat`、`json_content` 以及传入的局部变量。局部变量名须避开上述保留名及 `binding`。模板还支持只读端口查询。若调用 `template("vhost.erb", port: 8080)`，`<%= port %>` 取局部值 `8080`，`<%= port(:sshd) %>` 仍查询端口表。
- `concat(*values)`：安全拼接普通字符串与 `secret(...)` 不透明占位对象，作为 `content:` 的值。

```ruby
# 在循环中复用同一 ERB 模板
["api.example.org", "admin.example.org"].each do |domain|
  file "/etc/nginx/sites/#{domain}.conf",
       content: template("vhost.erb", domain: domain),
       mode: 0o644
end

# 拼接普通文本与敏感值
file "~/.config/app/token.env",
     content: concat("API_TOKEN=", secret("app.token.age"), "\n"),
     mode: 0o600
```

### `json_content` {#json-content}

`json_content(object, merge: nil)` 将对象渲染为按键排序、缩进两空格、末尾带一个换行的 JSON。Hash 和 Array 的嵌套上限为 64 层，从最外层容器算起。键可用 String 或 Symbol，渲染时统一转为 UTF-8 字符串并拒绝重名。使用 `merge:` 时，两个参数都须为 Hash。同名键的两个值均为 Hash 时递归合并，其余情况用覆盖值整体替换，包括数组和 `nil`。

```ruby
file "/etc/example.json",
     content: json_content(
       {server: {port: 443}, token: secret("example.token.age", format: :json_string)},
       merge: {"server" => {host: "api.example.org"}}
     ),
     owner: "root", group: "root", mode: 0o600
```

无敏感值时返回普通字符串。值位置可以嵌入 `secret(..., format: :json_string)`，此时返回可直接传给 `file` 的不透明片段。传入 `format: :raw` 或其他不透明对象会在构建时出错。在 ERB 中可用 `<%= json_content(object) %>` 输出。

## 软件包与系统账号 {#软件包与系统账号}

### `packages` 与 `aur_packages`

新版主机和 feature 用 Symbol 列出软件需求。

```ruby
dsl 2
packages :http_client, :archive, :json_query
```

Arch 分别解析为 `curl`、`libarchive` 和 `jq`，按主机合并去重。精确包名、软件包组及 AUR 包由 module 声明。无版本标记的主机和 feature 也支持下面的字符串写法。

```ruby
# modules/desktop-tools.rb
scope :system

packages "git", "ripgrep", "neovim"
packages %w[fd bat jq]              # 也支持直接传入数组
aur_packages "visual-studio-code-bin"
```

- `packages(*names)` 安装 Arch 官方仓库包（`pacman -S --needed --noconfirm`）；`aur_packages(*names)` 安装 AUR 包（`paru -S --aur --needed --noconfirm --skipreview`）。两者均支持变参或数组，自动合并去重。
- 同一包名同时出现在 `packages` 和 `aur_packages` 时构建报错。
- dotm **绝不执行 `pacman -Sy`** 或自动全系统升级；遇到索引过期 404 时请先在目标机手动执行 `sudo pacman -Syu`。
- **AUR 构建账号选择顺序**：`/etc/dotm/.current/config.toml` 的 `aur_user` → 主机 `default_user` → 目标端非 `root` 启动账号。

### `account`

DSL 2 用 `admin:` 和 `keep_user_services:` 表示授权及登出后运行用户服务的需求。

```ruby
dsl 2
default_user "alice"
account "alice", admin: :passwordless
account "backup", keep_user_services: true
```

如需由其他来源管理授权，可用 `admin: :none` 关闭 dotm 的账号免密规则。只声明 `default_user` 时不会生成免密规则。迁移之前保留独立管理通道，通过 `plan` 核对权限变化。下文的 `nopasswd:` 与 `linger:` 适用于无版本标记的主机及 module。

```ruby
account "backup", linger: true
account "reportd", system: true, primary_group: "users",
  home: "/var/lib/reportd", create_home: true, comment: "Report service",
  nologin: true
```

`account(name, ...)` 显式创建缺少的账号，或校正已有本地账号的受管属性。仅在 `for_user` 中引用账号不会创建该账号。下列可选属性均支持 `default(...)` 与 `force(...)`。

- `system:` 选择系统账号的创建规则，`create_home:` 控制是否建立家目录。普通账号默认建立，系统账号默认不建立。
- `uid:` 接受 `1..4_294_967_294` 内的整数。用 `primary_group:` 指定已存在的组名或非零 GID，用 `home:` 指定规范绝对路径。`move_home: true` 在改变已有家目录时迁移内容，要求同时声明目标 `home:`，且目标路径尚未存在。
- `comment:` 设置 GECOS 注释，支持空字符串和 UTF-8 文本，禁止冒号和控制字符。`linger: true` 或 `false` 开启或关闭 systemd linger。
- `groups:` 和 `remove_groups:` 接受单个组名或数组。`groups_mode: :append` 对跨声明的加入和移除清单分别取并集。用 `:exact` 按优先级选择整份 `groups:` 清单，`groups: []` 清空附加组。`:exact` 禁止使用 `remove_groups:`。
- `nologin: true` 使用 `/usr/bin/nologin`，与同一账号的有效 `login_shell` 路径互斥。
- `password_hash:` 直接接受 Linux `crypt(3)` 密码哈希字符串（如 `'$y$...'`、`'$6$...'`），拒绝尾部换行与 `secret(...)`。`locked: true` 锁定密码认证，`locked: false` 只有在已有或同轮设置可用哈希时才允许。只设置哈希默认启用该密码。
- `nopasswd: true` 允许该账号免密 sudo 执行任意命令。`nopasswd: false` 取消账号声明授予的免密。它也可覆盖普通 `default_user "alice"` 的隐式免密。`default_user` 上的显式布尔值优先于同一账号的其他声明。

`root` 禁止设置 `uid:`、`primary_group:`、`home:`、`system:`、`create_home:`、`move_home:` 或 `groups_mode: :exact`。按用户名维护多条账号声明及设置密码哈希的示例见 [`system/users`](./builtin/modules/system/users.md)。

```ruby
default_user "alice"
account target_user, comment: "Alice", nopasswd: false
account "ops", nopasswd: true
```

这里两名账号都在缺失时创建，只有 `ops` 获得账号声明授予的免密。规则写入 `/etc/sudoers.d/50-dotm-account-sudo`，撤回最后一条规则后，下一次应用会移除该文件。要按命令或组管理授权，可使用 [`system/sudo`](./builtin/modules/system/sudo.md)。

### `login_shell`

在新版主机和 feature 通过 `system/users` 的 `shell:`、`shell_on_withdrawal:` 或对应的 shell module 设置登录 shell。例如在有目标用户的上下文调用 `use_module "shell/fish", as_login_shell: true`。自定义 module 调用下述底层入口，无版本标记的主机和 feature 也支持此写法。

```ruby
# modules/interactive-shell.rb
scope :user

packages "fish"
login_shell "/usr/bin/fish", on_withdrawal: "/usr/bin/bash"
```

- `login_shell(path, on_withdrawal: nil)` 为当前用户设置登录 shell。使用绝对路径。应用会在安装软件包和写入已校验的配置文件之后切换。目标 shell 须可执行并列在 `/etc/shells` 中。
- `login_shell(default("/usr/bin/fish"), on_withdrawal: "/usr/bin/bash")` 为整条设置指定默认优先级，也可用 `force(...)`。
- 指定 `on_withdrawal:` 后，移除声明会为仍处于 dotm 所设路径的已跟踪账号切到指定路径。如果想保留现值并结束管理，请声明 `login_shell(nil)`。
- 同一账号声明 `nologin: true` 时，只能使用 `login_shell(nil)` 解除管理。

## `systemd` 与变更动作 {#systemd-与变更动作}

### 自定义服务和定时任务 {#tasks}

```ruby
dsl 2
service :collector, command: ["/opt/lab/collector", "--format", "json"], enabled: true

account "backup", keep_user_services: true
for_user "backup" do
  schedule :archive, command: ["/opt/lab/archive"], every: :daily
end
```

命令用非空参数数组，首项是目标机上可执行程序的绝对路径。服务须明确设置 `enabled:`。定时任务可用 `:hourly`、`:daily` 或 `:weekly`，默认启用。Arch 使用每个作用域自己的管理器，创建 `dotm-<名称>.service`，并为周期任务追加启用 `.timer`。准备移除时先应用 `enabled: false`，再删除声明并核对撤回文件。

### `systemd` 命名空间与块语法

新版配置在 module 内使用本节的原生 systemd 入口与变更动作。无版本标记的主机与 feature 也可以直接调用。

所有 systemd 声明都统一放在 `systemd` 命名空间下，支持两种等价写法：

1. **单条点号调用**：适合零星几条声明，直接写 `systemd.enable`、`systemd.service`、`systemd.dropin` 等。
2. **按作用域分组块**：适合同时管理多个同作用域单元，避免重复写 `scope: :system`：

```ruby
systemd scope: :system do
  service "worker.service", enabled: true do
    description "后台任务处理器 (#{host_id})"
    type "simple"
    after "network-online.target"
    working_directory "/opt/worker"
    sysuser "worker"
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

  enable "nginx.service", "sshd.service"
  disable "bluetooth.service", priority: :default
end
```

示例用 `sysuser` 为 `worker.service` 创建专用系统账号。账号由软件包或管理员提供时，可用 `user` 和 `group` 指定已有身份。[服务运行身份](#service-users)

在 `systemd` 块以及 `service` / `timer` / `mount` / `automount` / `dropin` / `tmpfiles` 块内，均可以直接访问 `host_id`、`target_user`、`params` 和 `default` / `force` / `first` / `last`。

### `systemd.service`、`systemd.timer` 与 `systemd.dropin`

- `systemd.service(name, scope: ..., enabled: ...) { ... }`：定义完整 `.service`，必须声明 `exec_start`。支持一等字段：
  - `[Unit]`：`description`（自动转义 `%` → `%%`）、`after`、`wants`、`requires`（单 unit 名或数组）
  - `[Service]`：`type`（`simple`/`exec`/`forking`/`oneshot`/`dbus`/`notify`/`notify-reload`/`idle`）、`working_directory`、`user` / `group` / `dynamic_user` / `sysuser`（仅限 `:system`）、`exec_start`（绝对路径与参数数组，按字面值转义）、`restart`、`restart_sec`
  - 专用环境：`env("KEY" => "VAL", ...)`（等价于同作用域的 `systemd.env`，不可在 drop-in 中使用）
  - `[Install]`：`wanted_by`（单个 `.target` 或数组）
  - 受控逃生舱：`unit({...})`、`service({...})`、`install({...})`（保留 `%` specifier 原样）
- `systemd.timer(name, scope: ..., enabled: ...) { ... }`：定义完整 `.timer`，必须至少声明一个触发条件（`on_calendar`、`on_boot_sec`、`on_startup_sec`、`on_active_sec`、`on_unit_active_sec`、`on_unit_inactive_sec` 或 `timer` 逃生舱中的 `OnClockChange`/`OnTimezoneChange`），支持 `accuracy_sec`、`randomized_delay_sec`、`persistent`、`wake_system`、`target_unit`（写入 `[Timer] Unit=`）、`after`/`wants`/`requires`、`wanted_by` 及 `unit`/`timer`/`install` 逃生舱。
- `systemd.dropin(name, fragment, scope: ...) { ... }`：支持 `service`、`timer`、`socket`、`path`、`target`、`slice`、`mount`、`automount`、`swap` 九种单元类型，在 `<unit>.d/` 下写入具名 `.conf`。设置 `exec_start` 或定时器触发器时会自动先输出 `Key=` 清除原值；支持匹配后缀的逃生舱（`socket`/`path`/`slice`/`mount`/`automount`/`swap`）。
- 可选 `enabled: true / false`（支持 `default(...)` / `force(...)`）等价于同时声明同作用域的 `systemd.enable` / `systemd.disable`。

### 系统服务的运行身份 {#service-users}

`dynamic_user true` 让 systemd 在服务运行期间管理临时用户和组。可同时用 `user` 指定名称。systemd 会复用同名静态身份。`dynamic_user false` 写入 `DynamicUser=no`，可覆盖其他片段中的动态用户设置。

`sysuser "worker"` 为服务指定静态运行账号和同名主组。`plan` 显示创建计划，`apply` 在处理依赖该账号的文件和服务之前执行创建。名称支持 1 到 31 个 ASCII 字母、数字、下划线或连字符，须以字母或下划线开头，且不能是 `root` 或 `nobody`。同一个块中只写 `sysuser`，它已经设置 `User=`、`Group=` 和 `DynamicUser=no`。普通 `user` 和 `group` 指定已有身份。

两个字段均适用于系统级 `.service` drop-in。例如为已有的 `worker.service` 指定专用静态账号：

```ruby
systemd.dropin "worker.service", "50-user.conf", scope: :system do
  sysuser "worker"
end
```

多个服务可以声明同名 `sysuser`，由 dotm 统一管理一份 `/etc/sysusers.d/dotm-<名称>.conf`。已有同名身份必须满足本地系统账号和组的条件，同名 `account` 声明会报错。最后一条声明撤回后，片段进入删除候选，已创建的账号和组继续保留。[配置示例](./examples.md#systemd-service-users) · [服务运行身份规范](https://github.com/xingjianxu/dotm/blob/master/docs/spec/system-resources.md#service-users)

### `systemd.enable`、`systemd.disable` 与 `systemd.env`

```ruby
systemd.enable(*names, scope: nil, priority: nil, refuse_if_active: nil, restart_on: nil, reload_on: nil, try_restart_on: nil)
systemd.disable(*names, scope: nil, priority: nil)
systemd.env(name, values, scope: nil)
```

```ruby
# 一次启用多个系统服务
systemd.enable "nginx.service", "sshd.service", scope: :system

# 使用 priority: :default 或 priority: :force 参与跨层裁决
systemd.disable "bluetooth.service", scope: :system, priority: :default

# 为已有系统服务注入专用环境变量
systemd.env "backup.service",
            {
              "RUST_LOG" => "info",
              "PATH" => ["/opt/backup/bin", "/usr/bin"]
            },
            scope: :system

# 用户级定时器（有 target_user 时默认 scope: :user）
systemd.enable "backup.timer"
```

- `systemd.enable` 设置开机自启并在 `apply` 后确保运行；`systemd.disable` 关闭开机自启并在 `apply` 后确保停止。当目标用户的 systemd 用户管理器离线时，`systemd.enable` 会离线完成 `enable` 并跳过本次 `start`（报告 `skipped_offline`）。
- `refuse_if_active:` 仅用于系统级 `.service` 的 `systemd.enable`，接收其他具体服务名称组成的非空数组，例如 `systemd.enable "systemd-timesyncd.service", scope: :system, refuse_if_active: ["chronyd.service"]`。预览和应用检查这些单元，发现 `active`、`activating`、`reloading` 或 `refreshing` 时拒绝启用或启动。受保护的启动也由 systemd 检查排入任务时的活跃冲突。使用该参数的包要求目标端支持 `systemd_unit_refuse_if_active`。
- `restart_on:`、`reload_on:` 和 `try_restart_on:` 用于具体单元的 `systemd.enable`，接受单个路径字符串或非空路径数组（系统级要求绝对路径，用户级额外支持 `~/`）。当本轮 `apply` 中对应路径发生内容、类型（目录新建除外）或符号链接目标变更时，在运行状态同步完成后触发 `systemctl restart` / `reload` / `try-restart`；仅修改权限或属主不触发。同一单元可同时声明多种模式，各自独立监听；同轮多项命中时合并执行一次最强操作（`reload` < `try-restart` < `restart`）。失败或结果未知会写入待重试队列，安装期记为 `skipped_install`，离线用户管理器记为 `skipped_offline`。使用这些参数的包要求目标端支持 `systemd_unit_triggers`。
- `systemd.env` 仅适用于 `.service`，支持按变量名跨层合并与 `default`/`force`，在对应服务的 drop-in 目录生成 `60-dotm-environment.conf` 和相邻的值文件 `60-dotm-environment.env`，由 `EnvironmentFile=` 引用。`PATH` 需传入绝对路径数组（完整替换）。

> [!NOTE]
> - 修改 unit、drop-in 或用户级 `environment.d` 文件时，dotm 自动执行合并后的 `daemon-reload`。
> - **`systemd.enable` 不会在配置文件变更后自动重启已在运行的服务。** 需要配置变更后自动重载/重启，请配合 `action`。

### `systemd.mount`、`systemd.automount` 与 `systemd.tmpfiles`

```ruby
# 按绝对挂载路径自动推导 mnt-my\x2ddata.mount 并写入 Where=
unit = systemd.mount "/mnt/my-data", enabled: true do
  description "数据卷挂载"
  what "/dev/disk/by-label/data"
  type "ext4"
  options ["noatime", "nofail"]
  directory_mode 0o755
  timeout_sec "30s"
  mount "LazyUnmount" => true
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

# 用户级 tmpfiles（落盘到实际 XDG_CONFIG_HOME/user-tmpfiles.d/）
systemd.tmpfiles "user-cache.conf" do
  entry "d", "%h/.cache/my-app", mode: 0o700, age: "7d"
end
```

- `systemd.mount` 与 `systemd.automount`：首参为规范绝对路径，自动按 `systemd-escape --path` 推导 unit 名并返回；仅允许 `scope: :system`（与 `.mount`/`.automount`/`.swap` 的 `enable`/`disable`/`dropin` 一致，省略 `scope:` 时默认 `:system`，在显式 `for_user` 块内直接调用输出 `warning:`，显式 `:user` 报错）；`mount` 必须提供 `what`。
- `systemd.tmpfiles`：`name` 为合法 `.conf` 文件名，沿用常规 `scope` 推断；块内通过 `entry(type, path, mode: "-", owner: "-", group: "-", age: "-", argument: nil)` 声明至少一条 `tmpfiles.d(5)` 规则。内容变更后在启动单元前自动执行 `systemd-tmpfiles [--user] --create`。

### `action`

```ruby
action(name, watch:, command:, timeout: 120, scope: nil, on_install: :skip)
```

声明“当受管文件内容变化或确认撤回删除时自动执行的命令”：

- `watch:`：单个路径字符串或非空路径数组（系统作用域须为绝对路径，用户作用域还可使用 `~/`）。仅内容变化或确认删除时触发，纯权限/属主变更不触发。
- `command:`：非空字符串数组（不经 shell 展开；如需 shell 特性，使用 `["sh", "-c", "..."]`）。
- `scope:`：可选 `:system` 或 `:user`，省略时随当前 `target_user` 决定。`:system` 以 `root` 在 `/` 运行，`:user` 以该用户在真实家目录运行并注入受管环境变量。
- `timeout:`：单次超时秒数，默认 `120`。同一 `apply` 中多个监听文件同时变更时只合并执行一次。
- `on_install:` 接受 `:skip`（默认）或 `:run`。在 Arch LiveCD 从空白根或保留家目录重装时，`:run` 会在配置就绪后每次新安装执行一次。同一次安装重试会复用已成功的动作记录，动作须能安全重试。安装时应为动作准备离线依赖。日常 `apply` 的触发条件仍由 `watch:` 决定。

```ruby
# modules/nginx/module.rb
scope :system

file "/etc/nginx/nginx.conf", source: "nginx.conf", owner: "root", group: "root", mode: 0o644

action "reload-nginx",
       scope: :system,
       watch: "/etc/nginx/nginx.conf",
       command: ["systemctl", "reload", "nginx.service"]
```

## 环境变量与登录会话 {#环境变量与登录会话}

### `env` 与 `login_env`

dotm 用同一份声明将环境变量同步到 PAM 登录会话、systemd 用户服务与 `dotm env exec`，无需修改 `.bashrc`、`.zshrc` 或 Fish 配置。

DSL 2 主机用 `login_env :console, :ssh` 接入控制台和 SSH。也可声明 `:desktop`，Arch 目标须能唯一确认已活动或选作默认入口的 GDM、LightDM 或 SDDM。`plan` 会拒绝未确认的入口及非标准 PAM 会话栈。需要指定白名单服务名时，在 DSL 2 系统 module 中调用字符串形式。

```ruby
# hosts/lab.rb
dsl 2
default_user "alice"

# 登录场景在主机入口顶层声明
login_env :console, :ssh

# 系统级默认环境变量
env "EDITOR", "vim", scope: :system
env "PATH", prepend: "/opt/lab/bin", scope: :system

# 用户级覆盖与 PATH 拼接（有 target_user 时默认 scope: :user）
env "EDITOR", "nvim"
env "PATH", prepend: [first("~/.local/bin")], append: "/opt/alice/tools"
```

- **普通变量**：`env(name, value, scope: nil)`。变量名符合 `[A-Za-z_][A-Za-z0-9_]*`，值为单行字面字符串（不做 `$HOME` 等 shell 展开）。
- **`PATH` 两种模式**：
  - **前插/后插**：`env "PATH", prepend: ..., append: ...`（单路径字符串或数组均可，支持 `first(...)` / `last(...)` 排序），允许多个 feature/module 协作贡献目录片段。
  - **完整替换**：`env "PATH", ["/opt/lab/bin", "/usr/bin"]`。
  - 用户级前插、后插支持 `~/.local/bin` 等路径，由目标机按账号的实际家目录展开。其余目录项使用绝对路径。所有目录项均不能含冒号。
- 旧版主机顶层用字符串指定 Arch 白名单 PAM 服务，例如 `login_env "login", "sshd"`，支持变参或数组。DSL 2 主机顶层采用场景 Symbol。
- **立即验证**：使用 `dotm env exec -- printenv` 或 `dotm env exec -- <程序> [参数...]` 在已部署环境中直接启动程序。

## 敏感配置与密钥授权 {#敏感配置与密钥授权}

在主机、feature、module、`include_file` 加载的拆分文件和 ERB 模板中使用 `secret(...)`。直接写入的相对路径从调用所在的文件目录解析。传给单元或模板的路径，包括内置模块的密文参数，按首次传入的工作区声明文件目录解析。使用 `@/` 时从工作区根目录解析。

```ruby
# hosts/lab.rb

dsl 2
default_user "alice"
file "~/.config/backup/token", content: secret("backup.token.age"), mode: 0o600
file "~/.config/shared.key", content: secret("shared.key.age"), mode: 0o600
```

- `params[:path]` 或嵌套数组、映射中的路径原样转发时保留来源，`module_output` 和模板局部变量亦可传递。默认值以定义默认值的文件为基准。若路径字符串经拼接重新生成，则以首次传入该新路径的声明或直接调用 `secret(...)` 的文件为基准。
- `secret(path, format: :raw)` 返回不透明的敏感占位对象，可直接传给 `content:`、`concat(...)` 或 ERB `<%= ... %>`。使用 `format: :json_string` 时也可作为 [JSON 值](#json-content)。调用 `.strip`、`+` 或使用普通 Ruby 字符串插值会报错。规范化到同一工作区路径的引用共用一份密文。写入文件时默认的 `format: :raw` 保留全部解密字节。

### 在 JSON 和 TOML 中插入敏感项 {#json-string-secret}

`format: :json_string` 在目标端检查解密内容为有效 UTF-8，移除尾随的 `\r` 和 `\n`，按 JSON 规则转义后写出含双引号的字符串。把占位符直接放在值的位置，例如在主机入口中写入以下配置。

```ruby
file "/etc/example.json",
     content: concat('{"token": ', secret("example.token.age", format: :json_string), "}\n"),
     owner: "root", group: "root", mode: 0o600
```

同一个值也可写在 ERB 模板中。

```erb
{"token": <%= secret("example.token.age", format: :json_string) %>}
```

占位符已包含 JSON 字符串所需的双引号。无效 UTF-8 会阻止目标写入，预览与格式错误均隐藏明文。使用此格式的包需要目标端支持 `secret_format` 能力。[Xray 模块示例](./builtin/modules/network/xray.md)

使用 `format: :toml_string` 也会检查 UTF-8、移除尾随 CR/LF，再生成 TOML 基本字符串值。例如 `concat('token = ', secret('example.token.age', format: :toml_string), "\n")`。该格式要求目标端支持 `secret_format_toml_string`。 [EasyTier 模块示例](./builtin/modules/network/easytier.md)

### 在 URL 用户信息中插入敏感项

`format: :url_userinfo` 在目标端解密后验证 UTF-8、去除尾随 CR/LF，并将 URL 用户名或密码组件按 RFC 3986 百分号编码。空内容或控制字符会阻止写入。编码结果可以直接拼入 `concat(...)` 或 ERB。使用此格式的包要求目标端支持 `secret_format_url_userinfo`。 [Git 凭据示例](./builtin/modules/dev/git.md)

### 在 NetworkManager keyfile 中插入 Wi-Fi 密钥 {#nm-psk-secret}

`format: :nm_psk` 去除尾随 CR/LF，接受 8–63 字节的可打印 ASCII 口令或 64 字节十六进制密钥。目标端将每个空格转为 `\s`、每个反斜杠转为 `\\`。使用 `concat("psk=", secret("wifi.home.age", format: :nm_psk), "\n")`，将编码结果直接放到 `psk=` 后。使用此格式的包要求目标端支持 `secret_format_nm_psk`。[NetworkManager Wi-Fi 示例](./builtin/modules/network/networkmanager.md)

### 在 PPP 配置中插入敏感项 {#ppp-word-secret}

`format: :ppp_word` 去除尾随 CR/LF，接受 1–255 字节且没有控制字符的 UTF-8 文本，并按 PPP 语法转义成一个带双引号的配置词。可用 `concat("password ", secret("broadband.password.age", format: :ppp_word), "\n")` 写入 `password` 的值。占位符已经包含外层双引号。使用此格式的包要求目标端支持 `secret_format_ppp_word`。[PPPoE 模块示例](./builtin/modules/network/pppoe.md)

完整流程、密文路径和换钥步骤见 [敏感配置与密钥管理](./secrets.md)。

## 优先级与排序修饰符 {#优先级与排序修饰符}

在合并多处声明时，可用四个自然命名的修饰符微调优先级或 `PATH` 顺序（详见 [核心机制与安全保护](./how-it-works.md#多处声明同一资源合并与优先级规则)）：

```ruby
# 提供兜底内容，同时强制锁定权限为 0600
file "~/.config/app.conf",
     content: default("mode=basic\n"),
     mode: force(0o600)

# 控制 PATH 中目录的先后顺序（first 组 → 普通组 → last 组）
env "PATH",
    prepend: [first("/opt/override/bin"), "/opt/tools/bin"],
    append: last("/opt/fallback/bin")
```

原生单元也支持启停优先级。例如在 module 中用 `systemd.disable "bluetooth.service", scope: :system, priority: :default`，或在 `systemd.service` 中传入 `enabled: force(true)`。

## 常见误区与推荐写法 {#常见误区与推荐写法}

| 误区写法 | 问题原因 | 推荐写法 |
| --- | --- | --- |
| 在 `default_user "alice"` 之后直接写 `file "/etc/nginx/nginx.conf", source: "nginx.conf"`（未写 `owner:`/`group:`） | 新建文件会继承 `target_user = "alice"` 作为默认属主 | 用 `for_system { file "/etc/nginx/nginx.conf", source: "nginx.conf" }` 或显式指定 `owner: "root", group: "root"` |
| `"TOKEN=#{secret('app.token.age')}\n"` | 对不透明占位对象做字符串插值会在构建期报错 | `concat("TOKEN=", secret("app.token.age"), "\n")` 或在 ERB 中写 `TOKEN=<%= secret("app.token.age") %>` |
| `instance_eval(File.read("common/a.rb"))` | 绕过 DSL 读取，静默破坏配置包缓存复用 | `include_file "common/a.rb"` |
| 在新版主机入口直接写 `systemd.enable "nginx.service"` | 应用自带的单元由具体软件的 module 管理 | 将启停、配置和变更动作一同放进 [Nginx module](./examples.md#nginx-module) |
| 在新版主机入口写 `packages "curl"` | 顶层软件需求用逻辑 Symbol | `packages :http_client` |

想看更底层的边界条件与规范定义，可查阅项目规范：[声明与合并](https://github.com/xingjianxu/dotm/blob/master/docs/spec/declarations.md)、[软件包与 systemd](https://github.com/xingjianxu/dotm/blob/master/docs/spec/system-resources.md)、[环境变量](https://github.com/xingjianxu/dotm/blob/master/docs/spec/environment.md)。

## 动态输入与构建缓存

当配置依赖求值时刻或随机数时，常用的 `Time.now`、`Time.new`、`rand`、`Random.rand` 和 `Random.new.rand` 会触发下次重新求值。追踪无法覆盖任意 Ruby 扩展。在依赖其他动态数据的主机、feature 或 module 中调用 `disable_cache!`，即可让当前主机下次重新求值。生成的包仍可保存，静态配置无需调用。

求值器随 dotm 可执行文件一起交付。发起端只需准备系统 Ruby 和 ERB。构建错误中的路径和行号对应你的声明、模板或被引用的内置单元。可从主机入口沿错误中列出的调用位置查找来源。
