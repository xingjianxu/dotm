# 构建、配置包与传输

<a id="roles"></a>

## 两个运行角色与 Rust 工程

| 角色 | 职责 |
|---|---|
| 发起端 | 选择主机，固定本次构建所用输入，调用系统 Ruby，收集声明、源码位置和所需素材，检查敏感项授权，打包并分发。负责交互和多机结果汇总。 |
| 目标端 | Rust 直接读包，核对摘要及逻辑 host 绑定，解析真实家目录，解密必要内容，计算差异，写入系统并记录结果。仅接受包的远程目标机只需安装 `dotm` 及其包依赖，接收包时无需执行 Ruby 或读取配置仓库。 |

第一版使用单个 Cargo 包和单个可执行文件。`/usr/bin/dotm` 安装为 `root:root`、模式 `0755` 的普通程序。系统级操作可由目标机上的 `dotm.socket` 交给本机特权服务执行。`build` 模块负责 Ruby 求值，`bundle` 负责包格式和校验，`target` 负责目标端资源解析、预览和应用，`state` 负责 SQLite、应用锁和失败恢复，`transport` 负责本机与 SSH 调用。单个 Arch 包同时安装可执行文件和 `/usr/share/dotm/` 下的[运行时资源](install-release.md#包内文件)。发起端从磁盘求值，将结果及所需的[内置定义库](declarations.md#builtin)素材写入配置包。目标端直接使用配置包中的素材。

发起端要求系统 Ruby 3.2 及以上版本。每台主机使用独立的 Ruby 子进程求值，启动时清理 `RUBYOPT`、`GEM_PATH`、`GEM_HOME` 与 `BUNDLE_*` 环境变量并传入 `--disable-gems`，避免本机开发工具链污染求值环境。结构化声明通过独立通道输出，脚本中的 `puts` 只写日志。Ruby 异常、参数错误和循环引用报告逻辑主机名、相关文件及行号。本次主机构建失败时，其他主机继续。配置脚本和 Git 操作始终使用发起端原账号；目标端提权不改变声明所指的用户。

<a id="cache"></a>

## 工作区指纹、探测清单与包缓存

工作区指纹用于判断预览或缓存包是否过期。它覆盖实际参与构建的路径和内容，包括主机、feature 与 module 脚本、显式读取的拆分声明、配套文件、ERB 模板、工作区 age 公钥、引用的 age 密文；新建、修改、删除构建输入都会影响判定。只看 Git 提交 ID 或“工作区有修改”标记无法识别同一文件的连续修改。

发起端将构建输入写入缓存索引，复用前核对以下证据。

* **已读取文件清单**：实际参与本次构建的所有文件路径及其内容 SHA-256。
* **负向探测路径清单**：构建过程中按规则检查过但当时不存在的候选路径（例如另一个未使用的主机、feature 或 module 入口路径）。
* **内置定义摘要**记录实际解析到的每个内置 module、feature 及其传递依赖的稳定 SHA-256，覆盖定义目录中的路径、内容、可执行位和链接文本。短名回退时，两条缺失的工作区候选都纳入负向探测。显式内置名直接查库。仅修改未用定义可以继续复用缓存。
* **Ruby 声明 API 摘要**记录构建时按顺序读取的求值器片段。缺少该摘要的旧缓存会重新求值，片段变动也会使缓存失效。
* **递归目录快照**记录路径、类型、可执行位、链接文本、普通文件内容及空目录标记，覆盖新增、移除和改名的条目。Ruby 声明中的权限随声明文本纳入指纹。

复用缓存包前及发布新包前，发起端复核已读文件、负向探测路径、递归目录快照、已用内置定义和 Ruby 声明 API 摘要。发起端的 `build`、`plan`、`apply` 和显式 `--bundle` 选择共用该判定。只要任一条件不满足（包括在原不存在的位置新建了冲突入口），立即判定缓存失效并重新求值构建。旧包中勾选的删除决定不能沿用于新包。

求值检测到声明 API 记录范围之外的 Ruby 文件 I/O、环境访问或进程调用时，发起端在下次构建重新求值。已读文件和负向探测清单仍保留供核对。

`build` 生成的配置包默认保存在 `$XDG_CACHE_HOME/dotm/bundles/`（未设置时为 `~/.cache/dotm/bundles/`），按 `<sha256>.tar.zst` 命名，并附带轻量缓存索引文件。`--bundle <sha256>` 从该目录定位对应包；同一逻辑 host 默认保留最近若干份缓存包，并在每次构建后清理过期条目。目标机可以完全没有配置仓库；它负责校验传入包的完整性，只有持有当前工作区的发起端能判断最新性。

<a id="bundle"></a>

## 配置包与远程执行

每个逻辑 host 单独生成一个 `.tar.zst` 文件，涵盖该主机所有目标用户。包可以在本机和远程目标间交付；其中的工作区标识用于证明来源，发起端仍须检查当前性。

| 包内位置 | 内容 |
|---|---|
| `manifest.json` | 格式版本、逻辑 host、工作区来源标识、资源声明与来源、候选值、优先级与排序标记，以及可选的工作区单个 age 公钥 `age_recipient`（核对目标端私钥及加密保存原件）。目标路径、权限、属主、属组、链接目标及文件的 `validate`、`backup` 和 `package_config` 属性保存在清单中。 |
| `blobs/<sha256>` | 普通文件内容或 age 密文。摘要基于实际存储字节，相同内容只存一份。含敏感值的生成文件以文本片段和敏感引用表示。 |

工作区递归目录额外在可选的 `directory_trees` 数组中记录根目录声明的零起始索引 `declaration` 与 `exclude`。验证时检查索引唯一、指向工作区目录且模式有效。旧包缺少此字段仍可部署，重新构建并成功应用后方可识别递归新增。

递归声明在发起端展开为普通资源。显式设置链接属主或属组时，包使用版本 2 并要求 `symlink_ownership` 能力。旧目标端校验失败后在写入前停止。

只需基础清单的包保留格式版本 1。版本 2 在 `required_capabilities` 中声明本包所需的目标能力。含工作区公钥的包使用 `workspace_age_key`，敏感片段引用该公钥下的密文。每项敏感引用记录工作区相对密文路径、blob 和可选格式。动作使用 `action`，环境变量使用 `env`，非空 `packages` 或 `aur_packages` 使用 `packages`，systemd 单元启停与服务专用环境使用 `systemd_unit`（服务专用环境另加 `systemd_environment`，涉及 `.service`/`.timer` 以外的受管后缀另加 `systemd_unit_types`，`refuse_if_active:` 启用保护另加 `systemd_unit_refuse_if_active`，`restart_on:`/`reload_on:`/`try_restart_on:` 变更触发另加 `systemd_unit_triggers`），Ruby 生成的服务文件与 `.service` drop-in 使用 `systemd_service`，`systemd.timer`、`systemd.mount`、`systemd.automount` 及其他受管 unit 文件与 drop-in 使用 `systemd_unit_file`，`systemd.tmpfiles` 使用 `systemd_tmpfiles`。使用软件包能力时，清单同时携带已声明的主机 `default_user`。目标端遇到未知版本、未知能力或版本 2 的能力与声明不一致时，在任何目标写入前返回 4。动作、环境变量和 systemd 单元要求版本 2。目标端可以读取含软件包声明的历史版本 1 清单；发起端则从当前工作区重建这类旧格式缓存再分发。

整包 SHA-256 在打包后对最终字节计算，保存在包外。接收端须完整收包并核对预期摘要，之后才能使用本机的比较或应用入口。传输截断或摘要不符时，本次包不能触发资源写入、绑定或成功记录更新。

任一 `ensure_user` 声明含 `linger` 之外的属性或带有 `content` 时，包使用格式版本 2，并在按字母序排列的 `required_capabilities` 中声明 `account_attributes`。仅声明账号存在或设置 `linger` 时，无其他能力需求的包仍可使用版本 1。

`ensure_user.content` 表示密码哈希引用，只允许普通 blob（`BlobData::Plain`），内容为不含尾部换行的 UTF-8 Linux `crypt(3)` 哈希字节。接收端拒绝 `BlobData::Sensitive` 载荷以及格式非法的密码哈希，返回 4。[账号属性与密码规则](system-resources.md#accounts)

账号声明生成的免密 sudo 使用版本 2 和 `account_sudoers` 能力。清单最多包含一条同名系统声明，参数为非空、按字节序排序且无重复的账号名列表。此声明无属性或内容，同时携带官方 `sudo` 软件包声明。目标端依据列表生成专用 sudoers 文件。历史包按其已有声明应用。

含 `login_shell` 声明的包使用格式版本 2 并要求同名能力。显式解除管理的 `login_shell(nil)` 同样需要此能力。配置包声明账号、目标路径和可选撤回路径；当前路径与既有切换记录在目标端解析。[登录 shell](system-resources.md#accounts)

服务块内的 `sysuser` 生成 `systemd_sysuser` 声明，唯一位置参数为账号名，属性为空，且省略内容与目标用户。目标端按账号名合并重复声明并生成 sysusers.d 片段。此声明要求清单版本 2 及 `systemd_sysusers` 能力，旧目标端在写入前拒绝。`dynamic_user` 已渲染为服务文件指令，沿用 `systemd_service` 能力。[服务运行身份](system-resources.md#service-users)

`file` 或 `symlink` 声明带有 `validate` 属性时，包使用格式版本 2，并在 `required_capabilities` 中分别列出 `file_validate` 或 `symlink_validate`。显式 `nil` 和带优先级修饰符的值同样要求此能力，即使目标端合并后没有校验命令。清单缺少该能力或目标端不支持该能力时，接收端在资源写入前拒绝该包，返回 4。[落盘前校验](target.md#writes)

`file` 带有 `backup` 属性时，包使用格式版本 2 并要求 `file_hidden_backup`。属性存为 `"hidden"` 或 `null`，也可带优先级修饰符。显式 `nil` 同样要求此能力。接收端缺少该能力时，在任何目标写入前拒绝该包，返回 4。[原件保存](target.md#backups)

<a id="package-config-attributes"></a>

`package_config` 生成 `kind: "file"` 声明。`attributes.package_config` 是含 `package` 与 `service` 两个字段的对象。`package` 保存 Arch 包名或 `null`。`service` 保存具体的 `.service` 单元名、按字节排序且无重复的非空单元名数组或 `null`。发起端和接收端都检查绝对文件路径、系统作用域和内置声明来源。包使用格式版本 2 并要求 `package_config_attributes`。能力与清单不一致或接收端缺少该能力时，在任何目标写入前拒绝该包，返回 4。[内置软件包配置声明](declarations.md#package-config)

使用工作区相对密文路径的包使用格式版本 2，并在 `required_capabilities` 中声明 `secret_paths`。敏感片段的 `item.name` 记录规范化路径。目标端仍可读取此前以单个名称标识条目的包。任一敏感片段使用非 `:raw` 格式时，包还须声明对应格式能力。JSON 字符串片段记录 `"format": "json_string"`，对应 `secret_format`。TOML 基本字符串片段记录 `"format": "toml_string"`，对应 `secret_format_toml_string`。URL 用户信息组件记录 `"format": "url_userinfo"`，对应 `secret_format_url_userinfo`。NetworkManager Wi-Fi 密钥片段记录 `"format": "nm_psk"`，对应 `secret_format_nm_psk`。PPP 配置词片段记录 `"format": "ppp_word"`，对应 `secret_format_ppp_word`。密文保存为 blob。省略片段的 `format` 字段时按 `:raw` 处理。`:raw` 片段沿用包的工作区密钥与路径能力。目标端在验证清单时拒绝使用非原始格式但缺少该能力的包，返回 4。[敏感项格式](secrets.md#secrets)

含 module 资源声明的包用版本 2 清单声明 `module_resource_resolution` 能力。每项资源保存 module 名称、实例目标用户和引用来源。目标端据此检查同级 module 资源冲突及报告来源。需要此能力的包须由支持该能力的 dotm 接收。

包含主机 `disks` 声明的包使用清单版本 2，并在 `required_capabilities` 登记 `disks_fstab`。单条 `kind: "disks"` 声明携带来源及 `attributes.disks`。该列表包含逻辑盘名、系统盘标记、逻辑分区名、文件系统类型、显式标签和挂载条目。挂载目标为规范绝对路径，交换区目标为空。子卷名和文件系统选项保存在独立字段中。清单验证拒绝不支持的类型、无效字段、重复名称或挂载点及与 fstab 或 systemd 单元的冲突。设备路径及安装时分区操作由安装产物处理。独立磁盘文件和它引用的工作区输入计入缓存指纹，缺失的配套文件也计入探测结果。

挂载条目可附带 `directories` 列表。使用此字段声明目录时，同时登记 `disks_directories` 能力。每条目录记录包含路径 `path` 以及可选的 `mode`、`owner` 和 `group`。路径为规范相对路径，`.` 表示挂载后的文件系统根目录。模式为整数，属主和属组分别接受名称或数字 UID/GID。接收端拒绝只读或不支持目录属性的挂载、无效目录记录、重复路径及穿越其他声明挂载点的路径。未声明目录的挂载条目省略此字段。

### 反向同步的只读请求

SSH 读取使用固定的 `/usr/bin/dotm __sync-read`。SSH 接收端与本机客户端均可将读取请求委托给目标机的特权 socket。首行 JSON 指明 `path` 选区及是否允许回收整份敏感项的 `secret` 标志，后接标准控制头和经摘要校验的配置包。目标端以声明索引标识文件，返回 `bundle_sha256` 和文件比较结果。普通改动内容或已授权的 age 密文使用 Base64。发起端核对包摘要、索引、路径及选区，按本地声明定位工作区写入点。实机数据不作为 SSH 命令参数。两端需支持此入口。远程主机必须可信，账号对应的家目录、实际生效的声明和实机比较结果由目标端确定。发起端能核对家目录相对路径的后缀，无法离线证明远端账号与绝对路径的对应关系。

<a id="framing"></a>

### 轻量两段式标准输入协议

SSH 目标和本机特权服务子进程使用隐藏入口 `dotm __target --mode plan|apply`，从标准输入接收两段式数据流。发起端、SSH 目标与本机守护进程使用同一版本。

1. **第一段（请求控制帧）**：单行 UTF-8 JSON，以换行符 `\n` 结束。包含协议版本 `frame_version`、期望的整包摘要 `expect_sha256`、`bundle_size`（字节数），以及本次请求附带的 `delete_decisions`（每个确认项包含目标路径、决定动作 `keep`/`delete`/`defer` 以及预检时观测到的文件摘要/元数据指纹，供目标端在锁内复核）。
2. **第二段（配置包负载）**：紧随换行符之后的精确 `bundle_size` 字节原始 `.tar.zst` 配置包。

发起端发送第二段后结束本次标准输入流。目标端先校验第一段 JSON，再核对配置包的字节长度和 SHA-256。负载截断、末尾有多余字节或摘要不符时拒绝请求。配置包本身保持只读、可复用、按原摘要校验不变，且删除路径等敏感信息绝不出现在命令行参数或进程列表中。

```bash
# 发起端由内部传输模块封装两段式 stdin 流并调用远程目标
ssh -T lab /usr/bin/dotm __target --mode plan --json
ssh -T lab /usr/bin/dotm __target --mode apply --json
```

SSH 标准输入专用于两段式请求流，标准输出传输结构化结果，标准错误承载诊断。远程接收端可连接目标机上的 `dotm.socket` 执行特权操作。发起端按主机汇总失败原因。

删除确认项使用 `path`、`action` 和 `fingerprint` 字段。`path` 是规范化后的绝对目标路径。`fingerprint` 由目标端预检生成，绑定目标路径、本轮包 SHA-256 和对象元数据。发起端原样回传该值。目标端拒绝格式错误或重复的确认项，持应用锁重新获取当前候选并复核指纹。重新打包后，旧确认项无法匹配新包的指纹。

协议版本 1 用于常规请求。文本模式的 SSH `apply` 使用版本 2，控制帧字段和包负载沿用版本 1。目标端只在 `__target --mode apply --json` 接受版本 2，完成锁内预检后先刷新一行含 `host`、`bundle_sha256` 和 `apply_plan` 的 JSON 预览，再执行写入。

目标端可附上 `preview_report`，结构与 `plan --json` 的单台主机结果相同，数据来自本轮锁内预检。`apply_plan` 仍为无色且不带标题图标的文本。发起端核对预览帧的主机名和包摘要。若帧包含 `preview_report`，还需核对报告中的主机名、摘要、工作区指纹和预览成功状态，核对无误后立即按本地终端设置渲染。只包含 `apply_plan` 的预览帧在通过校验后显示其文本。字段不匹配时报告协议错误。执行结束后校验并显示最终报告。

目标端在读取包负载前拒绝不支持的版本并返回 4。发起端遇到此拒绝时停止执行。版本 1 请求的结构化响应仍为单个 JSON 报告，发起端 `--json` 的正式请求使用版本 1，并输出单个 JSON 对象。

交互式本机应用经特权 socket 预检和正式应用时，复用同一连接。内部预检请求使用版本 3，携带同一配置包且决定列表为空。接收端只做只读预检并刷新候选报告，随后等待版本 1 的正式应用帧和输入流结束。两帧必须使用同一摘要，正式帧使用其它版本时在读取其负载前返回 4。文本报告沿用发起端的颜色、标题图标模式、终端宽度和详细级别。

本机 `plan` 和 `apply` 的特权 socket 请求通过可选的 `icons` 字段传递发起端判定的标题图标模式，取值为 `unicode`、`emoji` 或 `ascii`。JSON 请求或省略标题图标的文本请求不发送该字段。客户端和守护进程使用同一版本。

交互式 SSH 应用通过固定的 `/usr/bin/dotm __target --mode apply --json` 命令发送版本 4，以只读方式取得候选。需要特权时，预检和正式应用均经目标机的 `dotm.socket` 执行。版本 4 控制帧的 `delete_decisions` 必须为空，完整验包及输入结束后返回一份 `plan` JSON 报告。接收端发回预检结果后退出，发起端在另一次调用中发送同包的正式应用帧。正式执行仍使用版本 1 或 2。

安装器在目标 chroot 内执行 `dotm __install-apply --bundle - --json`。版本 1 控制帧额外携带 `install_id`，值为 32 位小写十六进制字符串，`delete_decisions` 为空。安装入口先验证隔离上下文，再校验整个配置包。普通接收入口拒绝携带 `install_id` 的帧。带安装动作的包使用格式 2，动作声明的 `attributes.on_install` 为 `"run"`，并在 `required_capabilities` 中声明 `action_on_install`。默认跳过策略与显式 `on_install: :skip` 均可省略该字段。

<a id="batch"></a>

### 多机并发与交互删除采集

批量 `plan` 和 `apply` 按发起账号的 `jobs` 并行处理主机，默认最多同时处理四台，`jobs = 1` 时按请求顺序逐台处理。最终结果按 `--host` 指定的顺序汇总。多台主机可能需要 SSH 交互时，先以非交互方式检查连通性。检查沿用固定远程命令，发送空输入，不携带配置帧。需要交互的连接按顺序使用原 OpenSSH 配置认证，已能非交互连接的主机继续并行。正式应用只发送一次。

交互式 `apply` 分为三个阶段：

1. **并行预检**：发起端按 `jobs` 通过固定的 `__target --mode apply` 命令和版本 4 只读帧发送当前配置包，收集每台主机的删除候选及文件指纹。
2. **串行采集确认**：若有一台或多台主机存在删除候选，发起端在本地终端按主机顺序逐一询问用户决定（保留、删除或稍后决定）；所有主机均无删除候选时跳过此步。
3. **并行应用**：发起端逐机复核预检时的包是否仍代表当前工作区，以 `jobs` 为上限并行发送同一份有效包和对应决定。若复核得到不同摘要，该主机需重新预检，本轮不发送正式应用请求。目标端在应用锁内复核文件指纹，其他主机继续处理。

开启 `apply --confirm` 时，发起端还会先用 `__target --mode plan` 或本机等效入口预览本轮目标，整批预览成功后再请求一次确认。进入正式应用时复用同一批已展示摘要的包。删除候选按上文流程另行确认。

### 动态输入

求值期间调用 `Time.now`、`Time.new`、`rand` 或 Ruby Random 的常用随机入口，或在声明中显式调用 `disable_cache!`，都会把该主机的 `inputs.reusable` 设为 `false`。下一次必须重新求值。追踪以实际执行的 Ruby 调用为限，第三方扩展等未追踪依赖应显式停用复用。更新判定时使旧索引失效，继续清理过期包。仍然核验所有已记录输入。

### 显式选择与严格模式

`plan` 和 `apply` 在发起端按主机选择。显式指定包时，`--json` 的主机结果增加 `bundle_selection`，含请求字符串 `requested` 与选择结果 `decision`。命中为 `matched`，找不到或不满足当前性条件时默认提示并回退，记录 `fallback_missing_or_stale`。使用 `--strict-bundle` 时禁止回退，未命中按包冲突返回 4，记录 `rejected`。读取异常或验包失败仍按原错误处理。实际使用的摘要见 `bundle_sha256`。路径选择校验当前文件字节，需要锁定审核结果时使用摘要。远程审批后的包仍须匹配预检摘要。

### 发起端求值器的组织

`src/build.rs` 从资源根的 `src/build/` 目录按固定顺序读取 Ruby 片段。每个片段单独占用一个 `-e` 参数，由同一个 Ruby 子进程按顺序作为一个脚本求值。入口先建立输出通道和载入标准库，再定义内容渲染、校验、端口、模块、求值、systemd 和声明上下文，最后读取主机入口。此方式保留统一的内部源码标识，外部输入追踪只排除求值器自身操作，用户声明仍按实际文件和行号定位。导入静态检视继续使用独立入口。
