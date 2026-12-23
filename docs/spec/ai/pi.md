# Pi 多服务商配置与认证

## 定位与作用域

`ai/pi` 为目标用户安装 Pi Coding Agent，按需管理服务商、模型和用户设置。固有作用域为 `scope :user`。同一主机、同一用户的调用合并为一个实例。[module 参数裁决规则](../declarations.md#modules)

```ruby
for_user "alice" do
  use_module "ai/pi", providers: { openai: { api_key_secret: "@/secrets/openai.api_key.age" } }
end
```

先为目标用户[录入 age 条目](../secrets.md)。只需安装时可省略全部参数。配置格式参见 Pi 的[模型配置](https://docs.pi.dev/latest/models-configuration)和[设置参考](https://docs.pi.dev/latest/settings)。

## 参数与逃生舱

<!-- #region params -->

| 参数 | 类型 | 默认值 | 说明 |
| --- | --- | --- | --- |
| `package:` | `String \| nil` | `"pi-coding-agent-bin"` | 仅接受默认包名或 `nil`。传入 `nil` 时跳过本模块的全部包声明，目标机须自行提供 Pi 和配置校验用的 Python。 |
| `providers:` | `Hash` | `{}` | `by_key` 按服务商 ID 合并，对应 `models.json` 的 `providers` 对象。 |
| `extra_config:` | `Hash` | `{}` | `by_key` 按顶层设置名合并，对应 `settings.json` 的根对象。 |

主机可用同键覆盖或用 `nil` 取消继承项，键的类型和拼写须与原声明一致。每家服务商的配置作为整体裁决。同键不同值须由主机裁决，拒绝大小写变体及 String/Symbol 同名键。合并仅针对工作区声明，已有磁盘配置不会参与合并。

### 服务商配置

服务商 ID 以小写 ASCII 字母或数字开头，其余字符还可使用 `.`、`_`、`-`。Pi 内置的 API key 服务商（如 `openai` 和 `anthropic`）只需声明 `api_key_secret:`，模型目录由 Pi 提供。新增自定义服务商时，还需提供 `baseUrl`、`models` 以及服务商级或逐模型的 `api`。

| 参数 | 类型 | 默认值 | 说明 |
| --- | --- | --- | --- |
| `api_key_secret:` | `String` | **必填** | API key 的密文路径，支持相对 `.age` 路径或 `@/` 工作区路径。目标端解密后填入原生 `apiKey`。禁止直接传入 `apiKey` 或 `headers`。 |
| `name:` | `String` | 省略 | 服务商显示名。 |
| `baseUrl:` | `String` | 省略 | API 根地址。使用 HTTPS，仅 `localhost`、`127.0.0.1` 和 `[::1]` 可用 HTTP。禁止 URL 用户信息、查询和片段。 |
| `api:` | `String` | 省略 | Pi 的协议标识，例如 `"openai-completions"` 或 `"openai-responses"`。 |
| `authHeader:` | `Boolean` | 省略 | 是否将密钥作为 Bearer 凭据发送。 |
| `compat:` | `Hash` | 省略 | 服务商级兼容性设置，模型可按字段覆盖。 |
| `models:` | `Array<Hash>` | 省略 | 新增模型，或替换同 ID 的模型。数组不能为空，每项须提供唯一的 `id`。 |
| `modelOverrides:` | `Hash` | 省略 | 按模型 ID 覆盖已有模型的部分属性。ID 写在映射键上，值中不得指定 `id`、`api` 或 `baseUrl`。 |

### 模型与兼容性

`models` 中的模型可逐项指定 `api`、`baseUrl`，地址限制与服务商级相同。`models` 和 `modelOverrides` 都可设置以下属性。

- `name` 为显示名，`reasoning` 为布尔值，`contextWindow` 和 `maxTokens` 为正整数。`input` 为非空数组，允许 `"text"` 和 `"image"`。
- `thinkingLevelMap` 用下表中的思考等级作键，值为服务商接受的字符串，传入 `nil` 会生成 JSON 的 `null` 并隐藏该等级。
- `cost` 使用每百万 token 的美元价格。新模型须同时提供 `input`、`output`、`cacheRead`、`cacheWrite`，可选 `imageOutput`。覆盖已有模型时可以只改其中几项。价格均为非负数。
- `compat` 支持布尔开关（如 `supportsStore`）、`maxTokensField`（`"max_tokens"` 或 `"max_completion_tokens"`）和 `thinkingFormat`。具体兼容性取决于所选协议和 Pi 版本。

### 用户设置

`extra_config:` 仅接受以下 Pi 设置。模块将通过校验的设置递归合并到空 JSON 对象中，数组整体替换。

| 参数 | 类型 | 默认值 | 说明 |
| --- | --- | --- | --- |
| `defaultProvider:` | `String` | 省略 | 新会话的默认服务商 ID，通常与 `defaultModel` 一起设置。 |
| `defaultModel:` | `String` | 省略 | 服务商提供的模型 ID。 |
| `defaultThinkingLevel:` | `String` | 省略 | 支持 `"off"`、`"minimal"`、`"low"`、`"medium"`、`"high"`、`"xhigh"`、`"max"`。实际可用等级取决于模型。 |
| `enabledModels:` | `Array<String>` | 省略 | 启动选择和循环切换使用的模型匹配模式，数组不能为空。 |
| `theme:` | `String` | 省略 | Pi 主题名称。 |
| `hideThinkingBlock:` | `Boolean` | 省略 | 是否隐藏思考内容。 |
| `quietStartup:` | `Boolean \| String` | 省略 | 使用布尔值控制启动信息，或用 `"header"` 保留标题。 |

<!-- #endregion params -->

## 受管资源与生效机制

### 受管资源

<!-- #region resources -->

| 资源 | 属主与权限 | 触发条件 | 说明 |
| --- | --- | --- | --- |
| AUR 包 `pi-coding-agent-bin` | paru 安装，pacman 记录 | 使用默认包 | 提供 `pi` 命令。 |
| 官方包 `python` | pacman 管理 | 使用默认包且生成配置 | 提供落盘前校验器的运行环境。 |
| `~/.pi/`、`~/.pi/agent/` | 目标用户，`0700` | 生成任一文件 | 使用 Pi 默认的用户级配置目录。 |
| `~/.pi/agent/models.json` | 目标用户，`0600` | 合并后仍有服务商 | 整份敏感文件，包含各服务商的模型配置和解密后的 API key。 |
| `~/.pi/agent/settings.json` | 目标用户，`0600` | 合并后仍有用户设置 | 整份普通文件，包含声明的 Pi 设置。 |

模块保留 `auth.json`、会话、扩展和项目级配置。Pi 对同一服务商已保存的登录凭据优先于 `models.json` 中的密钥。

<!-- #endregion resources -->

### 校验与生效

<!-- #region validation -->

- 发起端检查参数、键冲突、配置结构和 age 引用，以确定性 JSON 生成配置，构建缓存可复用。配置包仅携带密钥的密文。
- 首次安装 AUR 包时，目标机需准备 paru、Git、sudo、base-devel 及非 root 构建账号。可通过目标端 `aur_user` 或主机 `default_user` 指定账号。
- 目标端逐文件执行 `validate:`，用 Python 离线检查暂存的 JSON。密钥去除末尾换行后须为非空、无空格的单行可打印 ASCII 字符串，禁止以 `!` 开头或包含 `$`，以免 Pi 将其解释为命令或环境变量插值。敏感文件的预览和校验诊断隐藏内容。校验失败时保留该文件原件，本次不给它创建覆盖备份。已成功发布的其他文件保持生效。
- 重新启动 Pi 读取配置，无需重载服务。以目标用户运行 `pi --offline --list-models` 检查可选模型。服务商目录和协议支持由已安装的 Pi 决定，离线校验不会向服务商验证密钥或模型访问权限。

<!-- #endregion validation -->

## 安全边界、备份与撤回

<!-- #region withdrawal -->

首次覆盖现有文件时，dotm 在原目录保存 `.bak`，同名已占用则顺延至 `.bak.1` 等。`models.json` 的备份用工作区 age 公钥加密。`settings.json` 使用普通差异和备份，预览前应移走旧设置中的敏感信息。

1. 撤回一家服务商或一项设置时，移除对应声明或由主机用同键 `nil` 取消。同步调整默认模型和服务商。仍有其他项时重写对应文件，最后一项撤回时处理该文件的删除候选。保留文件会保留其中的密钥。
2. 撤回整模块时，移除该用户的所有 `use_module "ai/pi"` 调用，预览后应用，逐项确认文件的保留或删除。已安装的软件包、目录及 Pi 登录状态继续保留。要让旧密钥失效，须在服务商处撤销。
3. 恢复接管前的配置时，先结束相应文件的管理。用 `dotm secret decrypt <备份路径> -o <新文件>` 解密模型配置备份，设置文件从普通备份还原。核对目标用户属主和 `0600` 权限后移回原路径。
4. 以目标用户启动 Pi，核对启动模型和 `/model` 列表。如身份与预期不符，检查 Pi 保存的登录及当前环境变量。

<!-- #endregion withdrawal -->
