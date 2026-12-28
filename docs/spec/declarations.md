# Ruby 声明、module、模板与资源合并

新建工作区使用 `dsl 2`。无标记主机保留原有声明语义。两版共用资源、作用域、模板、模块合并和输出调度。新版主机与 feature 的公开入口按[顶层 DSL 规则](top-level-dsl.md#surface)限定，操作步骤见[迁移边界](top-level-dsl.md#migration)。

在新版中，`packages` 使用逻辑 Symbol，`default_user` 不产生免密授权。显式授权写作 `account "alice", admin: :passwordless`。具体包清单、原生服务和动作、登录 shell 等资源声明仅在 module 内可用。下文中旧账号参数和原生系统入口描述无标记主机或对应 module 的行为。

<a id="ruby"></a>

## Ruby 声明、feature 与模板

主机也可用独立的[磁盘 DSL](disks.md#disk-dsl)声明分区、挂载和快照。普通构建和安装产物生成都会求值磁盘声明。普通构建记录磁盘身份与挂载元数据，不执行分区。

新版使用 `boot { kernel :standard }`。无标记主机入口可声明一次 `boot bootloader: :systemd_boot`，供安装器和后续 `dotm plan`、`dotm apply` 使用。省略时，安装使用默认的 `linux` 内核和空启动参数。`kernels:` 默认为 `[:linux]`，接受非空且不重复的 `:linux`、`:linux_lts`、`:linux_zen`、`:linux_hardened` 列表，首项作为默认启动项。`kernel_params:` 默认为空数组，各项是单个 `key` 或 `key=value` 字符串，按声明顺序应用到各菜单项。每项计入一个分隔空格，合计至多 1536 字节，包含根参数的完整命令行至多 2047 字节。保留 `root`、`rootflags`、`rootfstype`、`ro`、`rw` 和 `initrd` 供引导方案使用。参见[原生 systemd-boot 生命周期](install-boot.md#native-systemd-boot)。

### 主机与功能组合

```ruby
# hosts/lab/host.rb
default_user "alice"
packages "firefox"
aur_packages "visual-studio-code-bin"
use_feature "development", git_email: "alice@example.org"

account "backup", linger: true
for_user "backup" do
  use_feature "backup-client", endpoint: "https://backup.example.org"
end

for_system do
  use_feature "nginx"
  file "/etc/sysctl.d/99-custom.conf", content: "vm.swappiness = 10\n", mode: 0o644
end

# 本机专用文件也可以直接声明
file "~/.config/editor/init.lua", source: "lab-init.lua"
```

```ruby
# features/development/feature.rb
param :git_email, required: true
use_feature "git", email: params[:git_email]
use_feature "editor"
```

主机和 feature 通过 `use_feature "名称", 参数: 值` 启用 feature。feature 可以定义参数及其默认值。每次启用都按当次参数和目标用户独立展开。子 feature 默认沿用当前目标用户，父 feature 可以向其传参。只有在**当前调用路径**上再次进入同一 feature 才报循环引用错误，并列出相关调用位置。其他分支再次启用相同 feature 属于正常复用。

<a id="feature-module-options"></a>

#### 对外开放 module 参数

<!-- #region feature-module-options -->

工作区和内置 feature 都按调用方需要选择公开哪些参数。只开放少数选项时，用具名参数表达用途。例如，`param :git_editor, default: "vim"` 为 feature 约定默认编辑器，再用 `use_module "dev/git", editor: params[:git_editor]` 将它传给 Git。

要开放某个 module 的全部公开参数，用组件名声明一个默认为空 Hash 的 feature 参数，并在 `use_module` 中用 `**` 转发。下面的 `git:` 接受 `dev/git` 的公开参数：

```ruby
# features/development.rb
scope :user
param :git, default: {}
use_module "dev/git", **params[:git]

# hosts/lab.rb
default_user "alice"
use_feature "development", git: { editor: "hx", default_branch: "main" }
```

主机省略 `git:` 时，feature 仍启用 `dev/git`。空 Hash 不提供任何参数，所有调用方都省略的选项沿用 module 的默认值。

仅一台主机需要调整 module 时，可在主机入口直接写 `use_module "dev/git", editor: "nvim"`。同一主机、同一目标用户对 `dev/git` 的引用合并为一个实例。此例中编辑器变为 `nvim`，默认分支仍为 `main`。多个 feature 给出冲突值时，也由主机显式指定取值。

<!-- #endregion feature-module-options -->

整组开放时，feature 文档须写明参数对应的 module，并链接其参数说明，例如 [`dev/git` 参数](dev/git.md#参数与逃生舱)。合并多个调用的细则见 [module 参数合并规则](#modules)。

通过具名参数或 `**` 转发密文路径时，直接转发的参数保留首次传入时的来源，包括嵌套数组或映射中的路径。见[密文路径与来源](secrets.md#secret-paths)。

#### 上下文与作用域规则

| 语法 | 作用 |
| --- | --- |
| `default_user "alice", nopasswd: true, password_hash: "$6$..."` | 仅可在主机入口顶层独立调用，不接受块、条件、循环或拆分文件中的调用。可多次设置，为后续声明设置默认目标用户，同时作为 `aur_user` 回退值。最终默认用户通过 `account` 创建或复用，省略 `nopasswd:` 时默认免密 sudo；`password_hash:` 与 SSH 密钥参数由底层 `account` 处理。 [用户 SSH 密钥](system-resources.md#account-ssh)[账号规则](system-resources.md#账号免密-sudo) |
| `for_user("bob") { ... }` | 在块内临时切换 `target_user` 为 `"bob"`，退出块后恢复原有上下文。 |
| `for_system { ... }` | 与 `for_user` 对称，在块内临时将 `target_user` 置为 `nil`（系统上下文），退出块后恢复原有上下文；可与 `for_user` 任意嵌套。 |
| `scope :system` / `scope :user` | 仅可在 `module` 或 `feature` 入口顶层静态声明一次，用于声明该配置单元的固有作用域。`scope :system` 的单元无论当前是否设置了 `default_user`，均自动在系统上下文（`target_user == nil`）求值并合并到系统实例，无需外层包裹 `for_system`；若直接写在显式 `for_user` 块内，仍按系统作用域执行并在标准错误输出 `warning:` 提示。`scope :user` 的单元要求调用处存在目标用户，否则在构建阶段报错并指出调用与声明位置。 |
| `scope: :system` / `scope: :user` | 统一适用于 `env`、`action` 与 `systemd`。省略时若存在 `target_user` 则推断为 `:user`，否则为 `:system`（`systemd.mount`、`systemd.automount` 及 `.mount`/`.automount`/`.swap` 单元省略 `scope:` 时默认且仅限 `:system`）。 |

只接收参数的声明（如 `default_user`、`use_module`、`use_feature`、`include_file`、`file`、`account`）拒绝附带 Ruby 块。临时指定作用域请使用 `for_user` 或 `for_system`。

<a id="modules"></a>

### 可复用的 module

host 和 feature 可用 `use_module "@/名称", 参数: 值` 启用工作区模块，或用裸名启用内置模块。一个 module 可以被多个 host、feature 和 module 共用。dotm 按解析后的 module、主机和目标用户收集引用，每个实例执行一次。没有目标用户的引用属于独立的系统上下文。引用在调用时记录当前用户和参数值。

```ruby
# hosts/laptop.rb
default_user "alice"
use_feature "development"
use_feature "operations"
use_module "@/git", editor: "hx"

# features/development.rb
use_module "@/git", email: "alice@example.org", editor: "nvim", aliases: { st: "status" }

# features/operations.rb
use_module "@/git", editor: "vim", aliases: { lg: "log --oneline" }

# modules/git.rb
param :email, required: true
param :editor, default: "vim"
param :aliases, merge: :by_key, default: {}
packages "git"
file "~/.gitconfig", content: template("gitconfig.erb")
```

最终邮箱为 `alice@example.org`，编辑器为 `hx`，两个别名都生效。参数合并与 feature 启用顺序无关。

- 按参数名汇总所有引用。互补声明并存，相同值合并。一个参数收到多个不同值时，host 可用自己的 `use_module` 明确取值。host 的两个不同值也构成冲突。无法裁决时，构建报告 module、参数和有关调用位置。
- `merge: :set` 用于无序列表。参数可为单个字符串、Symbol、Integer 或同类型非空数组，按类型保留、去重并排序，`nil` 单独保留。先选主机裁决层，再比较该层的规范化集合。不同集合仍然冲突，不求并集。未标记的有序列表继续按顺序比较。
- `merge: :by_key` 按映射的第一层键合并，键可为字符串或符号。host 只裁决显式设置的键。列表和嵌套值按整体比较。传入参数可用普通 Ruby 字符串、符号、数值、布尔值、列表、映射及 `nil`。
- 所有调用方都省略参数时才使用默认值。dotm 在汇总后检查必填、未知参数和可选 `values:` 白名单。显式传入 `nil` 属于提供了值，可通过 `param_provided?(:name)` 区分“未传入（包括回退到默认值）”与“显式传入（包括显式传入 `nil`）”。
- 在 module 入口顶层用字面名称引用依赖，例如 `use_module "@/git", editor: params[:editor]`。参数表达式可以用 Ruby 计算。构建先检查依赖图，报告循环上的文件和行号，并在执行被引用 module 前汇总所有调用方传入的参数。用户级或未限定作用域的 module 可以依赖 `scope :system` 的 module（依赖节点自动归入该主机的唯一系统实例）；`scope :system` 的 module 依赖 `scope :user` 的 module 会在构建阶段报错。module 内的条件引用、动态依赖名称、非顶层 `scope` 声明和调用 `use_feature` 会报错。

#### 模块输出（`output` 与 `module_output`）

模块可在执行体中用 `output :name, value` 导出派生只读值（例如按参数生成的运行时文件路径），供其他模块在 `use_module` 参数中通过 `module_output(module_name, :name, user: nil)` 引用，避免在主机或上下游配置中手动硬编码同一派生值。

- **导出规则**：`output` 仅在 module 求值上下文内可用，在主机入口或 `feature` 中调用报错。名称为匹配 `\A[a-z][a-z0-9_]{0,63}\z` 的小写 Symbol，同一模块实例内禁止重复导出同名键。导出值会执行深拷贝快照，仅允许普通不可变数据（`String`、`Symbol`、`Integer`、有限 `Float`、`true`/`false`/`nil` 及无环 `Array`/`Hash`），禁止导出 `secret(...)` 等不透明敏感内容、`default`/`force` 修饰器或 `module_output` 引用。
- **引用规则**：`module_output(module_name, key, user: nil)` 在调用处捕获位置并即时校验模块名、键名与作用域：目标为 `scope :system` 模块时自动指向主机唯一系统实例（显式传非 `nil` 的 `user:` 会报错）；目标为 `scope :user` 模块时取显式 `user:` 或当前 `target_user`（两者皆空时报错）。返回值是不可变引用占位对象，支持嵌套在 `Array`/`Hash` 中及经 `use_feature` 透传给 `use_module`，但**禁止**用作 `Hash` 键、字符串插值/拼接、或直接传入 `file`/`systemd`/ERB 模板/`json_content`。
- **调度与合并**：发起端按静态调用边（父 → 子）和输出依赖边（生产者 → 消费者）做动态就绪拓扑排序，与 `use_module` 书写顺序无关。所有静态调用方完成后再收集该实例的输出依赖，同一生产者只计一次。并列就绪时沿用静态依赖图的逆后序优先级。混合环逐边标注用户、引用位置和输出名或模块调用。进入消费者模块前，所有活跃调用参数中的 `module_output` 会先解包为生产者导出的真实值，再执行参数合并、冲突裁决、`merge: :set` / `merge: :by_key` 及 `values:` 校验。字面值与引用解包后相等时可正常合并。
- **错误与缓存**：生产者未启用、未导出指定键、自引用或跨调用/输出混合成环均在构建期报错并给出位置。全流程纯内存计算，保持 `inputs.reusable == true` 且目标端配置包格式不变。

<a id="core-dsl-helpers"></a>

### 参数校验与 JSON 渲染辅助

`param` 与 `param_provided?` 用于 `feature` 和 `module`；`validate` 与 `json_content` 同时适用于主机入口、`feature` 和 `module`（保持构建缓存 `reusable: true`，除非显式触发无工具降级）：

- **`param(name, required: false, default: ..., merge: nil, values: ..., type: ...)`**：`values:` 可选传入非空白名单数组，按 `eql?` 严格类型相等校验最终取值是否属于白名单；不匹配时报错并列出允许值。
- 参数名只由 `param` 登记。修改 `params` 不改变已声明键、重复声明检查和传入状态。显式 `type:` 支持 `:bool`、`:port`（1 至 65535）、`:integer`、`:string`，不做隐式转换。可选参数无值且无默认值时保留 nil，显式 nil 和默认值均须通过类型检查。整数、端口和字符串可与 `merge: :set` 组合，类型约束逐项应用，`values:` 始终校验最终值。`type:` 不与 `merge: :by_key` 组合。
- `default:` 是普通 Ruby 表达式。需要延迟读取文件或登记端口时可以写 `param(:text) { resource_text("optional.txt") }`。块与 `default:` 互斥。仅在没有调用方提供该键时，在当前声明上下文计算一次。显式 nil 跳过块。资源读取、密文来源和缓存规则与直接调用相同。
- **`param_provided?(name)`**：查询已声明参数 `name`（Symbol）是否由调用方显式传入（包含显式传 `nil`；所有调用方均省略而使用默认值或 `nil` 时返回 `false`）。对 `module` 而言，任一调用方显式传入即返回 `true`；对 `feature` 而言，当次调用显式传入即返回 `true`。查询未声明的参数名会在构建阶段报错。在 ERB 模板、`systemd` 和 `networks` 块中同样可用。
- **`validate` 校验命名空间**：
  - `validate.port(value, label)`：校验 `1..65535` 整数。
  - `validate.ip(value, label)`：校验 `IPAddr` 可解析的纯 IPv4/IPv6 字面量（禁止空白、控制字符、`/`、`%` 与方括号 `[]`）。
  - `validate.hostname(value, label)`：校验单个纯主机名/域名（同 `validate.domain`）或合法裸 IPv6 地址（同 `validate.ip`），拒绝端口、注释标记与空白/分隔符。
  - `validate.domain(value, label)`：校验点分 ASCII 域名。
  - `validate.unix_name(value, label)`：校验 `\A[a-z_][a-z0-9_-]*\$?\z`。
  - `validate.secret_name(value, label)`：校验 `.age` 密文引用路径，支持相对路径与工作区根目录前缀 `@/`。
  - `validate.bool(value, label)`：校验严格布尔值 `true` 或 `false`。
  - `validate.enum(value, allowed, label)`：按 `eql?` 严格校验取值属于 `allowed` 非空数组。
  - `validate.list(value, label, allow_single: false, allow_empty: false, uniq: true) { |item, item_label| ... }`：按需接受单个值或数组，逐项执行块内校验并可选按首次出现去重。
  - `validate.mapping(value, allowed_keys, label, required: [])`：校验 String/Symbol 键映射，符号化键名，拒绝未知键并检查必填键。
  - `validate.keyed_entries(hash, label, case_insensitive: true)`：校验 `merge: :by_key` 汇总后的映射，拒绝大小写变体或 String/Symbol 归一化后的重名键。
  - `validate.openssh_public_key(value, label)`：校验单行非证书 OpenSSH 公钥（禁止 `\r`/`\n`/`\0` 与 `*-cert-v01@openssh.com`）。发起端存在 `ssh-keygen` 时优先执行 `ssh-keygen -l -f -` 校验（支持当前 OpenSSH 的全部非证书公钥类型，保持 `reusable: true`）；缺少 `ssh-keygen` 时自动降级为纯 Ruby 标准库严格校验（覆盖 `ssh-ed25519`、`ssh-rsa`、`ssh-dss`、`ecdsa-sha2-nistp256/384/521` 及对应 `sk-*` 的规范 Base64、RFC 4253/8709 wire-format 与 ECDSA 曲线方程校验），并将当次构建标记为 `reusable: false`。
  - `validate.extra_lines(value, label = "extra_config")`：校验行式文本逃生舱（`nil` 返回 `[]`，接受 `String` 或 `Array<String>`，禁止所有 Unicode 控制字符，仅允许 `\t` 以及字符串输入中的 `\n`），返回行数组。
  - `validate.extra_json(value, label = "extra_config")`：校验结构化 JSON 逃生舱（顶层键检测重复并跳过 `nil` tombstone，递归校验键为 String/Symbol 且值为 JSON 兼容标量/有限浮点数/数组/映射，最大嵌套深度 64 层，键统一转为 String）。
- **`json_content(object, merge: nil)`**：将 Ruby 对象渲染为 2 空格缩进、末尾带换行的确定性 JSON 文本（最大嵌套深度 64 层）。传入 `merge:` 时将映射递归深合并到 `object`（Hash 递归合并、数组与标量整体替换）。对象值中可直接内嵌 `secret(..., format: :json_string)` 占位对象（传入 `:raw` 会报错），包含敏感占位时返回不透明拼接片段供 `file(..., content: ...)` 使用。

<a id="ports"></a>

### 统一端口表（`port`、`ports` 与 `ports.rb`）

每台逻辑主机有一张按名称索引的端口表。名称须为小写 Symbol，长 1 至 64 个字符，匹配 `\A[a-z][a-z0-9_]*\z`。值可以是 `1..65535` 内的整数或非空整数数组。数组去重、升序排列，即使只有一项也保留数组类型。比较声明时按端口集合判断，`22` 和 `[22]` 等价。仅 `reserve:` 另接受有界非空整数 Range，半开区间先转为闭区间，再检查两端及顺序。例如 `15888...15900` 规范化为 `15888..15899`。

| 形态 | 调用 | 返回值及其对当前主机的影响 |
| --- | --- | --- |
| 读取 | `port(:sshd)` 或 `port(:sshd, host: "build")` | 返回整数或升序数组，保留范围读作数组。读取不激活占用。本机查不到名称时求值失败，跨主机查找范围见下文。 |
| 覆写 | `port :sshd, 2222` | 设置并返回规范化值。仅允许在仓库根目录 `ports.rb`、主机入口及其直接加载的 `include_file` 中调用。单独覆写不占用端口。 |
| 默认 | `port(:sshd, default: 22)` | 激活本机占用，返回生效值。更高层覆写可裁决不同的默认值，否则多个生效声明的默认集合须一致。 |
| 固定 | `port(:smb, fixed: 445)` | 激活固定占用并返回规范化值。同名固定声明及生效覆写的集合须与固定值一致。 |
| 保留 | `port(:easytier_rpc, reserve: 15888..15899)` | 激活保留占用，返回规范化的整数、数组或闭区间。同名保留声明的集合须一致，任何同名覆写都会报错。 |
| 显式占用 | `port(:sshd, claim: actual_ports)` | 按传入值登记服务实际监听的端口并返回规范化值。若与生效覆写或本机此前读取的集合不同，立即报错，指出双方来源。 |

位置值与 `host:`、`default:`、`fixed:`、`reserve:`、`claim:` 互斥。主机、feature 和 module 均可读取或登记占用。`shared:` 仅可与 `default:`、`fixed:` 或 `claim:` 同用，值须为 `true` 或 `false`，默认为 `false`。

#### 仓库端口表与覆写优先级

可选的根目录 `ports.rb` 支持单项覆写、批量覆写和 `for_host`。同名端口按**主机入口 > `ports.rb` 的 `for_host` > `ports.rb` 全局 > `default:`** 取值。同层同集合可以重复声明，异值报错并列出两个文件位置。同一主机的多个 `for_host` 块合并，块不能嵌套。

```ruby
# ports.rb
port :sshd, 22
ports metrics: 9100, app_api: [8080, 8081]

for_host "build" do
  ports do
    port :sshd, 2222
    ports metrics: 9200
  end
end
```

`ports k: v, ...` 将每一项作为 `port(k, v)` 覆写。`ports do ... end` 的块内支持 `port(name, value)` 和关键字形式的 `ports`。两种批量形式二选一，作用域与单项覆写相同，feature 和 module 均不能覆写。

`port(:sshd, host: "build")` 的 `host:` 是非空逻辑主机名字符串，须排除 `.`、`..` 以及含斜杠或 NUL 的名称。查询本机等同于 `port(:sshd)`。查询其他主机只读 `ports.rb`，先取该主机的 `for_host`，再取全局值。两处都没有该名称时，错误提示在根目录 `ports.rb` 定义它。另一台主机入口中的覆写、模块默认值和运行状态均不参与此次查询。

每次求值先检查根目录 `ports.rb`。文件存在时内容计入 `read_files`，缺失时路径计入 `missing_paths`，所以新增、删除或修改它都会使原构建缓存失效。使用这些 DSL 查询可保持 `inputs.reusable == true`，跨主机查询也只依赖这份仓库端口表。

#### 静态预扫、读后冻结与冲突

执行主机入口前，求值器用 Ripper 预扫顶层字面量 `port` 覆写、`ports` 批量覆写和 `include_file`（防止循环遍历）。对于顶层以字面量名称引用的 `use_module` 和 `use_feature`，求值器递归查找单元语法树内的字面量 `default:`、`fixed:` 和 `reserve:` 端口声明，包括条件分支和 `param` 默认表达式。预扫只登记候补值。因此防火墙可以先读 `port(:sshd)`，再启用 `network/sshd`。只有运行到占用声明时才激活它，未执行分支的候补值本身不会出现在清单中。

主机和多个模块共用同一端口时，应在主机或 `ports.rb` 覆写。模块参数在汇总后才生效，不能作为较早的读取来源。本机首次读取会冻结该名称的有效端口集合。已生效的绑定和覆写先于预扫候选。若 `ports.rb` 已提供值，即使主机稍后有字面量覆写，也会先读到仓库值。请把覆写放在首次读取之前。动态声明要在依赖它的读取前执行。读取后改为不同集合会报错，并标出首次读取与滞后修改的文件和行号。

模块求值结束后，发起端按整台主机的端口号检查所有已激活的名称，协议、监听地址和目标用户均不划分冲突范围。不同名称只要有一个端口号重叠即报错，诊断列出端口号、两个名称和来源。只有双方的所有占用声明均为 `shared: true` 才可共用同号端口，保留段永不可共享。仅覆写的条目标为 `defined`，不参与判重。发起端的 `Evaluation.ports` 按名称排序，记录值、状态、共享标志、生效来源与各占用位置。正常求值会检查全局冲突，`import` 检视模式跳过这一步。端口表只随发起端的求值结果导出，目标端包清单保持原格式。

ERB 模板和 `systemd` 声明块提供只读 `port(:name)` 及 `port(:name, host: "build")`。可在主机或模块中登记端口，再把查询结果用于模板或单元配置。

<a id="builtin"></a>

### 内置 module 与 feature

Arch 包将内置库安装到 `/usr/share/dotm/builtin/`，Cargo 开发构建从构建时的源码检出读取内置库。

`use_module "network/ssh"` 按完整名称查找内置库中的模块。`use_module "@/network/ssh"` 查找工作区的 `modules/network/ssh.rb` 和 `modules/network/ssh/module.rb`。两种调用都只检查所选来源。两个本地入口同时存在时报错。所有调用位置采用同一规则，包括模块依赖。

模块名由 `/` 分隔。每段须非空，且不能是 `.`、`..` 或含 NUL。开头的 `@/` 用于选择工作区。模块完整名称不得以 `@` 开头，首段 `builtin` 保留。内置与工作区同名模块拥有各自的实例。循环检测采用解析后的来源和名称。

内置模块在 `builtin/modules/<完整名称>/module.rb` 定义。发起端从磁盘准备内置库快照时递归查找入口，遇到 `module.rb` 就以所在目录为模块根目录。工作区里已定义的模块目录也属于该模块，子目录用于配套资源或拆分声明。主入口中的 `template`、`file source:` 和 `directory source:` 以模块根目录为基准。直接读取的内置资源须位于所属模块根目录内。递归目录沿用权限、链接、空目录和排除规则。

`use_feature "name"` 先查 `features/name.rb` 和 `features/name/feature.rb`，均不存在时查找内置定义。`use_feature "@/name"` 只查找工作区，缺失时报错。`use_feature "builtin/name"` 直接选择内置 feature。显式本地名与同一工作区定义的裸名共享来源和循环检测。`builtin/` 后恰有一个有效名称。内置入口为 `builtin/features/name/feature.rb`。feature 按每次调用独立展开。正式包提供 [`base`](base.md)、[`dev`](dev.md) 和 [`shell`](shell.md)。`base` 配置主机设置、主账号、Fish 和 SSH 公钥登录，并通过 [`system/base`](system/base.md) 按需安装系统监控与管理工具。`dev` 组合 Rust、JS、Git、GitHub CLI 与开发工具。新版主机的附加工具分别由 [`dev/tools`](dev/tools.md) 和 [`shell/tools`](shell/tools.md) 汇总。`shell` 通过 [`shell/fish`](shell/fish.md) 汇总 Fish 配置，并声明文本搜索、文件浏览和目录跳转工具。

只有实际引用的定义参与求值。诊断、预览和包清单记录逻辑位置（如 `builtin/modules/network/ssh/module.rb:1`）及调用位置。正式包提供 [`ai/antigravity`](ai/antigravity.md)、[`ai/codex`](ai/codex.md)、[`ai/pi`](ai/pi.md)、[`dev/gh`](dev/gh.md)、[`dev/git`](dev/git.md)、[`dev/js`](dev/js.md)、[`dev/rust`](dev/rust.md)、[`dev/tools`](dev/tools.md)、[`editor/neovim`](editor/neovim.md)、[`network/caddy`](network/caddy.md)、[`network/dae`](network/dae.md)、[`network/ddns-go`](network/ddns-go.md)、[`network/dnsmasq`](network/dnsmasq.md)、[`network/easytier`](network/easytier.md)、[`network/fail2ban`](network/fail2ban.md)、[`network/imnulogin`](network/imnulogin.md)、[`network/networkmanager`](network/networkmanager.md)、[`network/nftables`](network/nftables.md)、[`network/pppoe`](network/pppoe.md)、[`network/smbd`](network/smbd.md)、[`network/ssh`](network/ssh.md)、[`network/sshd`](network/sshd.md)、[`network/xray`](network/xray.md)、[`package-manager/arch`](package-manager/arch.md)、[`shell/fish`](shell/fish.md)、[`shell/tools`](shell/tools.md)、[`system/base`](system/base.md)、[`system/sudo`](system/sudo.md)、[`system/sysctl`](system/sysctl.md)、[`system/users`](system/users.md)、[`systemd/journald`](systemd/journald.md)、[`systemd/timesyncd`](systemd/timesyncd.md)。验收夹具仅供测试构建使用。维护内置配置单元须遵循[设计与实现原则](builtin.md)。

<a id="templates"></a>

### 普通文件与 ERB

```ruby
# features/backup-client/feature.rb
param :endpoint, required: true

directory "~/.config/backup", mode: 0o700
file "~/.config/backup/client.conf", content: template("client.conf.erb"), mode: 0o600
file "~/.local/bin/backup", source: "backup.sh", mode: 0o755
symlink "~/.local/bin/run-backup", to: "backup"
```

```erb
host = <%= host_id %>
user = <%= target_user %>
endpoint = <%= params[:endpoint] %>
token = <%= secret("backup.token.age") %>
```

`file` 最多指定 `source` 与 `content` 中的一项。只声明属性时两者均可省略。显式 `content: nil`（包括优先级修饰后的空值）在构建时拒绝，清空文件请写 `content: ""`。`validate: nil` 仍清除下层校验。资源路径须为绝对路径、`~` 或 `~/` 下的路径，不接受 `..` 分量。符号链接的 `to:` 保留相对文本。数值属主与属组须在 `0..4294967294` 范围内。发起端与目标端分别校验。

标准入口中的 `source` 与 `template(...)` 路径均以主机、feature 或 module 的同名资源目录为基准，[拆分声明](#split-files)中的 `source` 与 `template(...)` 均以声明文件所在目录为基准（入口定位见[配置仓库布局](cli.md#hosts)）；`content` 可接受普通 Ruby 计算结果、`template(name, **locals)`、单个 `secret(...)` 或 `concat(...)`。例如 `concat("token=", secret("backup.token.age"), "\n")` 可组成一行配置。单独使用 `content: secret("backup.credentials.age")` 时按解密得到的原始字节写入，适用于整份敏感文件。

`resource_text(path)` 在主机、feature 或 module 的调用处按 `template` 的资源路径规则读取 UTF-8 原文，返回普通 Ruby String。参数接受相对于该资源目录的文件路径。文件缺失、传入目录或编码非法时构建报错。换行及 ERB 标记按原文保留。工作区的读取内容参与构建指纹，内置资源随所属定义计算指纹；重新构建会检查源文件变化。读取结果可传入模块参数或用作 `file` 的 `content:`。

`workspace_resource_text(path)` 从发起端的工作区根目录读取 UTF-8 普通文件。在主机、feature 或 module 中都使用同一基准目录。路径必须相对于工作区，解析后的文件必须位于工作区内。返回原文，保留换行与 ERB 标记。文件内容参与构建指纹，复用构建前也会检查路径仍位于工作区内。

`workspace_resource_bytes(path)` 使用相同的工作区路径、符号链接和构建指纹规则，读取普通文件的原始字节，返回二进制编码的 Ruby String。可将返回值直接传给 `file(..., content:)`。

ERB 在发起端求值，可以使用条件、循环、传入的局部变量（`template("vhost.erb", domain: "a.example", port: 8080)`）和 dotm 上下文。`host_id` 是逻辑 host 名，`target_user` 是当前配置的目标账号，`params` 是当前 feature/module 的参数哈希。局部变量名不得与保留名（`host_id`、`target_user`、`params`、`param_provided?`、`validate`、`secret`、`concat`、`json_content`、`binding`）冲突。传入 `port: 8080` 时，`<%= port %>` 读取局部值，`<%= port(:sshd) %>` 仍调用只读端口查询。

`secret(...)` 在发起端返回一个不透明的占位对象，可直接放入 `<%= ... %>`、`content:`、`concat(...)` 或 `json_content(...)`（需配合 `format: :json_string`）。以上用法均由目标端解密。禁止对该占位对象调用任何字符串方法（如 `.strip`、`+`）或将其塞入普通 Ruby 字符串插值；触发时在构建阶段立即报错并指出声明位置。

`secret(path, format: :raw | :json_string | :toml_string | :url_userinfo | :nm_psk | :ppp_word)` 默认使用 `:raw`，逐字节填入解密结果。`format: :json_string` 在目标端校验 UTF-8、去除尾随的 `\r` 和 `\n`，再填入含双引号及必要转义的完整 JSON 字符串字面量。ERB 可写成 `{"token": <%= secret("app.token.age", format: :json_string) %>}`，占位符无需再加双引号。`format: :toml_string` 使用相同的 UTF-8 检查和尾随 CR/LF 处理，输出完整的 TOML 1.0 基本字符串，供 `concat(...)` 或 ERB 在值位置写入。`format: :url_userinfo` 在目标端执行同样的 UTF-8 检查和尾随 CR/LF 处理，拒绝空文本或剩余控制字符，将非 RFC 3986 非保留字符的 UTF-8 字节编码为大写 `%HH`。可用于 `concat(...)` 或 ERB 中 URL 的单个用户名或密码组件。`format: :nm_psk` 在目标端去除尾随 CR/LF，接受 8–63 字节的可打印 ASCII 口令或 64 字节十六进制密钥，再转义为 NetworkManager keyfile 的 `psk=` 值。`format: :ppp_word` 校验 UTF-8 并去除尾随 CR/LF，接受 1–255 字节且没有控制字符的文本，转义双引号和反斜杠后写为含外层双引号的单个 PPP 配置词。格式仅影响目标端渲染。

直接引用的相对路径以实际调用 `secret(...)` 的工作区 Ruby 或 ERB 文件为基准。feature、module 和模板接收并直接使用的路径参数以首次传入的工作区声明文件为基准。`@/` 显式以工作区根目录为基准。内置模块的密文参数适用同一套规则。见[密文路径与来源](secrets.md#secret-paths)。

目标路径中的 `~` 在目标端按对应账号的实际家目录展开。若既未设置 `default_user` 也不在 `for_user` 块内（或处于 `for_system` 块内），声明以 `~` 开头的目标路径必须在构建阶段报错，绝不默认展开为 `root` 家目录。`symlink` 的 `to` 按原值保留，包括相对路径。`file`、`directory`、`symlink` 仅接受显式定义的关键字参数（`mode`、`owner`、`group` 等），未知关键字与非法属性值在构建阶段立即报错。用户配置默认归目标用户；已有资源的其他未声明属性保持原样。

`file` 和 `symlink` 的 `validate:` 可指定非空字符串数组或 `nil`。首项须为以 `/` 开头且不含控制字符的程序路径，每项均不得包含 NUL，至少一个参数须精确等于 `"%s"`。目标端直接执行该程序，将每个 `"%s"` 参数替换为同目录的暂存文件或暂存链接路径，其他参数原样传递。该属性支持 `default(...)` 和 `force(...)`，生效值为 `nil` 时清除下层校验命令，省略该属性时沿用其他有效声明。[目标端落盘前校验](target.md#writes)

`file` 的 `backup: :hidden` 在预览和应用结果中隐藏旧内容。此设置独立合并，支持 `default(...)` 和 `force(...)`，可用 `backup: nil` 取消隐藏。通用文件原件保存在目标端私有目录。敏感文件仍使用 age 加密。包含该属性的包要求目标端支持 `file_hidden_backup`，包括显式传入 `nil` 的声明。[首次接管的原件](target.md#backups)

反向同步仅从已解析的生效内容声明追溯源文件。求值记录工作区中被当作 Ruby 与 ERB 求值的路径，避免把目标文件字节写入这些输入。内置模块可在发起端提供按模块名称分派的反向适配器，须限定可修改的调用位置和参数，按候选声明重新渲染并核对结果。无法证明一致时只报告差异和来源。见[反向同步受管文件](import.md#pull)。

<a id="package-config"></a>

### 内置软件包配置

`package_config(path, package:, service: nil, source: ..., content: ..., validate: ..., backup: ...)` 供内置 module 和 feature 在系统上下文声明原生软件包配置。`path` 为绝对文件路径。`package:` 必填，接受与 `packages` 相同的字面包名或 `nil`。`service:` 接受具体的 systemd `.service` 单元名、由不同单元名组成的非空数组或 `nil`，例如 `worker@main.service`。数组按字节序写入清单。此声明关联软件包，软件包安装仍使用 `packages` 或 `aur_packages`。

`source:`、`content:`、`validate:` 和 `backup:` 沿用 `file` 的规则。目标端为省略的归属和权限解析软件包配置基线，也适用于敏感内容。需要从多个服务推导时，只有各服务推导出一致的归属与权限才可继承。无法确定时用同路径的普通 `file` 显式声明所需的 `owner:`、`group:` 和 `mode:`。这些属性可以分别覆盖。保留内置文件声明并撤回某项显式覆盖时，目标端恢复该项基线。[内置配置生命周期](builtin.md#package-owned-files) · [配置包能力](bundle.md#package-config-attributes)

### 递归部署目录

```ruby
# features/editor.rb，资源取自 features/editor/nvim/
directory "~/.config/nvim", source: "nvim", owner: "alice", group: "users"
```

省略 `source:` 时，`directory` 管理目标目录自身。提供 `source:` 时，发起端按与 `file` 相同的规则定位源目录，按相对路径稳定展开隐藏文件、二进制文件、子目录、空目录和符号链接。工作树中存在的源根必须是真实目录。树内符号链接保留原始链接文本，包括失效链接和指向目录的链接。无法读取输入或遇到特殊文件时，构建报告源路径及声明位置。

构建读取当前配套树。名为 `.keep` 的零字节普通文件保留其所在目录，跳过文件部署。有内容的 `.keep` 和同名符号链接仍按各自的类型部署。

递归声明的 `mode:` 设置根目录权限。目录默认 `0755`。普通文件默认按工作树的所有者执行位映射到 Git 的 `0644` 或 `0755` 两档，带 `source:` 的声明可用 `file_mode:` 为整棵树指定统一的文件权限。显式 `owner:`、`group:` 为根和全部展开项提供归属，包括链接自身。

```ruby
directory "~/.config/app", source: "app", owner: "alice", group: "users",
          mode: 0o750, file_mode: 0o640
file "~/.config/app/private.conf", mode: 0o600
directory "~/.config/app/cache", mode: 0o700
```

展开项沿用调用处的目标用户、feature 和声明合并规则。普通递归属性作为默认值，独立的普通 `file` 或 `directory` 声明逐属性覆盖，书写顺序无关。只写文件属性时，内容仍来自配套树。显式优先级修饰符沿用合并规则。目标端逐路径预览和修复，保留目标目录中的未受管文件。[旧目录元数据的迁移方式](import.md#迁移旧目录元数据)

<a id="directory-excludes"></a>

#### 排除递归目录中的条目

```ruby
directory "~/.config/nvim", source: "nvim",
          exclude: [".git", "*.swp", "lua/local.lua", "cache/**/*.tmp"]
```

带 `source:` 的 `directory` 接受一个模式字符串或字符串数组。任何模式命中即跳过条目，命中目录即跳过整棵子树。符号链接按链接自身的名称匹配，隐藏项也参与匹配。

- 无斜杠的模式匹配任意层级的名称。含斜杠的模式从源目录根开始匹配。
- `*` 匹配同一层级内零个或多个字符，`?` 匹配一个字符。单独一段 `**` 可跨任意层级，中间的 `**` 也可匹配零层。末尾的 `/**` 匹配指定目录的后代。
- 可用反斜杠转义 `*`、`?` 和反斜杠本身。模式须为非空相对路径，每一段都须有名称或通配符，禁止 `.` 和 `..` 路径段。其他字符按字面匹配。

构建只展开这条递归声明收录的条目。对工作区资源树，仅修改被排除的配套项时可以复用已构建的包。内置资源树随所属定义一并计算摘要。排除后已接管的普通文件和链接若失去最后一条声明，进入[撤回流程](target.md#withdrawal)。

<a id="split-files"></a>

### 拆分声明文件

主机、feature 或 module 可以用内置的 `include_file` 在当前配置上下文中执行工作区内的拆分文件，保留文件路径与行号，并将读取的文件纳入构建缓存指纹（保持 `reusable: true`）。多个 feature 可各自在自己的上下文中执行同一份声明。`include_file` 拒绝越出工作区的路径及循环包含。

```ruby
# features/editor/feature.rb
include_file "common/keymaps.rb"
```

在 `common/keymaps.rb` 中，`source: "keys.conf"`、`template("keys.conf.erb")` 与 `resource_text("keys.fish")` 均以拆分文件所在目录 `common/` 为基准解析。

<a id="merge"></a>

## 声明合并与目标端判定

发起端记录声明来源、目标用户、feature 调用位置、嵌套关系、同级启用顺序和优先级。`build` 保留依赖实机信息的候选项。例如，`~/.config/editor/init.lua` 和绝对路径 `/srv/home/alice/.config/editor/init.lua` 是否为同一目标，取决于目标机上 Alice 的实际家目录。`plan` 和 `apply` 复用同一个 Rust 解析器。

1. **定位资源。** 展开目标路径，按最终路径归并文件类资源。systemd unit 还要区分系统或用户作用域及目标用户。
2. **确定类型。** 同一路径先决定是普通文件、目录还是符号链接，再仅合并最终类型的声明。主机可以将 feature 提供的文件覆盖为相对链接。
3. **独立合并属性。** 文件按内容、`mode`、`owner`、`group`、`validate`、`backup` 分别合并。`validate` 的命令数组按整体择一，`nil` 同样参与优先级与冲突判定。主机只指定新 `source` 时，可沿用 feature 的执行权限。目录按权限和归属合并。符号链接保留最终生效的链接目标。
4. **比较实机。** 得到最终期望状态后才判定新增、内容变化、属性变化、首次接管或已符合声明。敏感内容的相等性只在目标端判定。

```ruby
# 优先级与排序修饰符语法示意
file "~/.config/app.conf", content: default("mode=basic\n"), mode: force(0o600)
env "PATH", prepend: [first("/opt/override/bin"), "/opt/tools/bin"], append: last("/opt/fallback/bin")
```

| 规则 | 具体语义 |
|---|---|
| 普通优先级 | 主机直接声明优先于 feature，feature 直接声明优先于 module。父 feature 优先于其子 feature，同级 feature 以后启用者优先。不同 module 实例之间同级，同一属性的值相同则保留来源，值不同则需要主机直接声明该属性。 |
| `default` | 提供兜底值；有普通声明或强制声明时由后两者决定。 |
| `force` | 可跨层覆盖普通值和默认值。对同一属性的多个强制值，最终值相同则合并并保留来源，值不同则报错，主机也无例外。两个强制声明要求不同资源类型同样报错。 |
| `first`、`last` | 控制有序可合并列表（第一版即 `PATH` 的 `prepend` 与 `append` 目录列表）中条目的先后。排序分为“前置组（`first`）→ 普通组 → 后置组（`last`）”，同一排序组内保持原有声明的相对顺序并按首次出现去重。官方包与 AUR 包仍各自取无序并集，普通文件内容按整体择一。 |

目标端先适用属性与资源类型的优先级，再检查同级 module 的普通值。当最终取值来自 module 的 `default` 时，同级模块也须按相同规则合并等值来源、拒绝异值，含递归树默认属性。更高优先级已裁决时无需检查下层默认值。对同一 module 实例的同一属性，后声明的同优先级值生效。软件包并集、PATH 的目录片段和动作定义等遵循各自的资源规则。

预览冲突时列出目标、发生冲突的属性及有关 Ruby 文件和行号。目标路径原本为非空目录且要替换成普通文件或符号链接时，报告错误并在修改前停止该主机，保留目录内容。
