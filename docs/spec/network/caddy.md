# `network/caddy` 内置模块

## 定位与作用域

`scope :system`，每台主机汇总为一个 Caddy 实例。通过原生 Caddyfile 或快捷声明配置 HTTP 站点，沿用所选软件包提供的 `caddy.service`。管理完整可组合的 Caddyfile，允许定义全局选项，避免接管系统服务定义。

```ruby
use_module "network/caddy"
```

通过 `hosts:` 配置站点，或通过 `caddyfile:` 提供现有原生配置。下面是单站点的写法。

```ruby
use_module "network/caddy", hosts: {
  "api.example.com" => {reverse_proxy: "127.0.0.1:3000"}
}
```

[内置软件包文件维护规则](../builtin.md#package-owned-files) · [Issue #140](https://github.com/xingjianxu/dotm/issues/140)

新版主机和 feature 可通过 `web` 声明反向代理和静态目录。Arch 适配后的站点进入本模块的 `hosts:`，继续与显式 `use_module "network/caddy"` 合并。插件、原生 Caddyfile 和站点正文使用显式模块参数。[顶层站点声明](../top-level-dsl.md#web)

## 参数与逃生舱

<!-- #region params -->

| 参数 | 类型 | 默认值 | 说明 |
| --- | --- | --- | --- |
| `package:` | `String \| nil` | `"caddy"` | 官方 `"caddy"` 或 AUR `"caddy-cloudflare"`。传 `nil` 时目标端须先安装兼容的 `/usr/bin/caddy`、`caddy:caddy` 账号和 `caddy.service`，以及仅服务账号能访问的 `/var/lib/caddy`。使用 Cloudflare 凭据时，兼容服务应读取下述环境文件。 |
| `caddyfile:` | `String \| nil` | `nil` | 完整原生配置，可用 `resource_text("Caddyfile")` 读取。省略时生成 Unix 管理套接字设置。 |
| `hosts:` | `Hash` | `{}` | **`by_key`** 按站点地址合并，主机可替换整条，或用同键 `nil` 撤回继承条目。 |
| `on_change:` | `Symbol` | `:reload` | 配置变化后平滑重载。可用 `:restart` 切换管理端点或应用 `admin off` 配置。 |
| `extra_config:` | `String \| Array<String> \| nil` | `nil` | 追加在最终文件末尾。接受注释、空行、`/etc/caddy/conf.d/` 下的单级文件或带扩展名的 glob 导入，例如 `import /etc/caddy/conf.d/*.caddy`。 |

### `caddy.host` 和 `hosts:`

无版本标记的主机和 feature（含拆分文件）可调用 `caddy.host(address, **site)`，等价于 `use_module "network/caddy", hosts: { address => site }`。新版主机和 feature 可显式传入 `hosts:` 调整单站点，工作区 module 可用同样的方式声明静态依赖。模块的站点地址为单个字符串，支持域名、通配子域、IP、括号内的 IPv6、`:端口` 及可选的 `http://` 或 `https://`。带路径或多个地址的站点使用原生 Caddyfile。字面地址大小写变体视为冲突。

每条站点声明恰含以下一项：

| 参数 | 类型 | 默认值 | 说明 |
| --- | --- | --- | --- |
| `reverse_proxy:` | `String \| Array<String>` | **三选一** | 单个或非空上游列表，按首次出现顺序去重。复杂的 matcher 或上游选项可用原生正文。 |
| `file_server:` | `String` | **三选一** | 目标端绝对目录，须在服务的可读范围内。生成 `root` 与 `file_server`。 |
| `body:` | `String` | **三选一** | 原生站点块内部的指令，可从调用方资源读取。外层地址与大括号由模块生成。 |

完整配置、按地址排序的站点块、扩展内容依次渲染。混用多个站点时，原生站点也须用大括号。仅保留模块而撤回全部站点时，生成无 HTTP 站点的配置。相对 `import` 以 `/etc/caddy` 为基准，引用文件由调用方另行安装且须在校验时已可读。仅变更外部导入文件时，由其声明方触发服务重载。

<!-- #endregion params -->

## 受管资源与生效机制

### 受管资源

<!-- #region resources -->

| 资源 | 属主与权限 | 触发条件 | 说明 |
| --- | --- | --- | --- |
| `/etc/caddy/Caddyfile` | 继承目标机属性 | 启用模块 | 原生主配置，关联选定的 Caddy 包与 `caddy.service`。凭据由目标端单独提供。 |
| `caddy.service` | 发行版软件包管理 | 启用模块 | 启用并确保运行。检测到 `caddy-api.service` 在运行时拒绝启用。 |
| `apply-caddy-config` | root | Caddyfile 内容变化 | 使用原生服务入口热重载或重启。失败可按 dotm 动作重试流程重试。 |

<!-- #endregion resources -->

### 校验与生效

<!-- #region validation -->

- 结构化 `hosts:` 与 `caddy.host` 按生效站点地址计算监听端口，跳过值为 `nil` 的撤回项。未写端口时，`http://` 登记 `80`，其他地址登记 `80` 和 `443`。显式指定端口时登记该端口。
- 使用模块生成的默认 Caddyfile 时，带非 `80` 显式端口的域名（含通配域名）在 `https://` 或省略协议时还会登记 HTTP 重定向端口 `80`。例如 `example.test:8443` 登记 `80` 和 `8443`。纯端口、IP 字面量和 `http://` 地址只登记其显式端口。传入自定义 `caddyfile:` 时不推断额外重定向端口，也不解析自由文本。去重后的端口以 `:caddy` 登记并参与整机冲突检查。
- 目标机缺少所选包时，应用先安装软件包，再接管可确认来自该次安装的 Caddyfile。切换互斥包时，显式用包管理器迁移并重启服务，使运行进程加载新二进制。
- 发起端检查结构化参数并复用构建缓存。普通的 `plan` 不执行 Caddy 校验。目标端通过临时 systemd 服务，采用服务的身份、文件系统限制及 XDG 路径对同目录的暂存文件执行 `caddy validate --adapter caddyfile`。校验会初始化配置引用的模块，需要独占资源的插件可能要求先停止现有进程。
- 通过校验后再备份并发布。Caddyfile 内容变更后，`apply-caddy-config` 对运行中的服务执行重载或重启。保留当前管理端点的配置可直接通过现有服务热重载。官方包默认使用 `unix//run/caddy/admin.socket`。AUR 包及 `package: nil` 的生成配置使用 `unix//var/lib/caddy/admin.socket`，接管已在默认 TCP 端点运行的 AUR 服务时选 `:restart`。传入完整 Caddyfile 时可在其中沿用当前端点，或使用 `:restart` 切换。
- Cloudflare 插件使用 `{env.CF_API_TOKEN}`，AUR 服务和暂存校验共同读取目标机的 `/var/lib/caddy/envfile`。文件由管理员提供，使用 `root:root 0600`。暂存校验屏蔽原始诊断，凭据不得直接放入工作区文件或参数。暂存校验和热重载前都会检查当前进程和凭据文件的 Cloudflare token 是否一致，防止进程将旧凭据写入错误日志。变更凭据时使用 `:restart`。仅变更外部凭据文件时，请先验证再显式重启服务。
- Arch LiveCD 安装时，暂存文件仍由 `caddy validate` 在目标根以 `caddy:caddy` 和服务的 XDG 路径校验。独立挂载命名空间隔离家目录和临时目录，只开放服务所需的写入路径。离线读取的凭据文件仅接受 `CF_API_TOKEN=值`、`CF_ZONE_TOKEN=值`、空行和整行 `#` 注释，值为字母、数字、下划线或连字符组成的字面量。校验失败保留原文件并屏蔽原始输出。应用动作在安装报告中标为跳过，首次启动由原生服务加载。

<!-- #endregion validation -->

## 安全边界、备份与撤回

<!-- #region withdrawal -->

首次接管 `/etc/caddy/Caddyfile` 时保存已有原件。接管前核对端口、管理端点、导入目录、证书和正在服务的域名。

1. 移除快捷声明，或在主机上用同键 `nil` 撤回继承的单站点，再应用。
2. 移除整模块时，在撤回提示中保留 Caddyfile。软件包和服务的启用状态继续由目标机管理。
3. 从原件恢复 `/etc/caddy/Caddyfile`，检查配置后重载。若恢复涉及管理端点切换则重启。
4. 实机检查 HTTP、HTTPS、服务状态和证书数据目录。变更承担管理访问的站点时保留独立 SSH 或控制台入口。

<!-- #endregion withdrawal -->
