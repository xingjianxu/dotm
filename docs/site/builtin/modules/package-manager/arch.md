# `package-manager/arch` {#builtin-package-manager-arch}

用一个模块管理 Arch 主机上的 pacman 与 paru 系统配置。模块启用官方稳定仓库、Arch Linux CN 和 evine。官方仓库与 Arch Linux CN 默认使用 TUNA 镜像。首次常规应用会先配置 Arch Linux CN 仓库，再通过 pacman 补装缺失的 `paru`。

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

### 在新目标机上安装 paru

使用默认声明后，先运行 `dotm plan`，核对源配置、待装包以及备份，再运行 `dotm apply`。遇到签名信任问题时，按仓库指南核对目标机的 Arch 密钥环。目标机已用其他方式安装 paru 时，可传入 `package: nil` 直接接管已有的普通配置文件 `/etc/paru.conf`。[Arch Linux CN 仓库指南](https://www.archlinuxcn.org/archlinux-cn-repo-and-mirror/)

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
