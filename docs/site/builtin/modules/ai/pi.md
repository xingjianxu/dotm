# `ai/pi` {#builtin-ai-pi}

为目标用户安装 Pi Coding Agent，用 age 条目配置 OpenAI 等服务商的 API key。可以同时连接多个服务商，在 Pi 中用 `/model` 切换模型。

<BuiltinMeta
  kind="Module"
  scope="user"
  call='use_module "ai/pi", ...'
  path="builtin/modules/ai/pi/module.rb"
  pkg="pi-coding-agent-bin"
  pkg-source="aur"
  validate="Python 离线校验 JSON 与密钥"
  targets="~/.pi/agent/models.json · ~/.pi/agent/settings.json"
/>

> [!NOTE]
> 用 `use_module "ai/pi"` 启用内置模块。工作区同名模块用 `use_module "@/ai/pi"` 引用。

## 快速示例

假设已为主机 `workstation` 的用户 `alice` 录入 `openai.api_key`。只使用 OpenAI 时，直接引用这个条目即可。要添加其他服务商，在同一个 `providers:` 中继续声明。

::: code-group

```ruby [仅 OpenAI]
# hosts/workstation.rb
for_user "alice" do
  use_module "ai/pi", providers: { openai: { api_key_secret: "@/secrets/openai.api_key.age" } }
end
```

```json [生成的 models.json（已脱敏）]
{
  "providers": {
    "openai": {
      "apiKey": "<目标端解密后的密钥>"
    }
  }
}
```

```ruby [多个服务商与默认模型]
# hosts/workstation.rb
for_user "alice" do
  use_module "ai/pi",
             providers: {
               openai: { api_key_secret: "@/secrets/openai.api_key.age" },
               anthropic: { api_key_secret: "@/secrets/anthropic.api_key.age" },
               google: { api_key_secret: "@/secrets/google.api_key.age" }
             },
             extra_config: {
               defaultProvider: "openai",
               defaultModel: "gpt-5.4",
               defaultThinkingLevel: "high",
               theme: "dark"
             }
end
```

:::

## 参数参考

<!--@include: ../../../../spec/ai/pi.md#params-->

## 受管资源与生效机制

### 受管资源

<!--@include: ../../../../spec/ai/pi.md#resources-->

### 校验与生效

<!--@include: ../../../../spec/ai/pi.md#validation-->

参见 [AUR 安装前置与权限](../../../ruby-api.md#packages-与-aur-packages)、[Pi 模型配置](https://docs.pi.dev/latest/models-configuration)和 [Pi 用户设置](https://docs.pi.dev/latest/settings)。

## 常见场景与协作

### 录入和轮换密钥

先[初始化工作区 age 密钥](../../../secrets.md)，在发起端为每家服务商录入独立条目。以下命令会打开编辑器，每次只填入对应密钥。

```bash
dotm secret edit secrets/openai.api_key.age
dotm secret edit secrets/anthropic.api_key.age
dotm secret edit secrets/google.api_key.age
```

轮换时只需更新相应条目，运行 `dotm plan --host workstation --sudo` 核对变更，再运行 `dotm apply --host workstation --sudo`。以 Alice 身份启动 Pi，输入 `/model` 核对模型列表。

### 接入自定义网关

用独立的服务商 ID 区分公司网关和官方接口。把示例中的地址、协议和模型 ID 换成网关实际提供的值，并为它单独录入 `company.api_key`。

```ruby
for_user "alice" do
  use_module "ai/pi",
             providers: {
               openai: { api_key_secret: "@/secrets/openai.api_key.age" },
               company: {
                 baseUrl: "https://api.example.com/v1",
                 api: "openai-completions",
                 api_key_secret: "@/secrets/company.api_key.age",
                 models: [
                   {
                     id: "model-a",
                     name: "Company Model A",
                     reasoning: true,
                     input: ["text", "image"],
                     contextWindow: 128000,
                     maxTokens: 16384
                   },
                   { id: "model-b", name: "Company Model B" }
                 ]
               }
             },
             extra_config: { defaultProvider: "company", defaultModel: "model-a" }
end
```

### 保留现有登录

Pi 通常依次使用命令行 `--api-key`、`auth.json` 中保存的凭据、`models.json` 中的 `apiKey`，最后查看环境变量。若已登录 OpenAI，想切换到部署的 OpenAI API key，可在 Pi 中运行 `/logout` 并只选 OpenAI。其他服务商的登录可以保留。[Pi 凭据优先级](https://docs.pi.dev/latest/models)

### 多个 feature 共用同一份配置

假设两个 feature 分别声明了 `openai` 和 `anthropic`。某台主机只需要 OpenAI 时，在该主机的用户上下文中取消 `anthropic`，同时调整启动模型。

```ruby
for_user "alice" do
  use_module "ai/pi",
             providers: { anthropic: nil },
             extra_config: { defaultProvider: "openai", defaultModel: "gpt-5.4" }
end
```

## 安全边界、迁移与撤回

> [!WARNING]
> 首次应用会整份接管声明对应的文件。先确认 `PI_CODING_AGENT_DIR` 指向默认目录或未设置，再迁入要保留的服务商和设置。不要把已有登录的服务商 ID 指到其他网关，以免 Pi 把原凭据发往新地址。目标端的 `models.json` 含明文 API key，切勿提交到版本库。

### 备份、撤回与恢复

<!--@include: ../../../../spec/ai/pi.md#withdrawal-->

## 相关页面

- [内置配置单元总览](../../index.md)
- [敏感配置与密钥管理](../../../secrets.md)
- [配置组合示例](../../../examples.md)
- [Pi 模块权威规范](https://github.com/xingjianxu/dotm/blob/master/docs/spec/ai/pi.md)

## 实际系统操作与产出文件

该模块（`scope :user`）用于安装 `pi-coding-agent-bin` AUR 包，并在传入非空 `providers` 或 `extra_config` 时为目标账号写入 `~/.pi/agent/` 下的 JSON 配置文件；仅调用默认参数时只安装包，不创建任何目录或文件。

### 实际配置操作

- **软件包管理**：`package:` 非 `nil`（默认 `"pi-coding-agent-bin"`）时，声明 `aur_packages "pi-coding-agent-bin"`；若存在有效 `providers` 或 `extra_config`，同时声明 `packages "python"` 用于校验。传入 `package: nil` 时省略以上全部包声明。
- **目录与文件写入**：仅当合并后存在有效 `providers`（未全部被置为 `nil`）或有效 `extra_config` 时，以 `0700` 创建 `~/.pi` 和 `~/.pi/agent`，并以 `0600` 写入对应的 JSON 文件（无注释头，无符号链接）。`api_key_secret` 以 `secret(..., format: :json_string)` 嵌入 JSON。
- **服务与系统命令 / 动作**：无服务管理、无环境变量声明、无 `action`。
- **校验动作**：写入每个 JSON 文件前运行只读校验 `/usr/bin/python -I -c <validate.py> <models|settings> %s`——`models` 检查非空 JSON 对象及每个 `provider.apiKey` 合法性（可见 ASCII、不以 `!` 开头、不含 `$`）；`settings` 检查非空 JSON 对象。

### 产出文件与目录

| 路径 | 类型与权限 | 生成条件 | 用途与内容来源 |
| --- | --- | --- | --- |
| `~/.pi` | 目录，`0700`（目标用户） | 存在有效 `providers` 或 `extra_config` | Pi 用户配置根目录 |
| `~/.pi/agent` | 目录，`0700`（目标用户） | 存在有效 `providers` 或 `extra_config` | Pi Agent 配置目录 |
| `~/.pi/agent/models.json` | 文件，`0600`（目标用户） | 合并后 `providers` 非空 | 由 `json_content({"providers" => ...})` 生成，含解密后的 `apiKey` |
| `~/.pi/agent/settings.json` | 文件，`0600`（目标用户） | 合并后 `extra_config` 非空 | 由 `json_content({}, merge: settings)` 生成（仅允许受控设置键） |

模块自身无其他运行时副作用文件（`validate.py` 为纯只读校验）；若首次覆盖已有文件，dotm 会自动留存 `.bak`（含敏感项时为加密备份）。
