# `system/base` {#builtin-system-base}

`system` 管理 Arch 主机的主机名、时区、locale、虚拟控制台、本地名称表和内核设置。可以按主机只启用需要的设置。

<BuiltinMeta
  kind="Module"
  scope="system"
  call='use_module "system/base", ...'
  path="builtin/modules/system/base/module.rb"
  pkg="Arch 系统基线"
  pkg-source="none"
  validate="时区数据、locale、键盘布局、字体和目标内核模块"
  targets="/etc/hostname · /etc/sysctl.d/60-dotm-system.conf · /etc/localtime · /etc/locale.conf · /etc/locale.gen · /etc/vconsole.conf · /etc/hosts · /etc/modules-load.d/60-dotm-system.conf"
/>

> [!NOTE]
> 用 `use_module "system/base"` 启用内置模块。用 `use_module "@/system/base"` 引用工作区里的同名模块。

## 快速示例

::: code-group

```ruby [hosts/lab.rb]
use_module "system/base",
  hostname: "arch-lab",
  sysctl: { "vm.swappiness" => 10, "net.ipv4.ip_forward" => true },
  timezone: "Asia/Shanghai"
```

```ini [/etc/sysctl.d/60-dotm-system.conf]
# Managed by dotm (builtin/system/base)
net.ipv4.ip_forward = 1
net.ipv4.conf.all.send_redirects = 0
vm.swappiness = 10
```

```ruby [hosts/workstation.rb]
use_module "system/base",
  locale: { lang: "en_US.UTF-8", lc_time: "zh_CN.UTF-8" },
  locale_gen: ["en_US.UTF-8", "zh_CN.UTF-8"],
  vconsole: { keymap: "us", font: "eurlatgr" },
  hosts: { "192.0.2.10" => { name: "repo.lab", aliases: "repo" } },
  kernel_modules: "i2c-dev"
```

:::

## 参数参考

<!--@include: ../../../../spec/system/base.md#params-->

## 受管资源与生效机制

### 受管资源

<!--@include: ../../../../spec/system/base.md#resources-->

### 校验与生效

<!--@include: ../../../../spec/system/base.md#validation-->

[安装动作与重试](../../../ruby-api.md#action)

可以先用 `dotm plan` 检查文件差异、备份和待执行动作，再用 `dotm apply` 部署。[预览与应用](../../../usage.md)

## 常见场景与协作

### 为单台机器覆盖共享参数或关闭默认 sysctl

模块默认启用 `net.ipv4.ip_forward` 并关闭 `net.ipv4.conf.all.send_redirects`。若某台工作站需要关闭默认转发或完全撤回这两项默认值，在主机里显式覆盖或传 `nil`：

```ruby
use_module "system/base", sysctl: {
  "net.ipv4.ip_forward" => false,
  "net.ipv4.conf.all.send_redirects" => nil
}
```

在 feature 中提供内核调优默认值时，主机同样可用 `use_module "system/base", sysctl: { "vm.swappiness" => 10 }` 覆盖，或对同一个键传 `nil` 撤回继承项。

### 保留逻辑主机名

工作区中可以继续使用 `hosts/lab.rb`，并把系统主机名设为 `arch-lab`。首次应用前若依赖按系统主机名自动选择，可先用 `dotm config set host lab` 指定配置入口。

### 设置语言与本地名称

只需选择系统默认语言时，可声明 `locale: { lang: "en_US.UTF-8" }` 并使用目标机现有 locale。若要在多台机器复现同一生成清单，同时声明 `locale_gen:`。在预览中检查 `/etc/locale.gen` 和 `/etc/hosts` 的前后内容，将其他配置仍依赖的生成项或名称保留在声明中。

## 安全边界、迁移与撤回

> [!WARNING]
> 调整网络相关参数之前，核对目标机已有的 sysctl.d 配置与控制台访问方式。

### 备份、撤回与恢复

<!--@include: ../../../../spec/system/base.md#withdrawal-->

## 相关页面

- [内置配置单元](../../index.md)
- [Ruby DSL 参考](../../../ruby-api.md)
- [使用示例](../../../examples.md)
- [权威规范](https://github.com/xingjianxu/dotm/blob/master/docs/spec/system/base.md)

## 实际系统操作与产出文件

该模块（`scope :system`）按需管理主机名、时区、`locale`、虚拟控制台、`/etc/hosts` 和开机内核模块加载，并默认写入 `net.ipv4.ip_forward = 1` 与 `net.ipv4.conf.all.send_redirects = 0` 的 `sysctl` 配置。仅在显式将这两项均设为 `nil` 且无其他有效设置时，才不会声明任何资源或写入任何文件。

### 实际配置操作

- **软件包管理**：无（不安装任何 pacman 或 AUR 包）。
- **目录、文件与符号链接写入**：均归属 `root:root`，普通配置文件权限 `0644`、首行为 `# Managed by dotm (builtin/system/base)`；仅在对应参数有效时生成，无显式目录声明。`extra_config` 仅含注释或空行时不会生成 `/etc/sysctl.d/60-dotm-system.conf`。
- **服务与系统命令 / 动作**：
  - `hostname` 变更：声明 `action "apply-system-hostname"`（`watch: "/etc/hostname"`，`on_install: :skip`），执行 `/usr/bin/hostnamectl --no-ask-password --transient hostname ""`。
  - `sysctl` / 有效 `extra_config` 变更：声明 `action "apply-system-sysctl"`（`watch: "/etc/sysctl.d/60-dotm-system.conf"`，`on_install: :skip`），校验 `/proc/sys/<prefix>` 不是目录后执行 `/usr/lib/systemd/systemd-sysctl --strict --prefix=/<path> ...`（若设置了任一 IPv4 forwarding 键，会同时传入两个前缀）。
  - `locale_gen` 变更：声明 `action "generate-system-locales"`（`watch: [locale.gen]` 或 `[locale.gen, locale.conf]`，`timeout: 600`，`on_install: :run`），运行内嵌 `locale.sh generate`：在 `/usr/lib/locale/.dotm-locale.XXXXXXXX` 临时目录内借助 `unshare --mount --propagation private` 与 `.tools/localedef` 包装器执行 `locale-gen`，校验成功数量、`/usr/bin/locale -a` 与非空 `locale-archive` 后原子替换 `/usr/lib/locale/locale-archive`（退出时清理临时目录）。
  - `vconsole` 变更：声明 `action "apply-system-vconsole"`（`watch: "/etc/vconsole.conf"`，`on_install: :skip`），执行 `/usr/bin/systemctl restart systemd-vconsole-setup.service`。
- **校验动作**：
  - `/etc/localtime`：`validate:` 检查目标为普通文件且前 4 字节为 `TZif` 魔数。
  - `/etc/locale.conf` 与 `/etc/locale.gen`：由 `locale.sh check-config` / `check-list` 检查 `/usr/{local/,}share/i18n/locales/` 源文件或现有 `locale -a` 结果。
  - `/etc/vconsole.conf`：由 `vconsole.sh` 调用 `/usr/bin/loadkeys --parse --` 检查键映射，并用 `gzip -t`/`psfxtable` 检查 `/usr/share/kbd/consolefonts/` 下字体文件。
  - `/etc/modules-load.d/60-dotm-system.conf`：调用 `/usr/bin/modinfo --modname -F name -- <module>`；LiveCD 安装模式（`DOTM_INSTALL_MODE=1`）下扫描 `/usr/lib/modules/*` 对每个已安装内核执行 `modinfo -k <release>`。
  - `/etc/hostname`、`/etc/sysctl.d/60-dotm-system.conf` 与 `/etc/hosts` 无落盘前 `validate:`。

### 产出文件与目录

| 路径 | 类型与权限 | 生成条件 | 用途与内容来源 |
| --- | --- | --- | --- |
| `/etc/hostname` | 文件，`root:root`，`0644` | `hostname` 非 `nil` | 系统主机名 |
| `/etc/sysctl.d/60-dotm-system.conf` | 文件，`root:root`，`0644` | 存在有效 sysctl 赋值（含默认项） | 内核参数（IPv4 forwarding 键排在最前，`;` 注释转为 `#`） |
| `/etc/localtime` | 符号链接，`root:root` | `timezone` 非 `nil` | 指向 `/usr/share/zoneinfo/<timezone>` |
| `/etc/locale.conf` | 文件，`root:root`，`0644` | `locale`（`lang`/`lc_time`/`lc_messages`）非空 | 系统区域设置变量 |
| `/etc/locale.gen` | 文件，`root:root`，`0644` | `locale_gen` 非 `nil` | `<name> UTF-8` 列表，驱动 `locale-gen` |
| `/etc/vconsole.conf` | 文件，`root:root`，`0644` | `vconsole`（`keymap`/`font`）非空 | 虚拟控制台键盘映射与字体 |
| `/etc/hosts` | 文件，`root:root`，`0644` | 合并后 `hosts` 非空 | 固定前置 `127.0.0.1 localhost` 与 `::1 localhost`，随后输出排序后的主机条目 |
| `/etc/modules-load.d/60-dotm-system.conf` | 文件，`root:root`，`0644` | `kernel_modules` 非 `nil` | 开机加载的内核模块列表（`-` 规范化为 `_`） |
| `/usr/lib/locale/locale-archive` | 动作运行时文件（原子替换） | 配置 `locale_gen` 且动作执行成功 | 由 `generate-system-locales` 生成的编译后 locale 归档 |

除上述资源与首次覆盖时的 `.bak` 备份外，`locale.sh` 创建的临时目录会在退出时自动删除。
