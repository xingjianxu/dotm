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
  targets="~/.codex/config.toml · ~/.codex/AGENTS.md · ~/.codex/agents/ · ~/.codex/dotm/"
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
             api_key_secret: "openai.api-key",
             chatgpt_auth_secret: "codex.chatgpt-auth",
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

Codex 会在主配置之上加载所选 profile，并按 provider 配置获取凭据。[OpenAI 官方 profile 说明](https://learn.chatgpt.com/docs/config-file/config-advanced) · [provider 配置参考](https://learn.chatgpt.com/docs/config-file/config-reference)

在交互式 CLI 用 `/subagents` 查看委派的线程。新启动的会话按 Codex 的全局及项目配置读取协作指令。[Codex 子 Agent 配置](https://learn.chatgpt.com/docs/agent-configuration/subagents) · [Codex 指令加载顺序](https://learn.chatgpt.com/docs/agent-configuration/agents-md)

## 常见场景与协作

### 为一台主机录入凭据

先为逻辑主机 `workstation` 的目标用户 `alice` 配置 age 接收方。在持有凭据的发起端执行下列命令，按实际需要选用其中一条。第二条命令读取预先为该主机单独登录取得的 ChatGPT 文件缓存，各目标独立登录可以避免相互轮换同一个刷新令牌。

```bash
dotm secret edit --host workstation --user alice openai.api-key
dotm secret set --host workstation --user alice codex.chatgpt-auth --from-file ~/.codex/auth.json
```

录入后按快速示例引用条目名。在已有 ChatGPT 登录、存储类型冲突或仅有系统密钥环登录的主机上，先以目标账号核对当前登录，再决定是否迁移到文件存储。[OpenAI 官方登录与凭据存储说明](https://learn.chatgpt.com/docs/auth)

### 同一工作目录切换身份与轮换凭据

应用双凭据示例后，以 Alice 身份运行 `codex`，默认使用 ChatGPT。要在工作目录中临时使用 API key，运行 `codex --profile dotm-api`。也可以显式运行 `codex --profile dotm-chatgpt`。两个命令均在 `~/.codex` 下查找会话，切换时无需修改 `CODEX_HOME`。

ChatGPT profile 使用当前原生登录。自动化环境如果已导出 `CODEX_API_KEY`，`codex exec` 会优先使用该环境密钥。需要沿用 ChatGPT 登录时可运行 `env -u CODEX_API_KEY codex exec --profile dotm-chatgpt "…"`。[OpenAI 非交互认证说明](https://learn.chatgpt.com/docs/non-interactive-mode)

重新运行 `dotm secret edit --host workstation --user alice openai.api-key` 录入新 key，随后预览并应用。新启动的 API 会话会读取更新后的密钥。ChatGPT 日常续期由 Codex 完成。用户执行 `codex logout` 后，后续部署会尊重退出状态。需要恢复使用时，以目标用户重新登录。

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
- [用户级敏感配置与密钥管理](../../../secrets.md)
- [配置组合示例](../../../examples.md)
- [Codex CLI 模块权威规范](https://github.com/xingjianxu/dotm/blob/master/docs/spec/ai/codex.md)
