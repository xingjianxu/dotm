# `ai/codex` {#builtin-ai-codex}

为指定用户安装 Codex CLI，配置访问权限，并默认部署主会话与子 Agent 协作所需的模型、角色和全局指令。可按需部署 OpenAI API key 或 ChatGPT 登录，两种身份共用本机会话历史。

<BuiltinMeta
  kind="Module"
  scope="user"
  call='use_module "ai/codex", ...'
  path="builtin/modules/ai/codex/module.rb"
  pkg="openai-codex、python"
  pkg-source="official"
  validate="codex features list · 角色 TOML · 凭据校验"
  targets="~/.codex/config.toml · ~/.codex/AGENTS.md · ~/.codex/agents/*.toml · ~/.codex/dotm/api-key · ~/.codex/dotm-api.config.toml · ~/.codex/dotm/chatgpt-auth.seed · ~/.codex/dotm-chatgpt.config.toml"
/>

> [!NOTE]
> 用 `use_module "ai/codex"` 启用内置模块。工作区同名模块用 `use_module "@/ai/codex"` 引用。

## 快速示例

::: code-group

```ruby [默认配置]
# hosts/workstation.rb
for_user "alice" do
  use_module "ai/codex"
end
```

```toml [默认模型配置节选]
model = "gpt-6.3-astra"
review_model = "gpt-6.3-astra"
model_reasoning_effort = "xhigh"
plan_mode_reasoning_effort = "xhigh"

[agents]
enabled = true
max_concurrent_threads_per_session = 6
default_subagent_model = "gpt-6.2-sol"
default_subagent_reasoning_effort = "xhigh"
```

```ruby [工作区写入]
# hosts/workstation.rb
for_user "alice" do
  use_module "ai/codex",
             access: :workspace,
             extra_config: 'web_search = "cached"'
end
```

```ruby [同时部署两种身份]
# hosts/workstation.rb
for_user "alice" do
  use_module "ai/codex",
             api_key_secret: "@/secrets/openai.api-key.age",
             chatgpt_auth_secret: "@/secrets/codex.chatgpt-auth.age",
             default_auth: :chatgpt
end
```

```ruby [退出模块的多 Agent 配置]
# hosts/workstation.rb
for_user "alice" do
  use_module "ai/codex", access: :workspace, multi_agent: false
end
```

:::

> [!IMPORTANT]
> 默认的 `:full` 允许 Codex 在目标用户权限下访问工作区以外的文件、联网并执行命令，运行时不会请求批准。需要工作区写入或只读默认值时，在该用户的调用中显式设置 `access:`。
>
> 每个子 Agent 都会单独使用模型和工具。默认的 `xhigh` 会增加推理时间和用量，六个子线程是并发上限。升级前请用 `dotm plan` 检查全局指令和同名角色文件的接管范围。

## 参数参考

<!--@include: ../../../../spec/ai/codex.md#params-->

## 受管资源与生效机制

### 受管资源

<!--@include: ../../../../spec/ai/codex.md#resources-->

### 校验与生效

<!--@include: ../../../../spec/ai/codex.md#validation-->

[安装动作与重试](../../../ruby-api.md#action)

Codex 会在主配置之上加载所选 profile，并按 provider 配置获取凭据。[OpenAI 官方 profile 说明](https://learn.chatgpt.com/docs/config-file/config-advanced) · [provider 配置参考](https://learn.chatgpt.com/docs/config-file/config-reference)

在交互式 CLI 用 `/subagents` 查看委派的线程。新启动的会话按 Codex 的全局及项目配置读取协作指令。[Codex 子 Agent 配置](https://learn.chatgpt.com/docs/agent-configuration/subagents) · [Codex 指令加载顺序](https://learn.chatgpt.com/docs/agent-configuration/agents-md)

## 常见场景与协作

### 为一台主机录入凭据

先初始化工作区 age 密钥。在持有凭据的发起端执行下列命令，按实际需要选用其中一条。第二条命令读取预先为该主机单独登录取得的 ChatGPT 文件缓存，各目标独立登录可以避免相互轮换同一个刷新令牌。

```bash
dotm secret edit secrets/openai.api-key.age
dotm secret encrypt secrets/codex.chatgpt-auth.age --from-file ~/.codex/auth.json
```

录入后按快速示例引用密文路径。在已有 ChatGPT 登录、存储类型冲突或仅有系统密钥环登录的主机上，先以目标账号核对当前登录，再决定是否迁移到文件存储。[OpenAI 官方登录与凭据存储说明](https://learn.chatgpt.com/docs/auth)

### 同一工作目录切换身份与轮换凭据

应用双凭据示例后，以 Alice 身份运行 `codex`，默认使用 ChatGPT。要在工作目录中临时使用 API key，运行 `codex --profile dotm-api`。也可以显式运行 `codex --profile dotm-chatgpt`。两个命令均在 `~/.codex` 下查找会话，切换时无需修改 `CODEX_HOME`。

ChatGPT profile 使用当前原生登录。自动化环境如果已导出 `CODEX_API_KEY`，`codex exec` 会优先使用该环境密钥。需要沿用 ChatGPT 登录时可运行 `env -u CODEX_API_KEY codex exec --profile dotm-chatgpt "…"`。[OpenAI 非交互认证说明](https://learn.chatgpt.com/docs/non-interactive-mode)

重新运行 `dotm secret edit secrets/openai.api-key.age` 录入新 key，随后预览并应用。新启动的 API 会话会读取更新后的密钥。ChatGPT 日常续期由 Codex 完成。用户执行 `codex logout` 后，后续部署会尊重退出状态。需要恢复使用时，以目标用户重新登录。

### 用具名角色完成一次改动

应用配置后，以目标用户在项目目录开启一个新会话，明确各角色的任务和验收结果。比如对一个小的代码修复，可使用下面的指令。

> 先请 explorer 找到入口和相关测试。由主会话制定修复计划，请 worker 在独立 Git 工作树实现，请 tester 验证复现步骤和回归测试，再请 reviewer 检查实际改动。主会话处理审查问题并复验后，报告最终结果。

### 多个 feature 共用一个用户配置

如果两个 feature 为 Alice 选择了不同的访问级别或角色模型，可在对应主机的 `for_user "alice"` 中直接调用 `use_module "ai/codex", access: :read_only, worker_model: "gpt-6.2-sol"` 裁决。同机其他目标用户分别配置，凭据从各自的 age 条目读取。

## 安全边界、迁移与撤回

> [!WARNING]
> 首次应用前按下文核对受管文件的接管范围和指令冲突。检查现有 provider、密钥环、MCP 服务及项目配置，迁出需要保留的设置。运行 `dotm plan` 前先移走普通配置文件中的内嵌凭据。ChatGPT 导入使用默认 `~/.codex` 和文件存储，接管前应核对目标用户的 `CODEX_HOME` 和 `codex login status`。

### 备份、撤回与恢复

<!--@include: ../../../../spec/ai/codex.md#withdrawal-->

## 相关页面

- [内置配置单元总览](../../index.md)
- [敏感配置与密钥管理](../../../secrets.md)
- [配置组合示例](../../../examples.md)
- [Codex CLI 模块权威规范](https://github.com/xingjianxu/dotm/blob/master/docs/spec/ai/codex.md)

## 实际系统操作与产出文件

该模块为单个目标账号（`scope :user`）安装 Codex CLI 与 Python，管理 `~/.codex/` 下的主配置、多代理角色配置、协作说明及可选的 API Key / ChatGPT 登录种子文件，并在启用 ChatGPT 认证时执行一次性导入动作。

### 实际配置操作

- **软件包管理**：`package:` 非 `nil`（默认 `"openai-codex"`）时，声明 `packages "openai-codex"` 和 `packages "python"`；传入 `package: nil` 时跳过这两个包声明（但校验与动作仍会调用 `/usr/bin/python` 与 `/usr/bin/codex`）。
- **目录与文件写入**：所有目录以目标用户属主、权限 `0700` 创建，所有受管文件以目标用户属主、权限 `0600` 写入（无符号链接）。即使不传任何可选参数，由于 `multi_agent` 默认为 `true`，仍会写入 `~/.codex/config.toml`、`~/.codex/AGENTS.md` 与 `agents/` 下 4 个角色文件。
- **服务与系统命令 / 动作**：仅当配置 `chatgpt_auth_secret` 时声明 `action "initialize-codex-chatgpt"`（`watch: ["~/.codex/dotm/chatgpt-auth.seed", "~/.codex/config.toml"]`，`on_install: :run`），运行内嵌 `credentials.py initialize`：若 `~/.codex/dotm/chatgpt-auth.initialized` 尚不存在，先校验存储策略兼容性，并在 `~/.codex/auth.json` 不存在时从种子文件校验后通过硬链接原子写入，最后创建空标记文件 `~/.codex/dotm/chatgpt-auth.initialized`（权限 `0600`）。已有 `~/.codex/auth.json` 时不会覆盖，仅校核其格式。
- **校验动作**：使用 `/usr/bin/python -I -c <credentials.py>`（配合 `umask 0077`）执行落盘前校验——主配置检查 `/etc/codex/requirements.toml`、`/etc/codex/config.toml` 及现有 `~/.codex/config.toml` 的 `cli_auth_credentials_store` 兼容性并在临时 `HOME`/`CODEX_HOME` 下调用 `/usr/bin/codex features list`；profile 配置同样在临时目录运行 `codex features list`；角色 TOML 启动临时 `/usr/bin/codex app-server --strict-config` 通过 JSON-RPC `config/read` 核验；`api-key` 以内联 Python 正则检查；`chatgpt-auth.seed` 校验 JSON 结构并在临时目录调用 `/usr/bin/codex login status`。

### 产出文件与目录

| 路径 | 类型与权限 | 生成条件 | 用途与内容来源 |
| --- | --- | --- | --- |
| `~/.codex` | 目录，`0700`（目标用户） | 始终 | Codex 用户配置根目录 |
| `~/.codex/dotm` | 目录，`0700`（目标用户） | 配置 `api_key_secret` 或 `chatgpt_auth_secret` | 存放受管凭据材料与初始化标记 |
| `~/.codex/agents` | 目录，`0700`（目标用户） | `multi_agent: true`（默认） | 多代理角色定义目录 |
| `~/.codex/config.toml` | 文件，`0600`（目标用户） | 始终 | 主配置（含 `# Managed by dotm (builtin/ai/codex)` 头、沙箱/审批策略、认证提供方、可选 `[agents]` 与 `extra_config`） |
| `~/.codex/agents/explorer.toml`、`worker.toml`、`tester.toml`、`reviewer.toml` | 文件，`0600`（目标用户） | `multi_agent: true`（默认） | 由 `agents/*.toml.erb` 渲染的 4 个角色 TOML 配置 |
| `~/.codex/AGENTS.md` | 文件，`0600`（目标用户） | `multi_agent: true`（默认） | 多代理协作说明（头注释 + `instructions.md`；无 `validate:`） |
| `~/.codex/dotm/api-key` | 文件，`0600`（目标用户） | 配置 `api_key_secret` | 解密后的原始 API Key（来自 `secret(api_key)`） |
| `~/.codex/dotm-api.config.toml` | 文件，`0600`（目标用户） | 配置 `api_key_secret` | API Key 模式辅助配置文件（位于 `~/.codex/` 根目录而非 `dotm/` 下） |
| `~/.codex/dotm/chatgpt-auth.seed` | 文件，`0600`（目标用户） | 配置 `chatgpt_auth_secret` | 解密后的 ChatGPT 认证种子 JSON（来自 `secret(chatgpt)`） |
| `~/.codex/dotm-chatgpt.config.toml` | 文件，`0600`（目标用户） | 配置 `chatgpt_auth_secret` | ChatGPT 模式辅助配置文件（位于 `~/.codex/` 根目录而非 `dotm/` 下） |
| `~/.codex/auth.json` | 动作运行时文件（硬链接） | 配置 `chatgpt_auth_secret` 且尚无 `auth.json` 与标记文件 | 由 `initialize-codex-chatgpt` 从种子文件一次性导入，不覆盖现有登录 |
| `~/.codex/dotm/chatgpt-auth.initialized` | 动作运行时空文件，`0600` | 配置 `chatgpt_auth_secret` 且首次初始化完成 | 一次性导入完成标记，避免重复覆盖后续登录状态 |

除上述受管路径与首次覆盖时 dotm 自动生成的 `.bak` 备份外，校验期间创建的临时 `HOME`/`CODEX_HOME` 目录与原子写入临时文件均在退出时自动清理。
