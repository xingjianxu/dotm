# `package-manager/arch` {#builtin-package-manager-arch}

用一个模块管理 Arch 主机上的 pacman 与 paru 系统配置。模块启用官方稳定仓库、Arch Linux CN 和 evine。官方仓库与 Arch Linux CN 默认使用 TUNA 镜像。模块会通过已准备好的 Arch Linux CN 仓库补装缺失的 `paru`。

<BuiltinMeta
  kind="Module"
  scope="system"
  call='use_module "package-manager/arch"'
  path="builtin/modules/package-manager/arch/module.rb"
  pkg="paru"
  pkg-source="archlinuxcn"
  validate="pacman-conf · paru --version"
  targets="/etc/pacman.conf · /etc/paru.conf"
/>

> [!NOTE]
> 用 `use_module "@/package-manager/arch"` 引用工作区里的同名模块。

## 快速示例

::: code-group

```ruby [配置声明]
use_module "package-manager/arch"
```

```ini [pacman 配置节选]
[extra]
Server = https://mirrors.tuna.tsinghua.edu.cn/archlinux/$repo/os/$arch

[archlinuxcn]
Server = https://mirrors.tuna.tsinghua.edu.cn/archlinuxcn/$arch
```

```ini [paru 配置节选]
[options]
PgpFetch
Devel
Provides
```

:::

## 参数参考

<!--@include: ../../../../spec/package-manager/arch.md#params-->

## 受管资源与生效机制

### 受管资源

<!--@include: ../../../../spec/package-manager/arch.md#resources-->

### 校验与生效

<!--@include: ../../../../spec/package-manager/arch.md#validation-->

先用 `dotm plan` 核对两份系统配置的差异。[预览与应用](../../../usage.md)

## 常见场景与协作

### 首次应用前准备 Arch Linux CN

在目标机的现有 `/etc/pacman.conf` 启用 `[archlinuxcn]`，按仓库指南建立签名信任并随完整系统更新同步数据库。用 `pacman -Si archlinuxcn/paru` 确认 pacman 能从同步库找到该包，再运行 `dotm plan` 和 `dotm apply`。 [Arch Linux CN 仓库指南](https://www.archlinuxcn.org/archlinux-cn-repo-and-mirror/)

如果首次应用在包安装后提示 `/etc/paru.conf` 需要备份，重新预览并应用即可接管。目标机已用其他方式安装 paru 时，可传入 `package: nil` 仅接管配置。

### 启用多架构仓库

在需要 32 位库的主机上设置 `multilib: true`。首次应用后，在目标机上结合完整系统更新同步仓库。

### 指定官方仓库镜像

在主机配置中按尝试顺序列出 HTTPS 镜像。pacman 会将路径里的 `$repo` 和 `$arch` 展开为仓库名和架构。

```ruby
use_module "package-manager/arch",
  official_mirrors: [
    "https://mirrors.tuna.tsinghua.edu.cn/archlinux/$repo/os/$arch",
    "https://mirrors.ustc.edu.cn/archlinux/$repo/os/$arch"
  ]
```

设为 `official_mirrors: nil` 时读取目标机现有的 `/etc/pacman.d/mirrorlist`。

### 更换 Arch Linux CN 镜像

用 `pacman_repositories: { archlinuxcn: "https://repo.archlinuxcn.org/$arch" }` 为当前主机覆盖镜像。首先根据仓库说明准备和核对 Arch Linux CN 密钥环。[Arch Linux CN 仓库指南](https://github.com/archlinuxcn/repo#usage)

## 安全边界、迁移与撤回

> [!WARNING]
> 应用前核对现有镜像列表、`Include` 和已启用的仓库。若从通过链接部署的 `paru.conf` 迁移，先记下链接目标并保存原件。

### 备份、撤回与恢复

<!--@include: ../../../../spec/package-manager/arch.md#withdrawal-->

## 相关页面

- [内置配置单元](../../index.md)
- [Ruby DSL 参考](../../../ruby-api.md)
- [使用示例](../../../examples.md)
- [权威规范](https://github.com/xingjianxu/dotm/blob/master/docs/spec/package-manager/arch.md)

## 实际系统操作与产出文件

该模块（`scope :system`）安装 `paru` 并接管系统级 `/etc/pacman.conf` 与 `/etc/paru.conf`；即使只传默认参数，也会写入这两个配置文件并声明安装 `paru`。

### 实际配置操作

- **软件包管理**：`package:` 非 `nil`（默认 `"paru"`）时声明 `packages "paru"`；传入 `package: nil` 时省略。无 AUR 包声明。
- **目录与文件写入**：不显式创建目录或符号链接，始终以 `root:root`、`0644` 写入 `/etc/pacman.conf` 与 `/etc/paru.conf`（首行均为 `# Managed by dotm (builtin/package-manager/arch)`）。其中 `/etc/pacman.conf` 默认写入 Tuna Arch 官方镜像源及 `archlinuxcn` 仓库（`official_mirrors: nil` 时改用 `Include = /etc/pacman.d/mirrorlist`），`/etc/paru.conf` 默认写入 `evine` 仓库。
- **服务与系统命令 / 动作**：无服务管理、无环境变量声明、无 `action`（不会自动运行 `pacman -Sy`）。
- **校验动作**：
  - `/etc/pacman.conf` 落盘前执行 `/usr/bin/sh -c <脚本> dotm-pacman %s <仓库列表>`：调用 `/usr/bin/pacman-conf --config "$config"` 核对退出码为 0 且无 stderr、全局及各仓库有效 `SigLevel` 均含 `PackageRequired` 与 `PackageTrustedOnly`、仓库列表与声明完全一致且各仓库有非空 `Server`。
  - `/etc/paru.conf` 落盘前执行 `/usr/bin/sh -c <脚本> dotm-paru %s`：在隔离环境（`HOME=/dev/null`、`XDG_*=/dev/null`、`PARU_CONF="$1"`）下调用 `/usr/bin/paru --version` 并要求退出码为 0 且无 stderr。

### 产出文件与目录

| 路径 | 类型与权限 | 生成条件 | 用途与内容来源 |
| --- | --- | --- | --- |
| `/etc/pacman.conf` | 文件，`root:root`，`0644` | 始终 | pacman `[options]`、`[core]`/`[extra]`/可选 `[multilib]`、自定义仓库及受控 `extra_config`（仅允许 `VerbosePkgLists`、空行与注释） |
| `/etc/paru.conf` | 文件，`root:root`，`0644` | 始终 | paru `[options]`、自定义仓库及受控 `paru_extra_config`（仅允许 `CleanAfter`、`NewsOnUpgrade`、空行与注释） |

模块自身不产生额外运行时副作用文件；首次覆盖原有配置时 dotm 会自动保留 `.bak` 备份。
