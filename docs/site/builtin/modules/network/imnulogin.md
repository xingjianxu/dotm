# `network/imnulogin` {#builtin-network-imnulogin}

在 Arch 主机上定时登录内蒙古师范大学校园网。任意用户也可直接运行 `imnulogin`，账号和站点配置由系统服务读取。

<BuiltinMeta
  kind="Module"
  scope="system"
  call='use_module "network/imnulogin", credentials_secret: ..., site_secret: ...'
  path="builtin/modules/network/imnulogin/module.rb"
  pkg="python、polkit"
  pkg-source="official"
  validate="Python 凭据与站点配置校验器"
  targets="/etc/imnulogin/credentials · /etc/imnulogin/site.json · /usr/local/lib/imnulogin/login.py · /usr/local/bin/imnulogin · /etc/polkit-1/rules.d/50-imnulogin.rules · /etc/systemd/system/imnulogin.service · /etc/systemd/system/imnulogin.timer"
/>

> [!NOTE]
> 用 `use_module "network/imnulogin"` 引用内置模块。工作区的同名模块用 `use_module "@/network/imnulogin"` 引用。

## 快速示例

::: code-group

~~~ruby [hosts/campus.rb]
use_module "network/imnulogin",
  credentials_secret: "@/secrets/imnu.credentials.age",
  site_secret: "@/secrets/imnu.site.age"
~~~

~~~ini [生成的 imnulogin.timer 节选]
[Timer]
OnBootSec=1min
OnUnitActiveSec=1h
Persistent=true
~~~

:::

## 参数参考

<!--@include: ../../../../spec/network/imnulogin.md#params-->

## 受管资源与生效机制

### 受管资源

<!--@include: ../../../../spec/network/imnulogin.md#resources-->

### 校验与生效

<!--@include: ../../../../spec/network/imnulogin.md#validation-->

[系统服务与定时器](../../../ruby-api.md#systemd-与变更动作) · [落盘前校验](../../../ruby-api.md#file-validation)

## 常见场景与协作

### 迁移旧客户端的两份配置

先为工作区和目标机准备 age 密钥。用 `dotm secret edit secrets/imnu.credentials.age` 输入原凭据的两行内容，再用 `dotm secret edit secrets/imnu.site.age` 写入站点 JSON。下面的门户地址和字段值为虚构示例，部署前替换为实际站点的值。

~~~json
{
  "origin": "http://portal.example.org:8080",
  "authorization": "example-authorization",
  "query": {
    "nasip": "192.0.2.10",
    "url": "http://example.org/",
    "wlanacname": "example-controller",
    "ssid": "example-network",
    "mac": "020000000001"
  },
  "form": {
    "nasip": "example-form-nasip",
    "url": "example-form-url",
    "wlanacname": "example-form-controller",
    "ssid": "example-form-network",
    "mac": "example-form-mac"
  },
  "referer_url": "http://example.org/generate_204"
}
~~~

从旧客户端的初始化请求提取 `origin` 和 `query`，从登录请求的 JSON 取 `form`，从登录请求头取 `authorization`，并把 `Referer` 查询字符串的 `url` 填入 `referer_url`。查询参数先按 URL 规则解码一次，登录 JSON 中的站点字段原样录入。完成后在工作区预览并应用。

~~~bash
dotm plan --host campus --sudo
dotm apply --host campus --sudo
~~~

[初始化密钥与录入敏感项](../../../secrets.md)

### 手动登录

在目标机直接运行 `imnulogin`。命令等待本次服务启动的结果。有日志读取权限的管理员可用 `journalctl -u imnulogin.service -n 20` 查看失败阶段。

### 暂停自动登录

在主机声明中设定 `enabled: false` 并应用，暂停定时触发和快速重试。恢复时将 `enabled:` 改回 `true`。

## 安全边界、迁移与撤回

> [!WARNING]
> 当前门户通过 HTTP 传输登录数据。确认目标网络可信，并核对现有客户端和定时器再启用模块。若远程维护依赖校园网，先保留本地控制台或备用连接。

### 备份、撤回与恢复

<!--@include: ../../../../spec/network/imnulogin.md#withdrawal-->

## 相关页面

- [内置配置单元总览](../../index.md)
- [NetworkManager 内置模块](./networkmanager.md)
- [软件包、服务和动作的组合示例](../../../examples.md)
- [imnulogin 内置模块规范](https://github.com/xingjianxu/dotm/blob/master/docs/spec/network/imnulogin.md)

## 实际系统操作与产出文件

该模块（`scope :system`）安装 `python` 与 `polkit`，部署加密的校园网认证凭据与站点参数、登录脚本、命令入口及 Polkit 规则，并注册由 systemd timer 调度的 `imnulogin.service`。

### 实际配置操作

- **软件包管理**：`package:` 非 `nil`（默认 `"python"`）时声明 `packages params[:package], "polkit"`；传入 `package: nil` 时同时省略 `"python"` 与 `"polkit"`。无 AUR 包声明。
- **目录与文件写入**：所有路径属主为 `root:root`（无符号链接）。即使 `enabled: false`，仍会部署全部目录、凭据、脚本、Polkit 规则及两个 systemd 单元，仅把 service 改为 `Restart=no` 并禁用 timer。
- **Polkit 授权**：写入 `/etc/polkit-1/rules.d/50-imnulogin.rules`，允许任意本地/调用者通过 `pkexec` 免密以 root 执行 `/usr/local/bin/imnulogin`（无参数），该入口再清空环境变量后触发 `systemctl start imnulogin.service`。
- **服务与系统命令 / 动作**：
  - `systemd.service "imnulogin.service"`：`Type=oneshot`、`DynamicUser=true`、`NoNewPrivileges=true`、`PrivateTmp=true`、`ProtectHome=true`、`LimitCORE=0`，通过 `LoadCredential` 注入 `credentials` 与 `site.json`，执行 `/usr/bin/python -I /usr/local/lib/imnulogin/login.py --timeout <timeout>`；
  - `systemd.timer "imnulogin.timer"`（按 `enabled:` 启用或禁用）：按 `boot_delay` 与 `interval` 定时触发 `imnulogin.service`（`Persistent=true`）。
  - 模块本身不声明 `action`。
- **校验动作**：`credentials` 与 `site.json` 落盘前分别执行 `/usr/bin/python -I -c <validate.py> <credentials|site> %s`，检查文件体积上限、行数、唯一 JSON 键及必填字段格式。

### 产出文件与目录

| 路径 | 类型与权限 | 生成条件 | 用途与内容来源 |
| --- | --- | --- | --- |
| `/etc/imnulogin` | 目录，`root:root`，`0700` | 始终 | 校园网登录敏感配置目录 |
| `/etc/imnulogin/credentials` | 文件，`root:root`，`0600` | 始终 | 解密后的两行账号凭据（来自 `credentials_secret`） |
| `/etc/imnulogin/site.json` | 文件，`root:root`，`0600` | 始终 | 解密后的站点参数 JSON（来自 `site_secret`） |
| `/usr/local/lib/imnulogin` | 目录，`root:root`，`0755` | 始终 | 登录脚本目录 |
| `/usr/local/lib/imnulogin/login.py` | 文件，`root:root`，`0755` | 始终 | 由 `validate.py` 与 `login.py` 拼接生成的执行脚本（仅发起 HTTP 请求，不写磁盘） |
| `/usr/local/bin/imnulogin` | 文件，`root:root`，`0755` | 始终 | 来自 `imnulogin.sh` 的手动触发入口（通过 `pkexec` 调起 `imnulogin.service`） |
| `/etc/polkit-1/rules.d/50-imnulogin.rules` | 文件，`root:root`，`0644` | 始终 | 允许免密 `pkexec /usr/local/bin/imnulogin` 的 Polkit 规则 |
| `/etc/systemd/system/imnulogin.service` | systemd 单元 | 始终 | 校园网一次性登录服务单元 |
| `/etc/systemd/system/imnulogin.timer` | systemd 单元 | 始终 | 定时调度登录的 timer 单元（随 `enabled:` 启停） |

运行时副作用：`imnulogin.timer` 启用时会在 `/etc/systemd/system/timers.target.wants/` 下维护符号链接，且因 `Persistent=true` 由 systemd 记录定时器时间戳；`login.py` 自身不写入任何文件。首次覆盖敏感文件时 dotm 会留存加密备份。
