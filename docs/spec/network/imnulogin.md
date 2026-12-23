# `network/imnulogin` 内置模块

## 定位与作用域

`network/imnulogin` 在 Arch 主机上登录内蒙古师范大学校园网。它声明 `scope :system`，同一台主机的有效调用合并为一个实例，使用一套站点配置和一份账号凭据。任意本地用户可手动触发登录，定时器也可调用同一个服务。模块随 dotm 提供登录客户端和完整 systemd 单元，Python 和 polkit 软件包原有的文件保持原样。[内置模块解析与合并](../declarations.md#builtin)

~~~ruby
use_module "network/imnulogin",
  credentials_secret: "@/secrets/imnu.credentials.age",
  site_secret: "@/secrets/imnu.site.age"
~~~

## 参数与逃生舱

<!-- #region params -->

| 参数 | 类型 | 默认值 | 说明 |
| --- | --- | --- | --- |
| `credentials_secret:` | `String` | **必填** | 凭据的密文路径，支持相对 `.age` 路径或 `@/` 工作区路径。解密后为 UTF-8 文本，第一行是用户名，第二行是密码，均不能为空。支持 LF 和 CRLF，末尾换行可省略。文件上限为 16 KiB。 |
| `site_secret:` | `String` | **必填** | 站点配置的密文路径，支持相对 `.age` 路径或 `@/` 工作区路径。解密后为下述站点 JSON。 |
| `enabled:` | `Boolean` | `true` | 启用并启动定时器。设为 `false` 关闭自动登录，仍可手动触发。 |
| `boot_delay:` | `String` | `"1min"` | 开机到第一次自动登录的时间。 |
| `interval:` | `String` | `"1h"` | 距服务上次触发的间隔。 |
| `retry_delay:` | `String` | `"30s"` | 启用自动登录时，服务遇到临时故障后的重试间隔。 |
| `timeout:` | `Integer` | `15` | 选路和每次 HTTP 请求分别使用此超时，单位为秒，范围 1–120。 |
| `package:` | `String \| nil` | `"python"` | 仅接受 Arch 官方包名 `"python"`，同时声明 `polkit`。传入 `nil` 跳过两项包声明，目标机须提前安装兼容的 Python 与 polkit。 |
| `extra_config:` | `Hash` | `{}` | **`by_key`** 只接受 `accuracy_sec` 和 `randomized_delay_sec`，分别设置定时器精度与随机延迟。撤回继承项时沿用原键的类型和拼写，将对应的值设为 `nil`。 |

时间字符串由 1–9 位无前导零的正整数字符和紧随其后的 `s`、`min` 或 `h` 组成，例如 `"5s"`。`extra_config:` 使用相同的时间格式，控制范围仅限上述两个定时器字段。

### 加密站点配置

站点 JSON 上限为 64 KiB，仅接受下列键，均须提供。除 `origin` 外，字符串值最多 4096 个字符。保存时填写自己的门户地址、固定授权头和站点字段值。

| 参数 | 类型 | 默认值 | 说明 |
| --- | --- | --- | --- |
| `origin` | `String` | **必填** | 门户的 HTTP origin，例如 `"http://portal.example.org:8080"`。主机须为 IPv4 或 ASCII 主机名，端口可省略。禁止路径、用户信息、查询字符串或片段。 |
| `authorization` | `String` | **必填** | 登录 POST 请求的 `Authorization` 头值，使用非空可打印 ASCII 字符串，首尾不能有空格。 |
| `query` | `Object` | **必填** | 初始化查询参数，包含且仅包含 `nasip`、`url`、`wlanacname`、`ssid`、`mac` 五个非空可打印字符串。URL 值填入编码前的原文。 |
| `form` | `Object` | **必填** | 登录 JSON 请求体的站点参数，键和值类型与 `query` 相同。按门户实际要求填写对应的原始值或编码值。 |
| `referer_url` | `String` | **必填** | 登录请求 `Referer` 中查询参数 `url` 的值，使用编码前的非空可打印字符串。 |

客户端按路由选择出口 IPv4，查询 `/api/loginForWebVue`，从响应的 `data.authForm.wlanuserip` 获取动态地址，再向同一门户提交 `/api/loginVue/do`。本机出口 IPv4 和门户返回的动态地址由客户端取得。门户返回 HTTP 成功状态且业务码为整数 `1200` 时，客户端报告登录成功。

<!-- #endregion params -->

## 受管资源与生效机制

### 受管资源

<!-- #region resources -->

| 资源 | 属主与权限 | 触发条件 | 说明 |
| --- | --- | --- | --- |
| 官方包 `python` 和 `polkit` | — | `package:` 非 `nil` | 提供登录客户端、离线校验所用解释器和手动启动授权。 |
| `/usr/local/bin/imnulogin` | `root:root`，`0755` | 始终声明 | 不接收参数，启动系统级 `imnulogin.service` 并等待其退出结果。 |
| `/usr/local/lib/imnulogin/` | `root:root`，`0755` | 始终声明 | 存放模块的 Python 客户端。 |
| `/usr/local/lib/imnulogin/login.py` | `root:root`，`0755` | 始终声明 | 由服务调用的 Python 登录客户端。 |
| `/etc/imnulogin/` | `root:root`，`0700` | 始终声明 | 存放目标机解密后的两份配置。 |
| `/etc/imnulogin/credentials` | `root:root`，`0600` | 始终声明 | 两行格式的账号凭据。 |
| `/etc/imnulogin/site.json` | `root:root`，`0600` | 始终声明 | 门户地址、授权头和站点参数。 |
| `/etc/polkit-1/rules.d/50-imnulogin.rules` | `root:root`，`0644` | 始终声明 | 仅授权 `pkexec` 以 root 执行固定的 `imnulogin` 包装程序。 |
| `/etc/systemd/system/imnulogin.service` | `root:root`，`0644` | 始终声明 | `DynamicUser=yes` 的单次登录服务。 |
| `/etc/systemd/system/imnulogin.timer` | `root:root`，`0644` | 始终声明 | 根据 `enabled:` 启用并启动，或禁用并停止。 |

<!-- #endregion resources -->

### 校验与生效

<!-- #region validation -->

- **发起端**。Ruby 校验敏感项路径、布尔值、时间、超时范围和定时器扩展字段。引用保持 `reusable: true`，发起端构建无需 Python 或门户连通性。
- **落盘前**。目标端 Python 校验器检查暂存凭据和站点 JSON，校验失败的文件保留旧内容。Arch LiveCD 安装在目标根内执行同样的离线校验。本地检查验证格式，门户连通性及认证结果由服务运行时核对。
- **服务启动**。systemd 通过 `LoadCredential=` 向动态用户提供两份只读凭据。服务在 `network-online.target` 和 NetworkManager 之后启动，运行时读取当前凭据。客户端拒绝重定向，每个响应体上限为 256 KiB。systemd 启动超时为 `3 × timeout + 5` 秒。失败时仅记录阶段与结果。内部退出码 `0` 表示成功，`78` 表示配置错误，`77` 表示登录接口返回 HTTP 401、403 或非 1200 的整数业务码，`75` 表示网络或其他门户响应异常。启用自动登录时配置错误与认证拒绝不触发快速重试。
- **手动授权**。包装程序通过 `pkexec` 请求执行固定的启动操作。规则不授予 systemd 单元管理权限。普通用户可以触发登录和读取命令的结果，账号密码、授权头和站点配置只供管理员及运行中的登录服务读取。
- **应用与诊断**。定时器依据开机和服务上次触发的单调时间调度，关机期间错过的周期不会补跑。停用定时器时同时停止正在执行的登录服务和待执行的重试。凭据更新在服务下次运行时生效。用 `systemctl status imnulogin.timer` 检查计划，用 `journalctl -u imnulogin.service` 查看有权限读取的脱敏日志。日志、进程参数、预览和状态库不记录凭据或原始门户响应。

<!-- #endregion validation -->

[落盘前校验](../target.md#writes) · [systemd 资源](../system-resources.md#systemd)

## 安全边界、备份与撤回

<!-- #region withdrawal -->

接管前用 `systemctl cat imnulogin.service imnulogin.timer` 检查同名单元，记录原客户端的启动方式、定时器状态和凭据路径。systemd 为启用 `DynamicUser` 的 `imnulogin.service` 默认使用 `imnulogin` 作为用户名和组名。部署前在服务停止时运行 `getent passwd imnulogin` 和 `getent group imnulogin`。若仍查到同名用户或组，暂停部署并请管理员先解决名称冲突，防止服务复用已有身份。首次覆盖已有敏感文件时，dotm 用工作区 age 公钥加密原位备份，在应用结果报告路径。

1. **撤回单项**。删除定时器覆盖，或将继承的 `extra_config:` 条目以同键 `nil` 撤回。用 `enabled: false` 停止自动登录，手动入口仍可使用。更新必填凭据时先录入新的有效敏感项，再更新引用并应用。
2. **撤回模块**。先应用 `enabled: false` 并确认定时器停止。移除调用，预览后接受命令、服务、定时器、polkit 规则和凭据文件的删除候选。确认登录服务已退出，再清理空目录。软件包由管理员按其他用途决定是否保留。
3. **恢复接管前配置**。如需恢复旧内容，用 `dotm secret decrypt -o <受限暂存路径> <备份>` 解密敏感备份。核对原路径、属主和权限，再恢复原客户端和调度状态。
4. **实机核验**。用 `systemctl list-timers --all` 检查只剩计划保留的登录入口，并验证所需的校园网连通性。若远程管理依赖校园网，操作前保留本地控制台或可用的备用连接。门户使用 HTTP，账号密码、授权头和请求数据在链路上传输时为明文，只在可信的校园网连接使用。

<!-- #endregion withdrawal -->

[敏感配置与备份](../secrets.md#secrets) · [删除候选](../target.md#withdrawal)
