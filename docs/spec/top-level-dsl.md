# 顶层 DSL 与 Arch Linux 自动适配

> **目标规范，分阶段实施。** [实施计划 #525](https://github.com/xingjianxu/dotm/issues/525) 跟踪各项能力。本文中的 `dsl 2` 及其示例供实现和验收使用。当前版本的可用语法见 [Ruby 声明](declarations.md)和[网络声明](networks.md)。本文定义新版契约，已发布的语法和配置包不会随本文发布而改变。

用户决定主机应当提供什么能力。dotm 按目标平台选择实现。具体软件的配置由 module 管理。判断一个选项能否进入顶层 DSL 时，先问更换实现后是否还能原样表达、验证和撤回同一个需求。例如 DHCP 地址范围可以，dnsmasq 配置行只能传给对应 module。

<a id="example"></a>

## 从一台网关看各层如何协作

```ruby
# hosts/gateway.rb，目标语法
dsl 2
default_user "alice"

networks do
  lan :home, interface: "enp2s0" do
    address "192.168.50.1/24"
    dhcp 50..200, lease: "24h"
  end
  dns do
    upstream "192.0.2.53"
  end
  firewall do
    allow_input :https, protocol: :tcp, ports: 443
  end
end

web do
  site "api.example.org" do
    reverse_proxy "127.0.0.1:3000"
  end
end
```

这台主机需要一个局域网、地址池、DNS 上游、入站规则和反向代理。Arch 后端分别选择 NetworkManager、dnsmasq、nftables 和 Caddy，按路由角色补齐所需的内核参数。DHCP 和 DNS 合用一个 dnsmasq 实例。声明站点不会替用户开放防火墙，允许 443 也不意味着允许 80。监听、证书签发所需的外部连通性和防火墙授权分别核对。

要指定 Caddy 的重载方式，可在同一主机追加 `use_module "network/caddy", on_change: :restart`。这次调用和站点编译出的调用共享一个实例。原生 Caddyfile、插件和原生站点正文都通过该 module 提供。仅需软件专有配置时，可以直接调用 module，省去高层声明。

<a id="layers"></a>

## 职责与调用方向

```mermaid
flowchart TD
  host[主机] --> feature[feature 组合]
  host --> intent[领域意图]
  feature --> intent
  intent --> resolve[按目标平台选择实现]
  host -->|显式引用或裁决| mods[汇总 module 调用]
  feature -->|引用| mods
  resolve -->|生成调用| mods
  mods -->|每个实例执行一次| resources[具体资源]
  resolve -->|平台原语| resources
  host -->|通用资源| resources
  feature -->|通用资源| resources
  resources --> bundle[自包含配置包]
  bundle --> target[目标预检、预览与应用]
```

| 层 | 输入与产物 | 边界 |
| --- | --- | --- |
| 主机 | 确定目标、用户、作用域、期望状态，组合 feature，显式调用 module 或裁决冲突 | 软件名可作为 module 标识。核心 DSL 不为单个应用添加方法或选项 |
| feature | 按每次调用展开一组意图或 module 引用 | 可按[参数开放规则](declarations.md#feature-module-options)转发选项。原生文件、包清单、服务名及重载命令由 module 持有 |
| 领域 DSL | 收集并校验拓扑、策略、账号、服务、存储等意图，记录来源和相互引用 | 只读查询使用逻辑对象。协议、设备、文件系统及用户要求的路径属于期望状态，配置文件格式和实现专用开关留在 module |
| 平台适配层 | 按主机解析能力，选取实现，把领域对象转换为生成的 module 调用或基础资源 | 只负责选择、参数转换和平台原语映射。不可拼应用配置、读取实机状态或直接写系统 |
| module | 汇总参数，生成软件包、配置、校验、服务和动作，声明端口、输出及撤回规则 | 只依赖静态 module 和资源。不得反向启用 feature、声明高层意图或再次选择平台 |
| 资源与目标端 | 封装具体资源、来源和能力要求，核对实机、预览、应用、恢复 | 只执行已解析的计划。软件包事务、文件原子写入、权限、锁、重试和安装顺序仍由 Rust 执行 |

`include_file` 继承调用方的权限与上下文。拆分文件、模板和嵌套块不能为宿主增加可调用入口。此处约束的是 dotm 声明 API，工作区仍是受信任的 Ruby 代码。

通用原语可直接产生资源。例如普通文件无需创建一个 module。涉及软件格式或生命周期时，必须由 module 产生相应资源。引导、分区、PAM 接入和账号授权等跨资源操作保留专用事务及保护措施。module 提供策略和配置，不能用 shell 动作绕过事务。

<a id="resolution"></a>

## 离线选择与合并

### 目标与候选实现

新版主机入口的首条有效语句为静态的 `dsl 2`。可写 `dsl 2, platform: :arch` 明示目标元数据。省略平台时本期固定为 `:arch`，唯一支持的目标为 Arch Linux。重复声明、条件声明、在其他文件声明或指定未知版本、平台都报错。独立磁盘和安装入口从主机源码静态读取同一标记，不执行无关 Ruby。根目录 `hosts.rb` 继续只管连接。

发起端随版本提供只读映射。每条记录包含稳定的能力名、目标平台、允许的作用域、支持的选项和实例数、默认实现、互斥资源、必要依赖、参数转换及其版本。实现标识为已登记的内置 module，或由 Arch 直接执行的资源处理器。能力名描述用途，例如 `dhcp` 和 `web`。软件包名、可执行文件名和 systemd unit 名不作为能力名。映射必须可以用固定输入独立测试。

选择只使用主机的目标元数据、已规范化的声明和本次构建固定的映射。禁止通过发起端的发行版、环境变量、PATH、已装包、SSH 探测或遍历顺序选实现。升级到另一套内置映射后必须重新构建并重新预览。首期无需实现其他发行版、远程发现或动态加载第三方适配器。

### 每台主机独立执行的顺序

1. 展开主机和 feature，收集意图及显式 module 引用。每条意图保留领域、逻辑名、系统或目标用户、结构化值、声明位置、调用链和密文来源。相对密文路径按首次传入位置解析，保留 [secret 路径与来源](secrets.md#secret-paths)，不能把生成的调用位置当作密文基准。先按领域规则解析引用、去重和校验，包括稍后可能被覆盖的条目。网络的前向引用、读后冻结和端口表规则沿用现有契约。
2. 按平台、能力、作用域和所需特性筛选映射。以解析后的 module 身份匹配主机的直接调用。有显式实现时，只接受一个符合全部要求的实现。没有显式实现时，必须有唯一适用的平台默认项。无解或歧义时指出能力及相关来源并终止该主机构建。不可降级、丢弃选项或按名字挑选。
3. 只有意图会触发自动选择。`use_module` 单独出现仍按显式调用执行，不能因模块名相似而产生其他意图。feature 不能替主机切换实现。工作区 `@/...` 和未登记的 module 可以独立使用，不抢占默认映射。若仍有两个实现要接管同一独占职责，构建期拒绝。只有实机才能发现的活动服务冲突交给目标预检。
4. 对所选实现展开最小依赖，直到没有新要求。按能力、作用域及逻辑对象去重，依赖环列出完整来源。按实现汇集对象，例如将每个站点转换成 `hosts:` 的一个条目。同键的不同候选须分别传入合并阶段，不能在转换时用后值覆盖前值。生成调用标记 `generated: true`，保留所有来源，进入同一张 module 依赖图。直接映射到基础资源的意图也记录选择依据。
5. 按[模块合并规则](declarations.md#modules)处理显式引用和生成调用。同一解析路径、主机、目标用户只执行一次，系统实例跨用户共享。生成调用与 feature 引用同级，主机直接传入的值可裁决标量或 `:by_key` 的单个键。裁决后仍有同级异值才报冲突，列出双方位置。`:set` 比较规范化集合，不取并集。只有全体省略时才用默认值。显式 `nil` 按参数契约处理，`package: nil` 仅跳过安装。
6. 按静态依赖和 `module_output` 依赖调度实例。每个实例先解开引用，再按上一步规则合并并执行。检查最终实例、端口、互斥项和必要输出。主机可按规则撤回可选项，留下悬空引用、破坏强制约束或形成混合环则失败。最终资源继续按[资源优先级](declarations.md#merge)合并。不得凭生成代码的位置取得主机优先级。

以下决策均以单台主机为单位。实现选择先于参数合并。

| 输入 | 结果 |
| --- | --- |
| 两个 feature 分别声明一个站点 | Arch 选中 `network/caddy`，两个地址共享同一实例 |
| 两个 feature 给同一地址不同的上游 | 未裁决时报出两处来源。主机直接传入 `hosts:` 可替换该地址，其他地址保留 |
| 同一主机出现两条相同的显式模块引用 | 只计一个实现，参数仍逐项合并 |
| 同时要求两个不同的逻辑代理 | Arch 当前实现限一个实例，即使配置相同也报错 |
| 目标机已运行另一套互斥的连接管理器 | 构建仍选择已声明的实现，预检报告冲突。dotm 不自动替换正在运行的管理器 |

<a id="delivery"></a>

## 构建、解释与目标端约束

- **统一入口。** `check`、`build`、`ports`、`networks`、`plan`、`apply` 和安装生成共用对应主机的一套解析规则。查询只执行其所需阶段。批量执行不得跨主机共享可变状态，一台失败不影响其余主机。DSL 求值错误沿用退出码 2。
- **可解释结果。** 新版主机在 `build --json` 的成功项中增加 `resolution`，含 `dsl`、`platform` 和按能力、作用域、用户、逻辑名稳定排序的 `selections`。每项有 `capability`、`scope`（系统写 `system`，用户写 `user` 并附 `user` 字段）、`name`、`implementation`、`reason`（`default`、`explicit` 或 `dependency`）和逻辑来源位置。选择原因按显式指定、直接意图的默认实现、仅由依赖引入的顺序取一项。在 `resolution.overrides` 中另列主机覆盖或撤回的公开键及位置。仅输出允许公开的标识和来源，不含参数正文、口令、密文路径或凭据。保留 `networks --explain` 的推导视图，区分推导和主机裁决。最终变更看 `plan`。
- **缓存。** 在[现有指纹](bundle.md#cache)中加入 DSL 版本、目标平台、映射与参数转换实现的版本摘要，继续跟踪实际选用的内置单元、资源、工作区文件和负向探测路径。缓存命中和新包发布前复核，缓存命中也能重现选择说明。版本切换、实现变化或旧索引缺项时重建。显式指定过期包须拒绝。确认后应用须核对同一包，不能沿用旧的删除决定。
- **包契约。** 新 DSL 仍下发已解析的具体资源。采用现有格式 2，增加必需能力 `target_platform` 和清单字段 `target_platform: "arch"`，二者须同时出现。DSL 版本与包格式版本独立。旧接收端遇到未知能力必须拒绝。新接收端仍按原语义读取历史包，不能把旧包名解释为能力。同步更新发行能力声明及安装器的最低能力检查。详见[配置包](bundle.md#bundle)和[安装发行规范](install-release.md)。
- **目标校验。** 目标端检查实际目标根的发行版标识（`os-release` 的 `ID=arch`）、包及所需能力。预览检查，应用在锁内再检查。标识缺失、平台不符、未知能力或字段不一致按包校验失败返回 4，先于绑定、安装包、改服务、发布配置和推进成功记录。可由本轮安装的依赖按现有事务补齐。声明自备的软件或服务不可用时停止，不改选其他软件。预检权限不足沿用[退出码规则](cli.md#exit-codes)。
- **变更与撤回。** 计划区分新增、接管、已有管理和删除候选。替换互斥实现前先显式退出旧实现并核验服务状态。移除声明不自动卸包，不隐式停掉外部服务。受管路径、原件、部分失败重试和撤回决定沿用[目标端生命周期](target.md#withdrawal)。涉及登录、权限或网关时先保留可用的管理通道。

网关示例未追加 `use_module` 时，站点对应下面这条选择记录。

```json
{
  "capability": "web",
  "scope": "system",
  "name": "api.example.org",
  "implementation": "network/caddy",
  "reason": "default",
  "sources": [{"path": "hosts/gateway.rb", "line": 19}]
}
```

<a id="surface"></a>

## 对外入口和 Arch 映射

[网络与路由](#network) · [站点](#web) · [软件包与服务](#packages) · [账号与登录](#identity) · [启动、磁盘与安装](#storage) · [迁移](#migration)

以下各节约定首期支持的最小集合。未列出的软件专用选项走显式 module。每个领域上线时同步更新对应现行规范、站点和实际入口测试。在对应实现就绪前，新版入口对未支持的领域明确报错，不得退回旧解释器执行部分配置。接收端平台校验就绪前禁止新版出包，安装流程接入完成前禁止生成新版安装产物。

### 组合和通用资源

- 保留 `default_user`、`for_user`、`for_system`、`use_feature`、`use_module`、`include_file`、`host_id`、`target_user` 及参数、输出、模板、校验、密文、优先级和资源读取工具。沿用各自原有的可见范围。新增的领域块只开放该领域方法及明确允许的只读查询。
- 保留 `port`、`ports`、`net` 和 `env`。名称是逻辑标识。用户可以命名为 `:https`，只凭此名不会启用服务。跨主机端口仍只查仓库端口表。模块声明默认值、固定值、保留范围和实际占用并参与最终冲突检查。
- 保留 `file`、`directory`、`symlink` 和资源属性，供用户管理自己的文件。软件的默认路径、格式、校验和联动由模块统一声明。禁止依据路径猜测应用。保留静态导入和已有可逆同步能力。
- 新版主机与 feature 不能直接调用 `caddy.host`、`systemd.*`、`aur_packages`、原生命令动作 `action` 或 `login_shell`。除移除的快捷方式外，这些底层原语供 module 使用。`package_config` 仍遵守内置来源和系统作用域限制，新版只向内置 module 开放。模块内 `packages "包名"` 保持现有具体包语义。

<a id="network"></a>

### 网络与路由

| 顶层意图 | Arch 实现 | 保留和下沉的边界 |
| --- | --- | --- |
| `ethernet`、`lan`、`wan`、`endpoint`、地址、路由和主机 DNS | [network/networkmanager](network/networkmanager.md) | 保留逻辑网络、接口、地址和连接策略。原生连接节及 `extra_config` 只在 module 设置。endpoint 自身不创建网卡 |
| `pppoe`、前缀委派、运营商 DNS | [network/pppoe](network/pppoe.md) | 保留协议、凭据引用和委派目标。经模块输出连接拨号 DNS 文件。原生拨号参数留在 module |
| `dhcp`、`ra`、DNS 服务 | [network/dnsmasq](network/dnsmasq.md) | 区分主机解析器和 DNS 服务。仅声明主机 DNS 不启动服务。保持回环检查 |
| `router`、转发所需内核参数 | 新的 `system/sysctl` | 专门汇总内核键，不安装监控或管理工具。现有 `system/base` 与生成调用经同一写入方合并，避免两个模块各写一份配置 |
| `firewall`、`internet_via`、NAT、端口转发 | [network/nftables](network/nftables.md) | 保持显式授权、地址族、策略和匹配条件。原生规则片段只在 module 配置 |
| `mesh :office` | [network/easytier](network/easytier.md) | 逻辑名、地址、接口、远端网段和对外共享网段属拓扑。软件网络名、密钥、节点 URI、监听和原生开关由 module 提供 |
| `proxy :office` | [network/dae](network/dae.md) | 逻辑名、上下行、直连目标和本地 DNS 关联属拓扑。节点、订阅、Geo 数据、原生规则及日志参数交给 module |
| `ddns :home` | [network/ddns-go](network/ddns-go.md) | 记录、地址族和取址属于意图。首期仅支持该模块的 Cloudflare 实现，账号凭据与供应商专有配置归 module |

沿用[网络编译规则](networks.md)中的接口解析、路由角色判定、端口冲突和规则键校验。路由所需内核设置由单一模块管理 `/etc/sysctl.d/60-dotm-system.conf`。新版的 `system/base` 仅将明确请求的内核参数交给该模块，基础工具由显式选择的组合提供。应保留既有显式包清单和其合并语义。禁止通过生成 `package: nil` 抹去其他调用方的选择。

```ruby
# 目标语法，软件密钥由模块提供
dsl 2
networks do
  mesh :office do
    address "10.144.144.10/24"
    remote_subnet "10.88.0.0/16"
  end
  proxy :outbound do
    wan :auto
    direct :office
  end
  ddns :home, ipv4: { domains: "home.example.org" }
end

use_module "network/easytier", network_name: "office-mesh",
  network_key_secret: "@/secrets/office.age", peers: "tcp://peer.example.org:11010"
use_module "network/dae", subscription_secrets: "@/secrets/subscription.age"
use_module "network/ddns-go", credentials: { home: "@/secrets/dns.age" }
```

- `mesh` 支持 `interface`、`address`、`dhcp`、`remote_subnet`、`proxy_network`。`proxy` 支持 `lan`、`wan`、`direct`、`dns :local`。名称为逻辑 Symbol。Arch 每主机各限一个 mesh、一个透明代理和一个 PPPoE。只在需要时校验对应实现的必填参数。`proxy :dae` 的名字没有选择后端的效力。
- `ddns` 生成按名称合并的 `updates:`，保留 `ipv4:`、`ipv6:`、`domains:`、`interface:` 和 `urls:`。给模块增加独立的 `credentials:` 映射，以相同类型、拼写的更新键关联密文。解析逻辑出口后在 module 内配对，避免两次按键合并覆盖整条记录。支持直接模块调用既有的完整条目。每项启用的记录须恰有一个凭据来源。缺失、重复或孤立的凭据须定位到声明位置。撤回时一并移除凭据，最后一项按模块停用规程处理。
- `backend`、`proxy ... module:` 及任意选项透传迁至显式的 `use_module "@/..."`。需要拓扑值时，在相关网络声明完成后用 `net(:home).interface` 等只读查询传参。自定义模块自行承担其负责的功能，不同时声明会触发互斥实现的高层意图。

<a id="web"></a>

### 站点

`web` 为系统级，主机及 feature 可多次声明。每个 `site` 的地址为单个主机名或 IP，可带 HTTP(S) 协议及端口。站点块内必须且只能选 `reverse_proxy "主机:端口"` 或 `file_server "/绝对目录"`。同一地址按条目处理，大小写歧义、路径、原生指令和空站点均拒绝。Arch 转换为 [network/caddy](network/caddy.md) 的 `hosts:`。端口按合并后的有效站点注册。需要原生正文、已有 Caddyfile 或旧快捷方式支持的其他地址形式时，直接使用 module。

<a id="packages"></a>

### 软件包与服务

新版主机和 feature 的 `packages` 接受非空的逻辑 Symbol 列表，按主机取并集。首批映射为 `:http_client` → `curl`、`:archive` → `libarchive`、`:json_query` → `jq`。映射要求提供对应能力，不承诺相同命令行。未知名、字符串或混合列表报错。精确指定软件、仓库、包组或 AUR 来源时用内置或工作区 module。禁止按拼写猜测包名或自动回退到 AUR。实际包事务、虚拟提供项、构建账号及撤回遵循[软件包管理规则](system-resources.md#packages)。

```ruby
# 目标语法，运行主机自备的程序
dsl 2
packages :http_client, :json_query
service :collector, command: ["/opt/lab/collect"], enabled: true
schedule :rotate, command: ["/opt/lab/rotate"], every: :daily
```

`service` 管理自定义常驻进程，`schedule` 管理周期任务。沿用系统或用户作用域推断。逻辑名遵循端口名的 Symbol 规则，`command:` 是非空 argv，首项为绝对路径。服务须显式给布尔 `enabled:`，周期任务的 `every:` 接受 `:hourly`、`:daily`、`:weekly`，默认启用，可用 `enabled: false` 停用。Arch 映射到 `dotm-<名称>.service`，周期任务另有同名前缀的 `.timer`，只启用定时器。相同作用域和逻辑名不能兼任两类任务。保留 unit 冲突及撤回规则。发行包自带服务、依赖、drop-in、tmpfiles、按需挂载和自定义重载命令由 module 通过现有 systemd 原语管理。

内置 `dev`、`shell` 的附加工具清单移入独立 module。feature 仍可以选择组合并转发参数。非通用选项通过显式 module 定制，不能通过修改顶层词汇表为每个软件添加别名。

<a id="identity"></a>

### 账号与登录环境

- `default_user "alice"` 继续指定后续作用域并确保最终账号存在。新版仅设置默认账号不授予管理权限，不为此安装 sudo。账号的 UID、组、家目录、密码状态、SSH 身份与公钥授权沿用[账号规则](system-resources.md#accounts)，密钥路径和权限由 Arch 账号实现处理。用户服务需在登出后运行时用 `account "alice", keep_user_services: true`，Arch 映射到 linger。新版 host 和 feature 拒绝旧的 `nopasswd:` 与 `linger:` 参数，模块使用的底层账号原语保持原义。
- 明确的整机免密管理授权写作 `account "alice", admin: :passwordless`，`:none` 表示不由本项授权。省略不提供候选值。与 `system/users` 的账号选项按现有账号优先级裁决。Arch 沿用专用 `account_sudoers` 资源、保留路径、校验和撤回流程。其他 sudo 规则交给 [system/sudo](system/sudo.md)，禁止两个入口接管同一路径。`:none` 不撤销外部授权。登录 shell 路径与回退路径通过 `system/users` 或对应 shell module 设置。
- 主机顶层 `login_env :console, :ssh` 表示登录场景。Arch 分别映射到 PAM 的 `login` 和 `sshd`。`:desktop` 仅在目标端能唯一确认支持的显示管理器入口时接入。新包声明必需能力 `login_scenarios` 并单独记录场景，历史 `login_env` 资源继续表示具体 PAM 服务名。包中固定为 Arch 会话处理器，预检只核对同一处理器的落点。多项匹配、无法确认、非标准栈或 SSH 禁用 PAM 时停止。具体 PAM 服务名留给 Arch 专用 module。保持[环境接入与撤回](environment.md#environment)的白名单和管理器目录规则。

<a id="storage"></a>

### 启动、磁盘与安装

```ruby
# 目标语法
dsl 2
boot do
  kernel :lts
  kernel :standard
  params "quiet"
end
disks do
  disk :system, device: "/dev/vda", preset: :gpt_btrfs,
    snapshots: { root: true, home: false }
end
```

- 主机入口只允许一个 `boot` 块。内核按声明顺序生成菜单，首项默认。省略 `kernel` 时使用 `:standard`。Arch 的 `:standard`、`:lts`、`:desktop`、`:hardened` 分别对应 `linux`、`linux-lts`、`linux-zen`、`linux-hardened`。重复项、保留启动参数及超长命令行按[启动规范](install-boot.md)拒绝。Arch 引导实现负责 systemd-boot、mkinitcpio 和实际内核包。无 `boot` 时仅安装采用默认策略，日常部署不新增引导管理。
- 磁盘、分区、文件系统、子卷和挂载仍沿用[磁盘 DSL](disks.md)。把预设、文件系统和子卷上的 `snapper:` 改为 `snapshots:`，保留按源启用、时间线、保留数量和最小年龄。Arch 用 Snapper，仅支持符合现行条件的可写 Btrfs 源。离线设置、保留路径及恢复由磁盘后端执行。普通部署不分区、不初始化快照。
- `install` 只表达安装策略，保留 `dotm_channel`。镜像根地址可用 `mirror`，pacman 专属模板留在安装器的 Arch 选项。普通构建继续跳过安装块。[独立磁盘脚本](disks.md)、[LiveCD 脚本和镜像](install.md)共用所选 Arch 映射。安装器通过适配层的结构化输出取得最终有效的包、连接和软件配置，禁止硬编码 module 路径或从 Ruby 源码猜测网络。
- 安装目标仍是 Arch x86_64，沿用 UEFI/GPT、ESP 和原生 Arch 离线准备要求。生成器核对平台与发行能力，现场在授权擦盘前验证固件、布局、资源和签名。空盘不要求已有发行版。安装接收端在目标根具备系统文件后、应用配置前复核平台。不得把管理机、LiveCD 或镜像构建宿主当成目标根。

<a id="migration"></a>

## 迁移与交付边界

1. 按主机迁移。无版本标记的入口沿用现行语义，含最终默认账号的免密默认值。旧主机和新版主机可以共用工作区，feature 和拆分文件跟随调用主机的版本。不要自动写入标记。共享定义需先移走专属原语，或拆成独立定义。模块内部资源 API 保持可用。
2. 在旧版记录 `check --build`、`build --json`、端口、网络和实际 `plan`。将原生软件配置移入 module，按上表替换旧入口。旧 `caddy.host address, **options` 可直接改成 `use_module "network/caddy", hosts: {address => options}`。原有 `systemd.*` 和 `action` 可原样移入相应作用域的工作区 module。
3. 在同一次迁移中显式确定管理员授权。需要保留旧免密行为时，必须给最终非 root 账号写出 `admin: :passwordless`。此前的 `nopasswd: false` 对应 `:none`。核对组、密钥和其他授权来源。先保留独立管理通道，再预览旧授权的撤回。不能通过启用某个 feature 恢复隐式授权。
4. 加入 `dsl 2`，重新执行上述检查。新版拒绝已迁走的语法并提示具体替代写法、文件和行号。对比最终文件内容、端口、包来源、服务、动作及撤回候选，区分预期的权限和工具清单变化与非预期差异。出现冲突先修正声明。未应用时可恢复原工作区并重建。已应用时还需预览恢复及撤回，不承诺回滚全部外部状态。
5. 全部领域交付后才切换新建工作区的 `init` 示例。已有仓库、克隆和导入保留原版本。导入只修改能静态定位的资源，保留版本标记。反向同步仅在能定位唯一来源并证明重新渲染等价时写回。对自动生成或多来源配置给出只读诊断，不把原生配置反推成意图。

各领域的可观察结果与迁移对照见[验收矩阵](../testing/top-level-dsl.md)。本期没有其他发行版后端，也不承诺已装软件之间的自动切换。
