# 内置配置单元设计与实现原则

> [!IMPORTANT]
> **后续所有新增、重构或扩展的内置配置单元（`builtin/modules/*` 与 `builtin/features/*`）必须尽量遵循本规范。** 若目标软件的上游特性、配置模型、安全约束或运维机制与本规范存在冲突，**必须先停下来提醒用户确认并记录例外依据，禁止静默偏离或自行发明不一致约定**。

本文定义由 dotm Arch 包安装至 `/usr/share/dotm/builtin/` 的内置配置单元在**定位拆分、参数与逃生舱契约、目标端安全校验、实现纯度与交付验收**上的统一标准。内置解析与加载机制见 [内置 module 与 feature](declarations.md#builtin)。

## 定位、作用域与拆分原则

1. **优先内置 `module`，慎做内置 `feature`。** 单一软件或清晰的系统能力优先做成 `builtin/modules/<名称>/module.rb`，天然具备按主机和目标用户汇总参数、跨 feature 协作和主机裁决的能力。仅在跨多个软件的端到端组合高度稳定时，才考虑提供 `builtin/features/<名称>/feature.rb`。
2. **强制显式声明固有作用域。** 每个内置单元**必须**在入口文件顶层静态声明一次 `scope :system` 或 `scope :user`，禁止无 `scope` 的歧义内置单元。
3. **作用域拆分，同域多角色聚合。**
   - 同一软件体系中跨作用域的能力（用户态 vs 系统态）拆分为独立模块，例如 `network/ssh`（`scope :user`）与 `network/sshd`（`scope :system`）。
   - 同一软件且同为 `scope :system` 的不同运行形态保留单个模块，通过 `role:` 参数区分（例如 `xray` 的 `role: :server` / `:client`），避免模块名爆炸。
   - 角色专属参数在非所属角色下必须严格拒绝，显式传入 `nil` 也按非法传入处理（利用 `param_provided?` 判定）。
4. **聚焦 80% 安全默认路径，拒绝全量翻译上游配置。** 内置模块提供有观点、默认安全的受控高层参数，不追求 1:1 映射上游全部配置项；长尾或非常规配置通过统一的受控逃生舱 `extra_config:` 或本地包装模块解决。

编写内置 feature 时，按[对外开放 module 参数](declarations.md#feature-module-options)约定其公开接口，并在 feature 文档中说明调用方能调整哪些配置。

## 统一参数与输出契约

| 约定项 | 统一规则 |
| --- | --- |
| `package:` | 凡安装软件包的内置模块**必须**提供 `package:` 参数。默认指向约定的 Arch 包名（pacman 同步仓库包用 `packages`，AUR 包用 `aur_packages`），以白名单限制合法包名并接受 `nil`；传入 `nil` 时省略包声明，目标机须另行提供对应二进制与系统单元。 |
| `extra_config:` | 所有内置模块**必须**提供统一的受控逃生舱参数 `extra_config:`。行式文本配置模块接受 `nil`、`String` 或 `Array<String>`（经 `validate.extra_lines` 校验），追加在模块生成的主配置末尾；结构化 JSON 配置模块声明 `merge: :by_key, default: {}`（经 `validate.extra_json` 校验），顶层 `nil` 取消继承项（跨层覆盖或取消时沿用原声明的键类型与拼写），其余键值通过 `json_content(..., merge: ...)` 递归深合并到最终配置对象。具体模块须在自身规范中明示 `extra_config:` 的合并语义及对受管字段的边界约束，合并后的最终配置仍须通过目标端校验。 |
| 封闭枚举与通配符 | 所有封闭枚举与通配符统一使用 **Symbol**（如 `:server`、`:client`、`:public_key`、`:certificate`、`:all`、`:warning`、`:tcp_udp`）。软件包名、路径、主机名、域名、用户名等外部系统字面值使用 String。 |
| 单值与列表 | 可重复项列表参数统一接受单个合法值或非空数组（使用 `validate.list(..., allow_single: true)`），保留首次出现顺序去重；对语义无序的集合（如监听端口列表）按稳定顺序排序。仅明确需要“接管并清空”语义的参数（如 `authorized_keys: []`）允许空数组。 |
| 明文与敏感项成对命名 | 可选敏感化的字段使用 `<field>:` 与 `<field>_secret:` 成对互斥；纯敏感字段（如私钥）只提供 `<field>_secret:`，禁止接受明文。密文参数接受相对来源声明文件的 `.age` 路径和以 `@/` 定位的工作区根路径，按[密文路径与来源](secrets.md#secret-paths)在比较和去重前规范化。判断明文与敏感项互斥时，显式 `nil` 视为省略。 |
| `merge: :by_key` 映射 | 按键合并的映射参数使用 `validate.keyed_entries` 统一检查大小写变体及 String/Symbol 同名冲突；主机用同键 `nil` 取消下层继承项。 |
| 确定性输出与文件头 | 相同语义参数无论哈希插入顺序或调用顺序如何，必须生成逐字节一致的产物。可注释的文本配置文件统一以 `# Managed by dotm (builtin/<名称>)` 作为首行；纯数据或不支持注释的格式（如 JSON、纯公钥行列表）不加注释头。 |
| drop-in 命名 | 上游支持 `*.d/` drop-in 且无安全基线收口需求时优先使用 drop-in，统一采用 `50-` 序号前缀（如 `/etc/sudoers.d/50-<dropin>`、`50-dotm-config.conf`）。 |

## 目标端安全、落盘校验与生命周期

<a id="package-owned-files"></a>

优先复用软件包提供的服务单元和应用配置入口。尽量避免修改软件包安装的 systemd 单元、可执行文件和启动脚本等非应用配置文件。应用配置一律使用软件包自带的原生格式与默认路径（如 `/etc/easytier/config.toml`、`/etc/ddns-go/config.yml`、`/etc/dae/config.dae`、`/etc/xray/config.json`）。**不为了防止泄露密钥等隐私信息而添加 systemd drop-in**（不新增 `LimitCORE=0`、`StandardOutput=null`、`StandardError=null`、`env -i`、`/dev/log` 遮蔽等）。确需调整服务定义以满足功能需求时，优先使用仅覆盖所需字段的最小本地 drop-in，在原 Issue 和单元规范记录原因及撤回方式。对于 Caddy 的完整站点配置，直接管理原生 Caddyfile 可同时保留包的服务入口和全局配置能力。

1. **优先 drop-in，慎改主配置。** 仅当上游无可靠 drop-in 或必须收口整机安全基线（如 `sshd_config`）时接管主配置；规范文档须明确列出首次覆盖备份与原有 `Include`/`Match` 的迁移检查点。
2. **原生配置继承目标机属性。** 系统级原生软件包普通配置文件使用 `package_config(..., package: ...)`，关联实际提供配置的包。目标端记录初次接管时原文件或软件包生成文件的属主、属组和权限，包括由 `tmpfiles.d` 生成的配置。无可用文件属性时传入实际读取配置的 `service:`，由目标端按可确定的有效服务身份推导。传 `package: nil` 仍可使用已有普通文件或服务身份。两者都无法提供可靠属性时须显式声明所缺属性。同一路径的 `file` 声明可分别覆盖 `owner:`、`group:`、`mode:`。此约定也适用于含敏感项的原生配置。模块生成的片段、脚本、目录、符号链接和专用安全文件继续显式声明适用的属主与权限。
3. **两层校验与生效模型。**
   - **落盘前校验（`validate: [...]`）**：凡目标软件支持对单文件执行离线语法/结构检查的配置文件，**必须**声明 `validate:`（例如 `visudo -cf %s`、`sshd -t -f %s`、`xray run -test -format json -c stdin:`），确保非法配置（含通过 `extra_config:` 注入的错误）在写入前即被阻断，原文件完好且不产生多余备份。
   - **变更后校验与重载（`action`）**：涉及多文件联动或服务重载/重启时，配合 `action` 在内容变更后校验并执行 `systemctl reload/restart`。
4. **敏感信息防泄漏红线。**
   - 敏感文件落盘前校验由目标端 `validate:` 自动屏蔽 stdout/stderr 诊断；
   - 预览、应用输出和 SQLite 状态库隐藏敏感明文；不在 `action` 中打印解密后的凭据。不再为阻止进程日志/core dump 或隔离环境变量而添加 systemd drop-in。
5. **撤回与防自锁说明。** 每个内置模块规范必须显式说明单条目撤回、整模块撤回、配置恢复步骤，以及涉及远程管理通道（SSH、sudo、防火墙或网关路由等）时的防自锁操作建议。

### Arch LiveCD 安装

每个内置动作都显式声明安装策略。能在目标根内安全重试的本地初始化用 `on_install: :run`。现有内置动作中，`generate-system-locales`、`initialize-codex-chatgpt` 和 `install-rust-toolchains` 属于这一类。动作在配置就绪后执行。新安装轮次会再次检查，即使保留了 HOME。同轮重试复用成功记录。Rust 的额外材料按[安装资源规范](install-resources.md)准备和核验。

主机名、sysctl、虚拟控制台、NetworkManager 连接刷新和激活，以及服务重载、重启均标为 `on_install: :skip`。安装报告按来源列出跳过项。需开机生效的配置与服务启用状态照常落盘，随后由目标系统的标准启动流程加载。跳过项不进入日常动作重试队列。普通 `apply` 沿用 `watch:` 触发条件和实时冲突检查。

安装时继续验证暂存资源，通过后才备份并发布。验证依赖在目标根中提供。依赖运行中管理器的检查须提供和原生校验同等的离线路径，无法可靠校验时报错。敏感文件保留原有的脱敏规则。

| 内置模块 | 安装时的暂存资源校验 |
| --- | --- |
| `ai/codex`、`ai/pi`、`dev/gh`、`dev/git`、`dev/rust`、`shell/fish` | 现有本地格式与应用检查，包括各 CLI 的本地解析。 |
| `editor/neovim` | 检查两个命令链接指向目标根内的可执行文件。 |
| `system/base`、`system/sudo`、`package-manager/arch` | 目标根内检查时区、locale、虚拟控制台、已安装各内核的模块、sudoers 和软件包管理器配置。 |
| `network/caddy` | 使用目标根的原生 `caddy validate`，按服务身份、目录访问约束、XDG 路径和可安全读取的服务凭据运行。 |
| `network/dae` | 在目标根用 Python 检查解密后的节点和订阅 URI，并运行原生 `dae validate -c`。服务在目标系统开机时加载配置。 |
| `network/ddns-go`、`network/dnsmasq`、`network/easytier`、`network/fail2ban`、`network/smbd`、`network/sshd`、`network/xray` | 现有本地配置检查。Fail2Ban 在临时树校验，sshd 在需要时使用临时主机密钥。 |
| `network/networkmanager` | `nmcli --offline` 解析暂存连接文件。 |
| `network/nftables` | 在安装的独立网络命名空间执行 `nft -c`。默认由目标启动时的 Arch `nftables.service` 加载基础规则。 |
| `network/pppoe` | 对暂存拨号文件在隔离网络命名空间中用临时以太网接口执行 `pppd dryrun`。服务由目标开机时启动。 |

## 实现架构、缓存纯度与发起端工具

1. **复用 Core Ruby DSL，禁止复制粘贴校验代码。** 内置模块统一使用 [declarations.md](declarations.md#core-dsl-helpers) 提供的核心能力：
   - `param(..., values: ...)` 与 `param_provided?(name)`；
   - `validate.*` 通用校验命名空间（端口、IP、主机名、域名、Unix 账号名、敏感项路径、布尔、枚举、单值/列表、映射、键冲突、OpenSSH 公钥、文本与 JSON 逃生舱）；
   - `json_content(object, merge: ...)` 确定性 JSON 序列化（原生支持内嵌 `secret(..., format: :json_string)`）。
   若新模块出现跨模块共性的校验或序列化需求，应优先讨论下沉到 Core DSL，而非在 `builtin/modules/` 中重复实现。
2. **保持构建缓存可复用（`reusable: true`）。** 内置模块求值不得自行调用 `require`、`File.read`、`ENV` 或未受控的子进程，确保在常规发起端环境下引用内置模块的主机始终保持 `inputs.reusable == true`。
3. **发起端外部校验工具的优雅降级原则。** 允许针对特定复杂格式（如 OpenSSH 公钥）在 Core DSL 内部优先调用发起端标准工具（如 `ssh-keygen`）执行完整校验，但**不得强制要求该工具存在**；当发起端缺少该工具时，自动降级为纯 Ruby 标准库严格校验，并将当次构建标记为 `reusable: false`（防止降级构建结果被缓存并在后续安装工具后跳过深度校验）。
4. **模板与序列化分工。** 结构化格式（JSON、INI、简单指令行）优先用 Ruby 结构化构造与转义防止注入；大段固定文本模板可置于模块目录内以 `template(...)` 渲染。

<a id="doc-rules"></a>

## 权威规范与用户文档编写规则

内置配置单元的权威规范（`docs/spec/<名称>.md`）与 VitePress 用户文档（`docs/site/builtin/{modules,features}/<名称>.md`）采用**单源复用（Single Source of Truth）**架构：权威契约只维护在 `docs/spec/<名称>.md` 中，用户文档通过 VitePress `<!--@include-->` 片段直接复用，**禁止在两处复制粘贴参数表、受管资源表、校验逻辑或撤回步骤**。

### 1. 权威规范格式（`docs/spec/<名称>.md`）

1. **一单元一档，分层名称按同名目录维护**：每个内置 `module` 或 `feature` 对应独立的 `docs/spec/<名称>.md`，并在 [design.md](../../design.md)、[README.md](../../README.md) 与 [declarations.md](declarations.md#builtin) 按名称字母序登记。
2. **固定四段结构与四个 `#region` 复用标记**：
   - `## 定位与作用域`：简述定位、固有 `scope`、实例合并规则、最小权威调用示例及规范侧交叉链接（非共享）。
   - `## 参数与逃生舱`：使用 `<!-- #region params -->` ... `<!-- #endregion params -->` 包裹。主参数表与分组表固定为 **4 列：`参数 | 类型 | 默认值 | 说明`**。必填项在默认值列写 `**必填**`，按键合并项在说明列首部标 **`by_key`**，多角色专属参数在说明列首部标 `` `[<角色>]` ``；嵌套子键与约束细则放在紧随其后的 `###` 子节中。
   - `## 受管资源与生效机制`：
     - `### 受管资源`：使用 `<!-- #region resources -->` ... `<!-- #endregion resources -->` 包裹，固定为 **4 列：`资源 | 属主与权限 | 触发条件 | 说明`**。
     - `### 校验与生效`：使用 `<!-- #region validation -->` ... `<!-- #endregion validation -->` 包裹，分条说明发起端校验与降级、目标端落盘前 `validate:`、systemd 自启/drop-in、`action` 触发及敏感脱敏红线。
   - `## 安全边界、备份与撤回`：使用 `<!-- #region withdrawal -->` ... `<!-- #endregion withdrawal -->` 包裹，说明首次覆盖备份（含敏感加密备份）并用有序列表写明「单项撤回 → 整单元撤回 → 恢复接管前备份 → 实机核验与防自锁」。
3. **纯 GFM 红线（防止跨目录断链与 GitHub 渲染异常）**：四个 `#region` 块内部**严禁包含任何相对路径 Markdown 链接（如 `[...](target.md#...)`）或 Vue 组件标签（如 `<Badge>`）**；规范侧与用户文档侧的交叉链接一律写在对应 `#region` / `@include` 块之外。

### 2. VitePress 用户文档格式（`docs/site/builtin/{modules,features}/<名称>.md`）

1. **固定七段页面骨架**：
   - **标题与元信息卡**：``# `<name>` {#builtin-<slug>}``（slug 将分层名称中的斜杠写为连字符） + 1–2 句用户向定位导语 + `<BuiltinMeta kind="Module|Feature" scope="system|user" call='...' path="..." pkg="..." pkg-source="official|aur|archlinuxcn|none" [:modules="[...]"] [validate="..."] targets="..." />`（`pkg` 填写默认安装的软件包，`modules` 仅用于 feature，填写其调用的内置 module；存在目标端落盘前校验时传入 `validate`，否则省略以自动展示「构建期校验」；`targets` 对应页面上的「受管文件」，**包括且仅包括**本单元修改或生成的文件，含 drop-in、生成的 systemd 单元文件与受管符号链接，不含目录、软件包自带的 systemd 单元、`action` 名称或运行期副作用文件，无受管文件时填 `"无"`）。
   - **`## 快速示例`**：使用 VitePress `::: code-group` 展示「配置声明 / 生成结果」对照或多角色配置切页，按需附 `> [!TIP]` 或 `> [!IMPORTANT]`。
   - **`## 参数参考`**：直接写入 `<!--@include: <到 docs/spec 的相对路径>/<名称>.md#params-->`，不重复手写参数表。
   - **`## 受管资源与生效机制`**：固定包含 `### 受管资源`（`@include` `#resources`）、可选 `### 生成配置示例`（必要时用 `::: code-group` 展示典型产物）与 `### 校验与生效`（`@include` `#validation` + 用户文档交叉链接）。
   - **`## 常见场景与协作`**：提供 2–4 个高频实战 H3（如 `age` 密钥录入、多 feature 协作与主机裁决、平滑迁移等）。
   - **`## 安全边界、迁移与撤回`**：顶部用 `> [!WARNING]` 醒目标注防自锁与接管前检查要点，下设 `### 备份、撤回与恢复` 并通过 `<!--@include: <到 docs/spec 的相对路径>/<名称>.md#withdrawal-->` 复用规范步骤。
   - **`## 相关页面`**：按固定顺序链接至内置配置单元总览、关联单元/核心指南、组合示例页及 GitHub 权威规范 `docs/spec/<名称>.md`。
2. **排版与导航同步纪律**：
   - **正文禁止手写冗余 `---` 分割线**（统一依托 VitePress 原生 H2 顶部分割线与自定义主题样式）。
   - 新增或更名内置单元时，必须同步按**名称字母序**更新全站入口：[docs/site/builtin/index.md](../site/builtin/index.md)（`<BuiltinCatalog>` 数据项，链接带 `.html` 后缀）、[docs/site/.vitepress/config.mts](../site/.vitepress/config.mts)（侧边栏）、[docs/site/index.md](../site/index.md)（首页导航表）、[docs/site/ruby-api.md](../site/ruby-api.md)（内置定义速查表）以及 [README.md](../../README.md)。

## 交付五件套与评审清单

每个新增或重大改动的内置配置单元须完整交付以下五项内容：

1. **单元实现**：`builtin/modules/<名称>/module.rb` 或 `builtin/features/<名称>/feature.rb`（及必要配套资产）。
2. **权威规范**：`docs/spec/<名称>.md`（严格遵循[权威规范格式](#doc-rules)，含四个纯 GFM `#region` 复用标记）并在 [design.md](../../design.md) 与 [declarations.md](declarations.md#builtin) 按字母序登记。
3. **用户文档**：`docs/site/builtin/modules/<名称>.md` 或 `docs/site/builtin/features/<名称>.md`（严格遵循[VitePress 用户文档格式](#doc-rules)，使用 `<BuiltinMeta>` 与 `<!--@include-->` 单源复用，零重复手写），按字母序同步更新 `builtin/index.md`、`config.mts`、`docs/site/index.md` 与 `ruby-api.md`，用 `ruby --disable-gems scripts/gen-builtin-catalog.rb --write` 同步 `builtin/catalog.json`，提交前通过 `npm --prefix docs/site run build`。
4. **发起端与本地单元测试**：`tests/<名称>.rs`（或在既有对应测试文件中覆盖默认展开、参数合并/冲突、所有非法入参拒绝、`package: nil`、`extra_config:`、`validate:` 属性、敏感项脱敏与 `reusable == true`）。
5. **Arch 客体 E2E 验收**：`tests/e2e/<名称>-module.sh`（或对应 `feature` 验收脚本，覆盖实机应用、幂等性、`extra_config:` 生效、坏配置落盘前阻断与撤回恢复）。

内置查询目录从入口文件的顶层 `scope` 和 `param` 声明、静态单元、端口与 `output` 引用、站点目录项及权威规范的调用示例生成。入口文件和站点目录必须一一对应，作用域必须一致。必填参数的调用值取自权威规范「定位与作用域」中的 Ruby 示例。更新入口声明、站点元数据或调用示例后，使用 Ruby 3.4 重新生成目录。`cargo test --test builtin_catalog` 会逐字节检查生成结果。Arch 软件包随其他内置资产安装目录，`dotm builtin` 直接读取该目录。
