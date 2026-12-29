# 安装与部署

本页介绍如何在不同机器上安装 dotm、组织配置仓库目录，以及如何把配置部署到本机或远程 Arch Linux 主机。

如果你只想先用 5 分钟跑通一个最小例子，建议先看 [快速上手](./quickstart.md)。

## 为 Agent 安装 dotm 使用 Skill

<!--@include: ../../README.md#dotm-usage-->

## 环境要求与安装

根据机器承担的角色不同，需要准备的软件也不一样：

| 机器角色 | 需要安装什么 | 说明 |
| --- | --- | --- |
| **管理机（发起部署）** | `dotm` 的 Arch 包 | 如果要通过 SSH 部署到其他机器，还需要 OpenSSH 客户端。 |
| **纯远程目标机** | `dotm` 的 Arch 包、OpenSSH 服务端 | 通过 SSH 接收配置包，无需克隆配置仓库。 |
| **本机同时发起并应用配置** | `dotm` 的 Arch 包 | 仅在本机使用时无需配置 SSH 服务端。 |

pacman 安装 dotm 的 Arch 包时会自动安装 `jq`、`ruby` 和 `ruby-erb`。发起端求值要求 Ruby 3.2 或更高版本。

> [!NOTE]
> 如果配置所用的模块需要安装 AUR 软件包，目标机还需要安装 `paru`，并准备一个可用的非 `root` 构建账号。

### 在 Arch Linux 上构建并安装

在已更新的 Arch Linux（`x86_64`）上，使用**普通用户账号**执行：

```bash
sudo pacman -S --needed base-devel git
git clone https://github.com/xingjianxu/dotm.git
cd dotm/packaging/arch
makepkg -si
```

安装完成后检查版本：

```bash
dotm --version
ruby --disable-gems -rerb -e 'puts RUBY_VERSION'
```

同一个 Arch 包安装可执行文件 `/usr/bin/dotm` 和 Fish 自动补全脚本，并将内置模块、feature、配套文件和运行时脚本安装到 `/usr/share/dotm/`。可以用 `pacman -Ql dotm` 查看安装清单。 [PKGBUILD](https://github.com/xingjianxu/dotm/blob/master/packaging/arch/PKGBUILD)

安装还会初始化本机运行状态。

- 创建系统组 `dotm`。
- 创建状态目录 `/var/lib/dotm`、锁文件 `/run/dotm/apply.lock`，并初始化状态数据库 `/var/lib/dotm/state/state.db`。
- 安装并默认启用按需拉起的特权 socket 单元 `dotm.socket`（`/run/dotm/dotm.sock`，`root:dotm`、`0660`）与 `dotm.service`（空闲自动退出）。

从使用 `/var/lib/dotm/state.db` 的版本升级前，先结束进行中的 dotm 应用和安装。Arch 包升级会迁移原有状态，保留主机绑定和受管记录。如果使用手动替换的二进制，或包升级时遇到锁占用，在运行中的应用结束后执行 `sudo dotm __initialize-state` 完成迁移。

对声明了 `disks` 的主机，普通预览和应用会管理已存在文件系统的挂载条目。已有主机补充唯一标签后即可接管匹配的 fstab 行。参见[日常管理已格式化的数据盘](./disks.md#日常管理已格式化的数据盘)。

### 更新本机的 dotm {#update}

在已安装 dotm 的 Arch Linux x86_64 主机上，更新命令可以从任意目录运行。

```bash
dotm update
```

本命令使用 `curl` 和 `jq`。Arch 包会安装 `jq`，运行更新前请确保可选依赖 `curl` 已安装。命令先读取 [GitHub Pages 上的 latest 发行索引](https://xingjianxu.github.io/dotm/dotm-install-channel.json)。已安装同一版本时，命令提示已是最新版本并退出，无需下载包或提权。需要更新时，命令从 GitHub Releases 下载 `master` 包，核对 SHA-256，再执行本机的 `pacman -U --needed`。普通用户会在安装阶段通过 sudo 提权，请按 pacman 的提示确认。

如果旧版 `dotm update` 访问 GitHub Raw 时收到 HTTP 503，可在最新的 dotm 源码目录中按下节步骤安装一次 `latest` 包。之后直接运行 `dotm update` 即可。

### 使用已发布的 Arch 包

从信任的 dotm 源码检出运行以下命令。`latest` 选取通过测试并已发布的 `master` 包，`stable` 选取最新正式 Release，`vX.Y.Z` 固定正式版本。

```bash
sudo pacman -Syu --needed jq curl
channel=latest
work=$(mktemp -d)
scripts/release/channel.sh resolve "$channel" \
  --index-out "$work/index.json" > "$work/release.json"
url=$(jq -er '.url' "$work/release.json")
package="$work/${url##*/}"
curl --fail --show-error --location --proto '=https' --proto-redir '=https' -o "$package" "$url"
scripts/release/channel.sh verify "$channel" "$work/index.json" \
  --package "$package" && sudo pacman -U "$package"
```

手工离线校验单个发行包时，先在联网机器上准备所选包和索引 `index.json`，经可信介质转移到运行 `verify` 的机器。校验仅使用本地 `jq` 和 `sha256sum`，纯目标机也可在管理机完成校验后复制该包。缺少正式版、清单格式不符或包摘要有误时，命令会退出。参见 [发布与校验规范](https://github.com/xingjianxu/dotm/blob/master/docs/spec/install-release.md)及 [Arch LiveCD 配对安装流程](./install.md)。

### 安装到纯远程目标机

把刚才在管理机构建出来的 `dotm-*.pkg.tar.zst` 复制到目标机，直接用 `pacman` 安装即可：

```bash
sudo pacman -U ./dotm-*.pkg.tar.zst
```

建议管理机和目标机使用同一版本的 dotm。部署 `dsl 2` 配置前，先更新目标端到支持平台校验的版本。目标端会在写入前核对包要求的能力和目标根的 Arch 标识。构建工具只需留在管理机。[顶层 DSL 与 Arch 适配](./top-level-dsl.md)

## 查询内置配置

运行 `dotm builtin --filter ssh` 查找相关内置单元，用 `dotm builtin info network/sshd` 查看接口和调用示例。这两条命令可以在纯目标机运行。 [内置命令参考](./cli.md#builtin)

## 创建或克隆配置工作区

`dotm init` 在当前目录生成最小工作区，也可用 `dotm init --new ~/dotfiles` 指定新目录。新建入口以 `dsl 2` 开始。用 Git URL 调用 `dotm init` 会克隆仓库并完成本机初始化，主机文件沿用仓库里的版本。生成或克隆后，在工作区运行 `dotm check` 和 `dotm plan`。[dotm init](./cli/init.md)

已有工作区可以逐台迁移。同一个仓库可以同时使用新版主机和无标记主机，feature 与拆分文件按调用主机的版本执行。迁移前先记录已有的权限、端口、软件包和计划，再把软件专用设置移入 module。[迁移步骤](./top-level-dsl.md#migration)

## 配置仓库目录结构

一个典型的 dotm 配置仓库长这样：

```text
dotfiles/
├── hosts.rb                        # 可选：覆盖 SSH 连接 IP
├── ports.rb                        # 可选：全局及指定主机的端口覆写
├── hosts/
│   ├── laptop.rb                   # 单文件写法的主机入口
│   ├── laptop/                     # laptop 的配套文件和模板
│   └── server/
│       ├── host.rb                 # 目录写法的主机入口（与 server.rb 二选一）
│       ├── token.age               # 可选：与声明放在同一目录的密文
│       └── disks.rb                # 可选的独立磁盘声明
├── features/
│   ├── tools.rb                    # 单文件写法的 feature
│   └── editor/
│       ├── feature.rb              # 目录写法的 feature（与 editor.rb 二选一）
│       ├── settings.erb            # ERB 模板
│       └── nvim/                   # 配套文件或整棵配置目录
├── keys/
│   └── dotm.pub                    # 可选：工作区 age 公钥
└── common/
    └── keymaps.rb                  # 可选：拆分出来的普通 Ruby 片段（需手动加载）
```

磁盘声明随主机维护。可用 `dotm disk provision` [在本机分区和格式化](./disks.md#local-provision)，也可以[生成离线安装脚本](./disks.md#准备脚本)。

Git 工作区在根 `.gitignore` 添加 `/.current/`，为 `/etc/dotm` 下的本机运行文件保留该目录。 [装机后的工作区](./install.md#installed-workspace)

### 单文件写法与目录写法

主机、feature 和 module 的入口都支持两种等价写法，可以根据复杂度自由混用：

- **主机入口**：`hosts/<名称>.rb` 或 `hosts/<名称>/host.rb`
- **feature 入口**：`features/<名称>.rb` 或 `features/<名称>/feature.rb`
- **module 入口**：`modules/<名称>.rb` 或 `modules/<名称>/module.rb`，配套文件放在 `modules/<名称>/`。通过 `use_module "@/名称"` 启用。名称可以分层，例如 `@/team/editor`。

需要注意两点：
1. **同一个名称只能选一种写法**。如果 `hosts/lab.rb` 和 `hosts/lab/host.rb` 同时存在，构建时会报错提醒你只保留一份。
2. **配套文件目录位置相同**。无论你写的是 `features/editor.rb` 还是 `features/editor/feature.rb`，里面的 `source:` 和 `template(...)` 都默认从 `features/editor/` 目录查找文件。所以前期可以先用单文件，以后文件变多时再改成目录写法，内部路径完全不用改。

### dotm 如何定位配置仓库 {#workspace-discovery}

dotm 按以下顺序查找工作区。可用的目录须包含 `hosts/` 或 `hosts.rb`。

1. 用 `-C` 或 `--workspace` 显式指定目录。
2. 使用非空的 `DOTM_WORKSPACE` 环境变量。
3. 从当前目录向上查找最近的工作区。
4. 检查当前账号配置的 `repo` 绝对路径。
5. 检查安装器部署的 `/etc/dotm`。

命令行或环境变量指定的目录无效时，dotm 返回 `2` 并停止查找。用 `dotm config` 查看实际路径和来源，或用 `dotm config get repo` 只读取路径。

```bash
dotm -C /home/alice/dotfiles plan
DOTM_WORKSPACE=/home/alice/dotfiles dotm check
dotm config set repo /home/alice/dotfiles
```

要同步工作区的上游提交，先用 `dotm repo --fetch` 查看领先和落后状态，再用 `dotm repo pull --dry-run` 预览。工作区干净且可快进时，运行 `dotm repo pull` 更新文件，再运行 `dotm plan` 预览这次配置变更。 [配置仓库状态与拉取](./cli.md#repo-sync)

> [!TIP]
> 每次执行 `build`、`plan`、`apply`、`sync diff` 或 `sync pull` 时，dotm 都会直接读取磁盘上的当前文件——**未提交到 Git 的修改也会立即生效**，方便本地边改边测。

## 部署前检查配置工作区

从工作区运行 `dotm check`，查看目录结构、Ruby 声明和密文格式检查结果。默认覆盖所有主机，也可用 `--all` 显式选择。修改一台主机时，可用 `dotm check -H lab` 聚焦该主机的求值。CI 可以运行 `dotm check --build --strict --json`，把完整配置包验证和告警纳入门禁。 [命令用法](./cli.md#check)

## 统一设置服务和防火墙端口

在主机入口用一个名称设置 SSH 端口，sshd 和 nftables 就能取到相同的值。防火墙规则可以写在服务声明前面。

```ruby
# hosts/lab.rb
dsl 2

port :sshd, 2222
networks do
  firewall do
    allow_input :ssh, protocol: :tcp, ports: port(:sshd)
  end
end
use_module "network/sshd"
```

部署前运行 `dotm ports --host lab`，检查 `sshd` 一行的端口是否为 `2222`、状态是否为「已占用」（JSON 中为 `active`），并核对主机覆写与模块占用的来源。外部脚本可运行 `dotm ports get sshd --host lab` 直接读取 `2222`。

若另一台主机的 SSH 客户端也需要这个值，把覆写移至根目录 `ports.rb` 的 `for_host "lab"` 块，再在客户端以 `port(:sshd, host: "lab")` 取值。[跨主机 SSH 配置示例](./examples.md#openssh-modules)

## 本机主机名匹配与主机绑定

当你省略主机选择直接在本机运行 `dotm plan` 或 `dotm apply` 时，dotm 需要决定“这台机器应该套用 `hosts/` 里的哪份配置”。

这里涉及三个概念，按下面的逻辑配合工作：

1. **首次部署前**：
   - 默认直接使用当前系统的完整主机名（`uname -n`）作为配置名（逻辑主机名）。
   - 如果系统名是 `archlinux`，而这台机器使用 `hosts/lab.rb`，可在首次 `apply` 之前设置逻辑主机名。

     ```bash
     dotm config set host lab
     ```

     启用本机 `dotm.socket` 且当前账号属于 `dotm` 组时，dotm 通过特权服务保存设置。无法使用该服务时，由管理员以 `root` 权限执行。 [本机特权服务](#privileged-socket)
2. **首次 `apply` 时建立绑定**：
   - 首次 `apply` 通过预检后、正式修改系统前，dotm 会把本次使用的逻辑主机名永久记录到 `/var/lib/dotm/state/state.db` 中。
   - **绑定之后，即使你以后修改了操作系统的 hostname，这台机器依然沿用原配置，不会意外切换。**
3. **防止误部署**：
   - 一台机器同一时间只接受一个逻辑主机名管理。
   - 如果本机已经绑定了 `lab`，无论是手动改错 `/etc/dotm/.current/config.toml` 里的 `host`，还是从管理机误执行 `dotm apply --host workstation` 连到这台机器，dotm 都会在修改任何文件前报错停止，并列出冲突的两个名称。

随时可以运行 `dotm config` 查看当前机器生效的配置名及其来源（是手动预设、已绑定，还是取自系统 hostname）。

## 本机部署与按需提权

若实机文件有要保留的手工修改，请先用 `dotm sync diff` 核对，再用 [`dotm sync pull`](./import.md#pull) 回收。即使出现手改警告，`apply` 仍会按声明覆盖文件。

日常在本机更新配置只需要两条命令：

```bash
dotm plan     # 预览变更（只读）
dotm apply    # 自动打包、重新检查并应用变更
```

### 本机特权服务 {#privileged-socket}

Arch 包默认启用 `dotm.socket`，由 systemd 按需启动特权服务。运行 `plan`、`apply`、`sync diff` 和 `sync pull` 时，服务在目标端处理资源。导入的源文件若需要特权，由发起端本机的服务读取。工作区的读取、Ruby 求值、打包和写入使用发起账号。机器级 `config set host`、`installer image build` 和默认使用系统私钥的命令也可使用此服务。

本机 `dotm disk provision` 同样使用该 socket，实装须在控制终端确认。root 账号可以直接执行。 [在本机分区和格式化](./disks.md#local-provision)

需要特权的部署账号应加入 `dotm` 组。加入该组等同于授予本机管理员权限，只应授权受信任的账号。管理员可以在运行特权操作的机器上启用服务并添加部署账号。以下示例把当前账号加入组，重新登录后生效。

```bash
sudo systemctl enable --now dotm.socket
sudo usermod -aG dotm "$(id -un)"
```

没有可用的 socket 时，dotm 以当前进程权限执行。若权限不足，`plan` 会报告预览不完整（退出码 `3`），`apply` 会在预检时报告已知的权限问题。`import` 遇到源读取权限错误时同样会报告。 [权限问题排查](./troubleshooting.md#privilege-errors)

## 通过 SSH 部署到远程主机

> [!IMPORTANT]
> 对 `plan` 和 `apply`，显式指定主机或使用 `--all` 时通过 SSH 访问所选目标，即使其中有本机。要直接操作本机，省略主机选择。

### 1. 准备 SSH 连接

先在管理机的 `~/.ssh/config` 中配好目标主机的 SSH 别名（包括用户名、端口、密钥、跳板机等），并确认能直接连上且目标机已安装 `dotm`：

```bash
ssh lab dotm --version
```

如果你希望把目标机的 IP 地址跟着配置仓库一起维护，可以在仓库根目录创建可选的 `hosts.rb`：

```ruby
# hosts.rb
host "lab", ip: "192.0.2.20"
```

这样 dotm 会用 `192.0.2.20` 覆盖连接地址，同时继续沿用 `~/.ssh/config` 中 `lab` 别名的用户名、端口和跳板机设置。

### 2. 单机与批量部署

```bash
dotm plan --host lab
dotm apply --host lab

# 同时预览或部署多台主机
dotm plan -H lab,workstation
dotm apply -H lab -H workstation
```

关于远程部署的几点说明：
- **远程提权**：远端 dotm 连接目标机上的 `dotm.socket`。需要特权时，在目标机启用该 socket，并将 SSH 登录账号加入目标机的 `dotm` 组。 [本机特权服务](#privileged-socket)
- 用 `--all` 选择工作区中的全部主机。该选项与 `-H` 和 `--host` 互斥。
- 批量操作默认最多同时处理 4 台主机，按选择顺序汇总结果。可用 `dotm config set jobs 1` 改为逐台执行。
- **远程首次绑定**：远程主机首次 `apply` 通过预检后，会自动绑定你在 `--host` 里指定的逻辑主机名。

用 `--verbose` 展开计划中的资源和声明来源。可用 `--icons emoji` 显示 Emoji 标题图标。批量任务的脚本可用 `--json` 读取每台主机的结果，并用进程退出码判断整批是否成功。 [颜色、图标与输出模式](./cli.md#report-output)

### 应用前确认

用 `dotm apply --confirm` 在应用前查看本机预览，远端可用 `dotm apply -H lab,workstation --confirm` 预览整批并一次确认。确认后使用已经预览的配置包。预检有失败时整批停止，取消或无待处理项时返回 `0`。

可用 `dotm config set confirm true` 默认开启。需要非交互执行且已开启此偏好时，使用 `dotm apply --no-confirm --json`。 [应用前确认](./cli/apply.md#confirm)

## 查看部署状态和检查环境

部署后运行 `dotm status --history` 回顾本机的应用记录。远程机器可从管理机使用 `dotm status --host lab` 查询。纯目标机上可加 `--no-workspace` 跳过本机工作区对照。

遇到部署前提或权限问题时，运行 `dotm doctor` 检查本机，或用 `dotm doctor --host lab` 同时检查发起端和远程目标。两条命令只读取目标状态，纯目标端无需 Ruby。远程查询按工作区的 `hosts.rb` 地址映射连接，也可使用 SSH 别名或 IP。 [部署状态](./cli.md#status) [环境检查](./cli.md#doctor)

## 手动构建与复用配置包

日常使用直接跑 `dotm plan` 和 `dotm apply` 就够了，它们会自动构建并缓存配置包。但在离线排查、审计包内容，或希望核对部署摘要时，也可以手动构建：

```bash
# 仅构建配置包，不连接目标机
dotm build --host lab
```

`build` 把 `.tar.zst` 配置包写入本地缓存目录（`$XDG_CACHE_HOME/dotm/bundles/`，默认 `~/.cache/dotm/bundles/`），并在文本报告中显示完整包路径和 SHA-256 摘要。显式传入 `--json` 时，结果放在同一个 JSON 对象的 `hosts` 数组中。

新版主机构建成功后可查看自动适配结果。每项选择记录逻辑需求、实现和来源。

```bash
dotm build -H lab --json | jq '.hosts[] | .resolution'
```

随后可以把摘要或文件路径传给 `plan` 或 `apply`：

```bash
dotm plan --host lab --bundle "<SHA-256或包路径>"
```

指定包不存在或已失效时，新版主机停止并说明原因。无标记的主机默认会根据当前工作区重新选包。`--json` 输出中，`bundle_selection.requested` 是请求的摘要或路径，`decision` 说明选择结果，`bundle_sha256` 是实际使用的摘要。

需要固定已审核的包时，使用同一份 SHA-256 摘要并加上 `--strict-bundle`。若工作区已改变或该包无法复用，操作会停止。指定路径时，严格模式核对该路径当前的内容。路径下的文件可以更换，因此建议审核流程使用摘要。

```bash
dotm plan --host lab --bundle "$sha256" --strict-bundle
dotm apply --host lab --bundle "$sha256" --strict-bundle
```

接下来建议阅读：
- [核心机制与安全保护](./how-it-works.md) — 了解自动备份、删除候选和配置合并规则
- [Ruby DSL 编写指南](./ruby-api.md) — 开始编写你的完整配置
- [常见场景与示例](./examples.md) — 参考多主机与系统服务的真实例子
