# Codex CLI 用户配置、认证与多 Agent 协作

## 定位与作用域

`ai/codex` 管理目标用户的 Codex CLI 配置，默认部署多 Agent 角色及全局协作指令，可同时部署 OpenAI API key 和 ChatGPT 文件登录。固有作用域为 `scope :user`，同一主机、同一用户的多处调用合并为一个实例。[module 参数裁决规则](../declarations.md#modules)

```ruby
for_user "alice" do
  use_module "ai/codex"
end
```

启用模块即为该用户选择完整访问。该默认值是经确认的[内置安全默认例外](https://github.com/xingjianxu/dotm/issues/144)。包和受管文件遵循[目标端生命周期](../target.md)，凭据按[工作区 age 条目](../secrets.md)分发。

## 参数与逃生舱

<!-- #region params -->

| 参数 | 类型 | 默认值 | 说明 |
| --- | --- | --- | --- |
| `package:` | `String \| nil` | `"openai-codex"` | 使用 Arch 官方包。传入 `nil` 跳过本模块的包声明，目标机须已提供所需程序。 |
| `access:` | `Symbol` | `:full` | 选择 Codex 的文件系统沙箱和审批策略，见下表。 |
| `api_key_secret:` | `String \| nil` | `nil` | 目标用户的 OpenAI API key 密文路径，支持相对 `.age` 路径或 `@/` 工作区路径。声明后可选 `dotm-api`。 |
| `chatgpt_auth_secret:` | `String \| nil` | `nil` | 目标用户的主机专用 ChatGPT 登录文件的密文路径，支持相对 `.age` 路径或 `@/` 工作区路径。声明后可选 `dotm-chatgpt`。 |
| `default_auth:` | `Symbol \| nil` | `nil` | `:api_key` 或 `:chatgpt`。显式选择需要对应的敏感项。省略时使用已声明的凭据，两者齐备时优先 API key。 |
| `multi_agent:` | 布尔值 | `true` | 只接受 `true` 或 `false`。控制 dotm 是否生成多 Agent 配置、角色文件和全局协作指令。 |
| `worker_model:` | `String` | `"gpt-6.2-sol"` | `worker`、`tester` 及普通子 Agent 的模型。 |
| `explorer_model:` | `String` | `"gpt-6-luna"` | `explorer` 的模型。 |
| `extra_config:` | `String \| Array<String> \| nil` | `nil` | 追加受控的顶层 TOML 选项，按整个参数裁决，传入 `nil` 可取消继承。 |

### 访问级别

这些值设置交互式 CLI 的默认权限。非交互式 `codex exec` 不会弹出人工审批提示，实际可执行的操作仍受沙箱和管理策略约束。

| `access:` | `sandbox_mode` | `approval_policy` | 运行效果 |
| --- | --- | --- | --- |
| `:full` | `danger-full-access` | `never` | 命令可以使用目标账号已有的文件系统和网络权限，无须交互批准。 |
| `:workspace` | `workspace-write` | `on-request` | 命令可写工作区，在需要时请求沙箱外执行。 |
| `:read_only` | `read-only` | `on-request` | 默认只读，写入等沙箱外操作需要审批。 |

### 身份选择

直接运行 `codex` 使用主配置的默认身份。API key 对应自定义 provider `dotm-api`，Codex 按需执行凭据命令读取该用户的密钥文件。ChatGPT 对应内置 `openai` provider 和原生文件登录。均未声明时，用户可以继续自行登录。

两个 profile 叠加在同一份主配置上。用 `codex --profile dotm-api` 或 `codex --profile dotm-chatgpt` 为新会话选择身份。两种入口共用 `~/.codex` 下的会话历史；用 `codex resume` 恢复已有会话时，Codex 沿用该会话原来的 provider。只要仍声明 API key，主配置就保留 `dotm-api` provider，切换默认身份后仍可恢复之前的 API 会话。

### 多 Agent

`worker_model:` 和 `explorer_model:` 须为非空字符串，字符限于 ASCII 字母、数字及 `._:/-`。设为 `multi_agent: false` 时，显式传入任一角色模型都会被拒绝，`nil` 也算显式传入。关闭后模块使用原有的主配置生成规则，省略新增的模型和 `[agents]` 默认值。Codex 的原生子 Agent 能力仍由 CLI 及其其他配置层决定。

默认将 `model` 和 `review_model` 设为 `gpt-6.3-astra`，分别用于主会话和 `/review`。主会话的 `model_reasoning_effort` 与计划模式的 `plan_mode_reasoning_effort` 均默认为 `xhigh`。主配置的 `[agents]` 显式设置 `enabled = true`，并以 `max_concurrent_threads_per_session = 6` 限制同时打开的子 Agent 线程数，主会话另计。`default_subagent_model` 取 `worker_model:`，`default_subagent_reasoning_effort` 设为 `xhigh`。

| 具名角色 | 模型 | 推理强度 | 职责 |
| --- | --- | --- | --- |
| `worker` | `worker_model:` | `xhigh` | 实施与文档修改 |
| `tester` | `worker_model:` | `xhigh` | 测试与记录结果 |
| `explorer` | `explorer_model:` | `xhigh` | 检索代码、文档和验证依据 |
| `reviewer` | 主会话模型 | `xhigh` | 独立审查与报告问题 |

全局协作指令适用于该用户打开的各项目。非简单任务由主会话规划并明确指派具名角色，指定范围、预期结果和验证条件。并行写入任务使用独立 Git 工作树，主会话负责核对结果、组织返工和最终验收。模型不可用或授权不足时应报告实际阻塞并取得授权后再调整。子 Agent 继承父会话的 provider、沙箱和审批设置。角色说明和 Git 工作树分别约定行为范围和分隔改动，实际权限仍由会话及目标系统控制。

### 附加配置

`extra_config:` 可写多行字符串或单行字符串数组。允许的键为 `model`、`model_reasoning_effort` 和 `web_search`，例如 `web_search = "cached"`。每个键只能声明一次，一行一个赋值，值须使用单引号或双引号，包含一个或多个 ASCII 字母、数字或 `._:/-` 中的字符。允许空行和以 `#` 开头的注释。审批策略、沙箱、provider、认证命令、凭据存储方式及 `[agents]` 由模块统一管理。

启用多 Agent 配置时，`extra_config:` 中的 `model` 同时设置 `model`、`review_model` 和 `reviewer` 角色的模型。自定义 `model_reasoning_effort` 只覆盖主会话的同名字段。计划模式、普通子 Agent 的默认强度和具名角色强度仍为 `xhigh`。

<!-- #endregion params -->

## 受管资源与生效机制

### 受管资源

<!-- #region resources -->

以下路径均相对于目标用户的家目录。`auth.json` 与初始化标记由首次导入动作处理。

| 资源 | 属主与权限 | 触发条件 | 说明 |
| --- | --- | --- | --- |
| 官方包 `openai-codex`、`python` | pacman 管理 | `package: "openai-codex"` | 在主机补装 Codex CLI 及校验用的 Python。 |
| `~/.codex/` | 目标用户，`0700` | 启用模块 | Codex 用户配置和会话目录。 |
| `~/.codex/config.toml` | 目标用户，`0600` | 启用模块 | 整文件管理。决定访问策略、附加选项、默认 provider 及启用时的多 Agent 默认值。 |
| `~/.codex/dotm-api.config.toml`、`~/.codex/dotm-chatgpt.config.toml` | 目标用户，`0600` | 分别声明 API key 或 ChatGPT 条目 | 对应 `--profile` 的独立配置文件。 |
| `~/.codex/AGENTS.md` | 目标用户，`0600` | `multi_agent: true` | 整文件管理。该账号使用默认 Codex 家目录时的全局协作指令。 |
| `~/.codex/agents/` | 目标用户，`0700` | `multi_agent: true` | Codex 原生全局角色目录。 |
| `~/.codex/agents/{worker,tester,explorer,reviewer}.toml` | 目标用户，`0600` | `multi_agent: true` | 整文件管理。各文件声明一个同名角色的职责、模型和推理强度。 |
| `~/.codex/dotm/` | 目标用户，`0700` | 声明凭据 | 存放部署用的凭据文件及初始化标记。 |
| `~/.codex/dotm/api-key` | 目标用户，`0600` | 声明 API key | 目标端解密并作为凭据命令的输入，随 age 条目轮换。 |
| `~/.codex/dotm/chatgpt-auth.seed` | 目标用户，`0600` | 声明 ChatGPT 条目 | 由 dotm 管理的初始登录文件，供一次性导入。 |
| `~/.codex/auth.json` | 目标用户，新建时 `0600` | 首次初始化且无现有文件登录 | Codex 原生登录缓存，后续由 Codex 刷新和注销。 |
| `~/.codex/dotm/chatgpt-auth.initialized` | 目标用户，`0600` | 初始导入成功或发现兼容的已有登录 | 记录已完成初始化，后续应用尊重该用户的刷新和退出。 |

<!-- #endregion resources -->

### 校验与生效

<!-- #region validation -->

- 发起端校验作用域、软件包、枚举、布尔值、角色模型及其启用条件、附加配置和默认身份，并按主机和用户查找敏感项。构建可复用，包内保存 age 密文。
- 目标端校验候选主配置时，结合 `/etc/codex/requirements.toml`、现有用户配置和 `/etc/codex/config.toml` 核对凭据存储方式。接管会改变实际存储方式时，保留原文件并提示迁移。没有 ChatGPT 声明时沿用系统或原生默认设置，导入 ChatGPT 登录时要求有效存储方式为 `file`。
- 目标端把候选主配置或 profile 放入临时私有的 `CODEX_HOME`，用 `/usr/bin/codex features list` 离线校验。失败时保留该文件原内容，本次不给该文件创建覆盖备份。新启动的 Codex 进程读取已发布的配置。
- 目标端对每个候选角色用 Python `tomllib` 检查 TOML，再把它放入临时私有的 `CODEX_HOME`，用 `/usr/bin/codex app-server --strict-config` 检查启动告警。校验失败时在备份及替换该角色文件前停止。配置校验离线执行。模型访问留待目标用户启动会话后验证。
- Codex CLI `0.177.3` 的内置模型目录包含三种默认模型。实际请求能否使用指定模型和推理强度取决于所选 provider、目标账号及服务端支持，须在目标身份下验证。
- API key 必须是一行非空的可打印 ASCII 字符，不含空格，末尾可带一个 LF 或 CRLF。非法内容在发布密钥文件前被拒绝。
- ChatGPT 初始登录须来自 Codex 文件存储，使用 `chatgpt` 登录模式，带有 `last_refresh` 时间戳，且 `tokens` 对象包含非空字符串 `id_token`、`access_token` 和 `refresh_token`。兼容由这些字段推断登录模式的旧版文件，拒绝混入 API key 的缓存。目标端检查 JSON 结构，并在私有目录中用真实 CLI 的 `login status` 校验该文件。检查通过表示 CLI 可以读取本地凭据，账户仍可使用哪些模型由服务端决定。
- 首次导入由目标用户执行。发现已有兼容的 ChatGPT 登录时，保留该文件并记录初始化。检测到不兼容的凭据存储或登录类型时，停止并提示迁移。初始化完成后更新 seed 或重新应用均保留当前登录状态，包括退出后缺失的 `auth.json`。
- API key、seed 及原生登录缓存仅在目标端以明文使用。敏感资源的预览和校验错误隐藏内容，初始化诊断不输出 token。选用 `package: nil` 时，目标机仍需提供兼容的 `/usr/bin/codex` 和 Python 3.11 或更新版本。
- Arch LiveCD 安装时在目标用户的家目录运行 ChatGPT 凭据初始化。保留 HOME 重装会重新检查初始化状态，已有标记的账号继续使用自己的登录文件。检查与初始化均在本地完成并隐藏凭据诊断。

<!-- #endregion validation -->

## 安全边界、备份与撤回

<!-- #region withdrawal -->

首次接管且需覆盖原文件时，dotm 在原目录保存 `.bak`，同名已占用时顺延至 `.bak.1` 等。API key 和 seed 的备份用相应条目的授权公钥加密。主配置、profile、全局指令和角色文件的普通备份保留原始字节，接管前请先移走内嵌的凭据。原生登录缓存在初始化后由 Codex 管理。

部署前核对目标用户的 `CODEX_HOME`、`~/.codex/AGENTS.override.md` 和现有角色。非空的全局 override 优先于 dotm 部署的 `AGENTS.md`。检查全局及项目角色文件里的 `name` 是否与 `worker`、`tester`、`explorer` 或 `reviewer` 冲突，迁出需要保留的指令和配置，再用 `dotm plan` 核对同路径文件的接管范围。

文件逐个校验并发布。角色或凭据校验失败时，本轮较早发布的文件可能已生效。修正错误所指的配置或 age 条目后，重新构建并应用，再启动新会话验证。

1. 撤回多 Agent 配置时设置 `multi_agent: false`，并移除显式角色模型声明。仍存在的受管 `AGENTS.md` 和角色文件会列为删除候选，预览后逐项选择删除或保留。保留的文件仍可被 Codex 读取，目录始终保留。访问与认证继续由各自的参数管理。
2. 撤回单种凭据时，移除该敏感项参数，同时移除或重设指向它的 `default_auth:`。预览并处理旧的 profile 和密钥或 seed 文件的删除候选。撤回 ChatGPT 声明后，如需注销实际会话，以目标用户运行 `codex logout`。
3. 移除该用户的整条 `use_module "ai/codex"` 并应用，逐项确认受管文件的保留或删除。软件包、会话目录、原生登录缓存及首次初始化标记继续留在目标机。永久退役时，由目标用户核对后清理剩余凭据和标记。
4. 恢复原配置时，先结束对相应文件的管理，再还原主配置、profile、全局指令或角色文件的普通备份。对 API key 或 seed 的加密备份，使用 `dotm secret decrypt <备份路径> -o <新文件>` 恢复到仅目标用户可读的位置，核对属主和 `0600` 后再移回原路径。
5. 以目标用户启动新的 Codex 会话，核对生效的全局指令、角色、provider 和访问权限。ChatGPT 登录用 `codex login status` 核对。要在原主机重新登录，可运行 `codex login`。

<!-- #endregion withdrawal -->

[Codex 子 Agent 配置](https://learn.chatgpt.com/docs/agent-configuration/subagents) · [Codex 全局及项目指令的加载顺序](https://learn.chatgpt.com/docs/agent-configuration/agents-md)
