# GitHub CLI 登录与配置

## 定位与作用域

`dev/gh` 安装 Arch 的 GitHub CLI，并按需部署目标用户的登录令牌。固有作用域为 `scope :user`，每台主机的每个目标用户各有一个实例。多处引用按 [module 参数裁决规则](../declarations.md#modules) 汇总。

```ruby
default_user "alice"
age_key user: "alice"

use_module "dev/gh", credentials: {
  "github.com" => { username: "alice", token_secret: "gh.token" }
}
```

## 参数与逃生舱

<!-- #region params -->

| 参数 | 类型 | 默认值 | 说明 |
| --- | --- | --- | --- |
| `package:` | `String \| nil` | `"github-cli"` | 安装 Arch 官方 `github-cli` 包，有配置要写入时也安装用于校验的 `python`。传入 `nil` 跳过两个包声明，目标端需自行提供所需程序。 |
| `credentials:` | `Hash<String 或 Symbol, Hash 或 nil>` | `{}` | **`by_key`**。每个 GitHub 站点声明一个账号和用户级 age 条目。用原键及 `nil` 取消继承的站点。 |
| `extra_config:` | `Hash<String 或 Symbol, String 或 nil>` | `{}` | **`by_key`**。向原生 `config.yml` 合并 `editor`、`pager`、`browser` 三个选项。用原键及 `nil` 取消继承的选项。 |

### 站点和账号

站点键使用 `github.com`、企业租户名（如 `example.ghe.com`）或 Enterprise Server 的 ASCII 主机名。填写 `gh` 识别的规范主机名，如 `api.github.com` 对应 `github.com`。输出中的主机名一律小写，大小写或 String/Symbol 变体的重复键会被拒绝。

| 参数 | 类型 | 默认值 | 说明 |
| --- | --- | --- | --- |
| `username:` | `String` | **必填** | GitHub 登录名，首字符为 ASCII 字母或数字，后续可用字母、数字、下划线和连字符，可带 `[bot]` 后缀。 |
| `token_secret:` | `String` | **必填** | 用户级 age 条目的名称。只接受密文条目引用。 |

主机覆盖某个站点时，提供该站点的完整账号映射。各项令牌使用所属目标用户的 age 授权。若需要首次覆盖旧文件，所有令牌授权须有共同接收方，供旧文件加密备份。

### CLI 选项

`extra_config:` 中的值是单行字符串，例如 `editor: "nvim -f"`。只在存在有效选项时接管整份 `config.yml`。账号和凭据只通过 `credentials:` 管理。

<!-- #endregion params -->

## 受管资源与生效机制

### 受管资源

<!-- #region resources -->

| 资源 | 属主与权限 | 触发条件 | 说明 |
| --- | --- | --- | --- |
| 官方包 `github-cli` | — | 使用默认包 | 提供 `/usr/bin/gh`。 |
| 官方包 `python` | — | 使用默认包且有配置写入 | 提供落盘前检查所用的 `/usr/bin/python`。 |
| `~/.config/gh/` | 目标用户，`0700` | 有凭据或 CLI 选项 | GitHub CLI 的默认配置目录。 |
| `~/.config/gh/hosts.yml` | 目标用户，`0600` | 有有效凭据 | 原生站点认证文件。每个站点包含当前账号和该账号的令牌。 |
| `~/.config/gh/config.yml` | 目标用户，`0600` | 有有效 CLI 选项 | 原生全局选项文件。 |

<!-- #endregion resources -->

### 校验与生效

<!-- #region validation -->

- 只启用模块时安装软件包。声明配置后，发起端校验参数并生成确定性的 YAML 兼容内容，构建缓存可复用。配置包使用对目标用户授权的 age 密文。
- 目标端解密后移除令牌末尾连续的 CR 和 LF。落盘前以目标用户校验暂存文件的结构及令牌格式。令牌须为非空的可打印 ASCII 文本，并且不能含空白。校验失败时，原件与已有备份保留，敏感文件的诊断输出被屏蔽。
- 应用完成后，使用默认配置目录的 `gh` 进程直接读取受管文件。配置应用无需访问 GitHub。令牌有效期、权限及账号归属以 GitHub 对实际请求的结果为准。
- `GH_CONFIG_DIR` 或 `XDG_CONFIG_HOME` 指向其他目录时，`gh` 从相应目录读取文件。GitHub CLI 的令牌环境变量优先于文件凭据。系统密钥环里同名账号的凭据还可能影响按用户名查询的结果。

<!-- #endregion validation -->

## 安全边界、备份与撤回

<!-- #region withdrawal -->

启用凭据会接管整份 `hosts.yml`。首次覆盖现有文件时，dotm 在原位保存 age 加密备份。目标端受管文件本身含明文令牌，访问权限为 `0600`。首次应用前，确认需保留的账号都已声明，并记录仍由 GitHub CLI 密钥环存储的账号。

1. 轮换令牌时更新对应的 age 条目并重新应用。撤回单个站点时移除该站点的有效声明，或使用同键的 `nil` 取消继承。其余声明继续生成登录文件。
2. 撤回最后一条凭据或整模块后，在预览和应用时核对并确认删除候选，决定是否移除登录文件。撤回全部 CLI 选项时，`config.yml` 也按该流程处理。配置目录和已安装的包会保留。
3. 撤回管理后，如需取回旧登录文件，用 `dotm decrypt <备份路径> -o <恢复路径>` 解密到新文件。确认所有者及 `0600` 权限后，用该文件恢复 `hosts.yml`。若曾经依赖系统密钥环，恢复时也要确认对应凭据可用。
4. 以目标用户运行 `gh auth status --hostname github.com` 或对应企业站点命令检查登录。使用 GitHub 的令牌设置管理服务端有效期和吊销。需要由 `gh auth login` 重新管理登录时，先撤回 dotm 对该文件的管理。

<!-- #endregion withdrawal -->

[GitHub CLI 登录文档](https://cli.github.com/manual/gh_auth_login) · [GitHub CLI 环境变量](https://cli.github.com/manual/gh_help_environment) · [age 敏感配置](../secrets.md)
