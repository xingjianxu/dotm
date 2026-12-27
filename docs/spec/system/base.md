# `system/base` 内置模块

原核心规范已迁至 [软件包、账号与 systemd](../system-resources.md)。
<a id="accounts"></a>[账号与 linger](../system-resources.md#accounts) ·
<a id="packages"></a>[软件包管理](../system-resources.md#packages) ·
<a id="systemd"></a>[systemd](../system-resources.md#systemd) ·
<a id="actions"></a>[变更动作与重试](../system-resources.md#actions)

## 定位与作用域

`system/base` 管理 Arch 主机的静态主机名、内核参数、时区、locale、虚拟控制台、本地名称表和开机加载的内核模块，并安装系统监控与管理工具。固有作用域为 `scope :system`，同一主机的调用合并到一个实例。各项设置可独立声明。新版主机按需选择系统工具，sysctl 设置汇入独立的 [system/sysctl](sysctl.md) 模块。目标端使用 Arch 基线的 systemd、coreutils、tzdata、glibc、kbd、kmod 和 util-linux。

```ruby
use_module "system/base", hostname: "arch-lab",
  sysctl: { "vm.swappiness" => 10 }, timezone: "Asia/Shanghai",
  locale: { lang: "en_US.UTF-8" }, locale_gen: "en_US.UTF-8"
```

逻辑主机名、预设和绑定见 [主机选择](../cli.md#hosts)。Arch 基础配置的包归属见 [glibc 文件清单](https://archlinux.org/packages/core/x86_64/glibc/files/) 和 [filesystem 文件清单](https://archlinux.org/packages/core/any/filesystem/files/)。

## 参数与逃生舱

<!-- #region params -->
| 参数 | 类型 | 默认值 | 说明 |
| --- | --- | --- | --- |
| `package:` | `String \| Array<String> \| nil` | 旧版为 `%w[bind btop inetutils iperf3 lm_sensors nmap smartmontools usbutils wget]`，新版为 `nil` | **set**。用旧版清单中的单个包名或非空数组整体选择需要的工具。包名去重后按集合比较并排序，多个调用给出不同集合时可在主机入口裁决。传 `nil` 跳过工具包声明。 |
| `hostname:` | `String \| nil` | `nil` | 小写 ASCII DNS 名称，总长最多 64 字节，每段最多 63 字节。 |
| `sysctl:` | `Hash` | 旧版补齐转发和重定向设置，新版为 `{}` | **by_key**。键用 String 或 Symbol，值用 Integer、布尔值、单行 String 或 `nil`。未标记主机补齐 `"net.ipv4.ip_forward" => true` 和 `"net.ipv4.conf.all.send_redirects" => false`。新版按原调用的来源和层级转发显式参数。调用方可用等价键覆盖或传 `nil` 撤回。 |
| `timezone:` | `String \| nil` | `nil` | 目标机 zoneinfo 标识，如 `Asia/Shanghai`、`Etc/UTC`。 |
| `locale:` | `Hash` | `{}` | **by_key**。支持 `lang:`、`lc_time:`、`lc_messages:`，值为 UTF-8 locale 名称、`C` 或 `POSIX`。单键传 `nil` 撤回。 |
| `locale_gen:` | `String \| Array<String> \| nil` | `nil` | 显式接管完整 UTF-8 生成清单，如 `"en_US.UTF-8"` 或 `["en_US.UTF-8", "zh_CN.UTF-8"]`。非空列表去重并排序，`nil` 撤回文件声明。 |
| `vconsole:` | `Hash` | `{}` | **by_key**。支持目标机已安装的 `keymap:` 与 PSF `font:` 名称，单键传 `nil` 撤回。 |
| `hosts:` | `Hash` | `{}` | **by_key**。IPv4 或 IPv6 字面地址映射到 `{ name: "repo.lab", aliases: ["repo"] }`。别名接受单个名称或非空数组。用原键传 `nil` 撤回。 |
| `kernel_modules:` | `String \| Array<String> \| nil` | `nil` | 开机加载的字面模块名，接受单个名称或非空数组。`-` 归一为 `_`，保留首次出现顺序并去重。 |
| `extra_config:` | `String \| Array<String> \| nil` | `nil` | 采用普通参数覆盖规则，按行追加到 sysctl drop-in。新版随 `sysctl:` 一并转发。接受空行、注释和独立的字面赋值。`-key = value` 允许该参数在目标机写入失败时继续。 |

### sysctl 键和值

点号和斜杠分隔遵从 systemd 规则。例如 `net.ipv4.conf.eth0/200.forwarding` 与 `net/ipv4/conf/eth0.200/forwarding` 指向同一内核参数。未标记主机按原规则拒绝等价写法、大小写变体和 String/Symbol 重名。新版主机可跨调用按同义键裁决。逃生舱的赋值键也参与冲突检查，范围限于字面名称和赋值。使用 `hostname:` 管理 `kernel.hostname`。布尔值输出为 `1` 或 `0`，字符串保留内部空白。含控制字符的内容会在构建时被拒绝，允许行内制表符。

结构化赋值按路径排序。未标记主机默认补齐 `"net.ipv4.ip_forward" => true`（写入 `1`）与 `"net.ipv4.conf.all.send_redirects" => false`（写入 `0`），除非调用方在 `sysctl:` 中显式给出对应键（含点/斜杠等价写法、大小写变体、Symbol 键或 `net.ipv4.conf.all.forwarding` 别名）以覆盖或传 `nil` 撤回。在 Linux 上 `send_redirects` 遵循 `all || dev`，因此全局 `all.send_redirects = 0` 不会自动关闭各接口自身已开启的 `send_redirects`；路由器场景仍需按接口显式关闭。IPv4 转发键 `net.ipv4.ip_forward` 和 `net.ipv4.conf.all.forwarding` 指向同一内核设置，二选一并通过 `sysctl:` 声明。该键先于其他结构化项，因为内核修改转发状态时可能重置相关参数。逃生舱保留行顺序，分号注释转为 `#` 注释；与默认键等价的逃生舱赋值同样视为重复键并被拒绝。

新版优先在 `system/sysctl` 声明内核参数。兼容调用的 `sysctl:`、`extra_config:` 可与网络推导合并，主机仍可按键裁决。

### Locale 与名称表

UTF-8 locale 可带 glibc 修饰符，如 `ca_ES.UTF-8@valencia`。`.utf8` 统一输出为 `.UTF-8`。`locale_gen:` 的完整清单应包含目标机仍要使用的 locale，包含由 `locale:` 引用的每个生成项。内建的 `C`、`POSIX` 和 `C.UTF-8` 通过 `locale:` 使用。

`hosts:` 有至少一个有效条目时接管整个名称表，固定保留 `127.0.0.1 localhost` 和 `::1 localhost`。IPv4 映射地址按原生 IPv4 处理。用户条目按 IPv4、IPv6 和数值地址排序，名称统一为小写。拒绝重复地址、保留的回环地址和 localhost 名称，以及同一地址族中的重复名称。相同名称可以各有一个 IPv4 和 IPv6 地址。接管前在预览中核对已有条目，仍需保留的条目应加入声明。停用 cloud-init 等工具对该文件的自动写入后再接管。

`vconsole:` 有至少一个设置时接管整份 `/etc/vconsole.conf`。接管前在预览中检查已有的布局切换、字体映射和 `XKB*` 行。仍依赖图形键盘设置的主机可先把相应选项迁移到图形会话或 Xorg 的配置文件。
<!-- #endregion params -->

## 受管资源与生效机制

### 受管资源

<!-- #region resources -->
| 资源 | 属主与权限 | 触发条件 | 说明 |
| --- | --- | --- | --- |
| 官方监控与管理工具包，见 `package:` 默认清单 | 由 pacman 管理 | 已用 `package:` 选中 | 按主机补装缺少的软件包。用 `sensors` 读取温度等传感器数据，用 `smartctl` 检查磁盘健康，用 `btop` 查看实时资源使用情况。工具按需运行。 |
| `/etc/hostname` | `root:root`，`0644` | `hostname:` | systemd 启动时读取的静态主机名。 |
| `/etc/sysctl.d/60-dotm-system.conf` | `root:root`，`0644` | 未标记主机至少有一条有效 sysctl 赋值（含默认项） | 新版由 `system/sysctl` 管理同一路径。未标记主机采用已确认的 `60-` 命名例外，符合 [systemd 的本地配置排序建议](https://www.freedesktop.org/software/systemd/man/latest/sysctl.d.html)。旧版默认写入 `net.ipv4.ip_forward = 1` 与 `net.ipv4.conf.all.send_redirects = 0`；排序更晚的文件可覆盖同键。 |
| `/etc/localtime` | 链接属主 `root:root` | `timezone:` | 链接指向 `/usr/share/zoneinfo/<timezone>`。 |
| `/etc/locale.conf` | `root:root`，`0644` | 有 locale 设置 | Arch 系统默认语言与区域格式。 |
| `/etc/locale.gen` | 继承目标机属性 | `locale_gen:` | 关联已安装的 `glibc` 包，接管完整生成清单。变更后构建 locale archive。 |
| `/etc/vconsole.conf` | `root:root`，`0644` | 有 vconsole 设置 | Linux 虚拟终端键盘和字体。 |
| `/etc/hosts` | 继承目标机属性 | 有 hosts 条目 | 关联已安装的 `filesystem` 包，管理整机静态名称表。 |
| `/etc/modules-load.d/60-dotm-system.conf` | `root:root`，`0644` | `kernel_modules:` | 开机加载清单。按已确认的 [systemd 本地片段排序建议](https://www.freedesktop.org/software/systemd/man/latest/modules-load.d.html)采用 `60-` 前缀。 |
<!-- #endregion resources -->

### 校验与生效

<!-- #region validation -->
- 构建期校验工具包名。应用时由 pacman 安装缺少的包。传感器与磁盘健康读数取决于目标机硬件支持和运行命令的权限。
- 构建期校验主机名、sysctl 文本及键冲突和时区名称。时区链接发布前，在目标机检查暂存链接指向带有 `TZif` 文件头的普通文件。缺少对应时区数据时，原链接或文件保持原状。
- 主机名文件内容变化后，`hostnamectl --transient hostname ""` 让 systemd 从静态配置刷新运行中的主机名。若使用 `systemd.hostname=` 内核命令行参数，应同时核对重启后的名称。
- 未标记主机在 sysctl drop-in 内容变化后，以 `systemd-sysctl --strict` 按模块声明的键限制加载范围。指向 sysctl 目录的键会在加载前被拒绝。声明 IPv4 转发时也加载另一同义路径的规则。运行时与启动时均遵从 sysctl.d 文件顺序。内核在运行时检查参数和值，失败的动作可重试。检查失败时已写入的配置及其他成功写入的内核值可能保留。
- `locale.conf` 发布前检查目标上已提供的 locale，或使用同时声明的生成清单校验。`locale.gen` 发布前检查目标机 glibc 源文件。相关文件内容变化时，`generate-system-locales` 在隔离的挂载命名空间运行 Arch 的 `locale-gen`，超时为 600 秒。核对每次 `localedef` 的退出状态和所有生成项后原子发布 archive。生成失败保留旧 archive，配置文件与动作重试记录可能已经写入。按 Arch 的登录和启动流程读取新 locale。
- 虚拟控制台配置发布前用 `loadkeys --parse` 检查布局并用 `psfxtable` 校验字体，支持 gzip 压缩的 PSF 字体。内容变更后重启 `systemd-vconsole-setup.service`，systemd 根据实际 TTY 判断是否运行。需要在早期启动阶段使用新布局时，按本机工具重建 initramfs。
- hosts 地址和名称在构建时校验。新查询可用 `getent` 核实，应用程序的缓存按自身机制更新。日常应用在发布模块清单前用 `modinfo --modname` 核对运行中的内核，开机时由 `systemd-modules-load.service` 加载。
- Arch LiveCD 安装时，以目标根 `/usr/lib/modules/<release>/` 下的 `pkgbase` 和 `vmlinuz` 识别已安装内核，逐一用 `modinfo -k` 核对模块清单。没有这两个标记的目录跳过。找不到内核、内核文件不完整或任一内核缺少声明的模块时，校验失败并保留原文件。
- 预览只读取实机状态。首次接管相同内容或仅权限变化时沿用 dotm 的动作规则。若只发生运行时漂移，可手动重新加载对应配置。
- Arch LiveCD 安装时校验并写入目标配置，通过 `generate-system-locales` 在目标根实际生成 locale。应用当前主机名、内核参数和运行中虚拟控制台设置的动作记为跳过。新系统使用其正常启动流程读取这些持久化配置。

<!-- #endregion validation -->

## 安全边界、备份与撤回

<!-- #region withdrawal -->
首次接管时，dotm 保存普通配置和时区链接的原件。接管前用 `sysctl` 记录计划调整的内核值。

1. 撤回一项时，省略该设置；对于旧版默认的 `net.ipv4.ip_forward` 和 `net.ipv4.conf.all.send_redirects` 或从 feature 继承的单键，须显式传入 `nil` 撤回（或传 `false`/`true` 显式覆盖）。删除项后，如需同步运行时，显式加载其他配置来源的值或恢复之前记录的值。
2. 撤回工具包声明时，调整 `package:` 清单或传入 `nil`，已安装的包会保留。撤回整个模块时，移除调用并预览。最后一条声明消失时，按 dotm 的删除候选流程决定保留或删除对应路径。
3. 撤回时可在交互式应用中恢复普通文件和时区链接。重新加载主机名和所需的内核参数。
4. 用 `hostnamectl status`、`sysctl` 和 `readlink /etc/localtime` 核对结果。远程调整影响网络的内核参数时，保留一条可用的控制台连接。
5. 按接管前的属主、属组与权限恢复 locale 生成清单后执行 `locale-gen`，用 `locale -a` 和新登录会话核对。恢复虚拟控制台文件后重启 `systemd-vconsole-setup.service`，在 TTY 核对。恢复 hosts 文件及原属主、属组与权限后用 `getent` 核对。撤回模块清单后，在下次启动核对加载结果，运行中的模块继续由内核管理。
<!-- #endregion withdrawal -->
