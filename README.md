# dotm

**[dotm 用户文档站](https://xingjianxu.github.io/dotm/)** 收录快速上手、安装与部署、配置示例、命令行参考、Ruby DSL 指南，以及导入和敏感配置用法。

dotm 用 Ruby 声明多台 Arch Linux 主机的软件和配置。把 Git 等独立配置写成 module，用 feature 组合常用场景，也可以从主机直接启用 module。发起端从当前工作区构建配置包，目标端对照实机状态预览和应用。配置可以在本机应用，也可以通过 SSH 分发。

dotm 可以管理文件、目录、符号链接、pacman 与 AUR 软件包、账号、systemd 服务和定时器、环境变量及 age 加密的敏感配置。

用统一端口表让服务、防火墙和跨主机客户端引用同一个端口名。部署前运行 `dotm ports --host lab` 可离线查看生效值、占用状态和声明来源，发现同一主机已登记的端口声明之间的冲突。外部脚本可用 `dotm ports get <name>` 读取单个端口的生效值。[端口表 DSL](docs/spec/declarations.md#ports)

用 `networks` 描述接口拓扑、DHCP/DNS/RA、PPPoE、组网、防火墙与透明代理。DSL 2 使用 `mesh` 和 `proxy` 声明逻辑名称，Arch 后端选择 EasyTier 和 dae。用 `dotm networks --explain -H lab` 查看推导过程，用 `dotm networks get lan.interface -H lab` 离线读取网卡名。[网络声明 DSL](docs/spec/networks.md)

将磁盘布局写在主机配置中，用 `dotm disk provision` 预览和重建本机硬盘，或用 `dotm disk script` 生成独立脚本，在离线安装环境中分区、格式化、挂载、导出 fstab 和配置 Snapper。日常部署用同一份声明管理 `/etc/fstab` 和数据盘挂载。[磁盘布局与挂载指南](https://xingjianxu.github.io/dotm/disks.html)

使用 `use_module "@/git", editor: "nvim"` 启用配置单元。多处引用同一个 module 时，dotm 为每台主机上的每个目标用户合并参数。[Module 规则和示例](docs/spec/declarations.md#modules)

`use_module "network/ssh"` 引用内置模块，`use_module "@/network/ssh"` 引用工作区模块。[内置定义解析规则](docs/spec/declarations.md#builtin)

在 `dsl 2` 主机中，可用 `default_user "alice", identity_secret: "@/secrets/alice.age"` 将 SSH 私钥部署到 `~/.ssh/id_rsa`。 [账号 SSH 密钥](docs/spec/system-resources.md#account-ssh)

内置 feature 文档 · [`base`](docs/spec/base.md) 配置主机设置与系统监控和管理工具、主账号、Fish 和 SSH 公钥登录 · [`dev`](docs/spec/dev.md) 组合 Rust、JS、Git、GitHub CLI 和开发工具 · [`shell`](docs/spec/shell.md) 组合 Fish、ripgrep、fzf 和 zoxide 等工具。

内置模块文档 · [`ai/antigravity`](docs/spec/ai/antigravity.md) · [`ai/codex`](docs/spec/ai/codex.md) · [`ai/pi`](docs/spec/ai/pi.md) · [`dev/gh`](docs/spec/dev/gh.md) · [`dev/git`](docs/spec/dev/git.md) · [`dev/js`](docs/spec/dev/js.md) · [`dev/rust`](docs/spec/dev/rust.md) · [`dev/tools`](docs/spec/dev/tools.md) · [`editor/neovim`](docs/spec/editor/neovim.md) · [`network/caddy`](docs/spec/network/caddy.md) · [`network/dae`](docs/spec/network/dae.md) · [`network/ddns-go`](docs/spec/network/ddns-go.md) · [`network/dnsmasq`](docs/spec/network/dnsmasq.md) · [`network/easytier`](docs/spec/network/easytier.md) · [`network/fail2ban`](docs/spec/network/fail2ban.md) · [`network/imnulogin`](docs/spec/network/imnulogin.md) · [`network/networkmanager`](docs/spec/network/networkmanager.md) · [`network/nftables`](docs/spec/network/nftables.md) · [`network/pppoe`](docs/spec/network/pppoe.md) · [`network/smbd`](docs/spec/network/smbd.md) · [`network/ssh`](docs/spec/network/ssh.md) · [`network/sshd`](docs/spec/network/sshd.md) · [`network/xray`](docs/spec/network/xray.md) · [`package-manager/arch`](docs/spec/package-manager/arch.md) · [`shell/fish`](docs/spec/shell/fish.md) · [`shell/tools`](docs/spec/shell/tools.md) · [`system/base`](docs/spec/system/base.md) · [`system/sudo`](docs/spec/system/sudo.md) · [`system/sysctl`](docs/spec/system/sysctl.md) · [`system/users`](docs/spec/system/users.md) · [`systemd/journald`](docs/spec/systemd/journald.md) · [`systemd/timesyncd`](docs/spec/systemd/timesyncd.md)。 [内置目录与升级说明](https://xingjianxu.github.io/dotm/builtin/#升级现有模块调用)

## 为 Agent 安装 dotm 使用 Skill

<!-- #region dotm-usage -->
准备 Node.js 22.20 或更高版本及 `npx`。在自己的 dotm 配置仓库根目录运行以下命令，按提示选择使用的 Agent。

```bash
npx skills add xingjianxu/dotm --skill dotm-usage
```

在新的 Agent 会话中调用 `dotm-usage`，并说明目标主机、配置需求和预期操作。例如「用 dotm 给 `lab` 持久化 journald 日志，限制为 256 MiB，只做预览并汇报差异」。dotm 程序按安装指南单独安装。
<!-- #endregion dotm-usage -->

## 在 Arch Linux 上安装

在已更新的 Arch Linux x86_64 上安装构建工具和 Git，再用普通账号打包安装。

```bash
sudo pacman -S --needed base-devel git
git clone https://github.com/xingjianxu/dotm.git
cd dotm/packaging/arch
makepkg -si
```

同一个 Arch 包安装 `/usr/bin/dotm`，并将内置模块、feature、配套文件和运行时脚本安装到 `/usr/share/dotm/`。pacman 会自动安装包依赖 `jq`、`ruby` 和 `ruby-erb`。纯 SSH 目标端用 `sudo pacman -U <包路径>` 安装同一构建的 Arch 包，通过 SSH 接收并处理配置包。配置求值和工作区都在发起端。 [安装与部署指南](https://xingjianxu.github.io/dotm/usage.html)

已安装 dotm 的 Arch Linux x86_64 主机可运行 `dotm update`，从 GitHub Pages 读取最新 `master` 包的发行索引，已是同一版本时直接退出，需要更新时下载、校验并安装。运行更新前请确保已安装可选依赖 `curl`。 [更新指南](https://xingjianxu.github.io/dotm/usage.html#update)

## 从 Arch LiveCD 安装主机

在工作区用 `dotm installer script --host lab` 生成主机安装脚本。在原生 Arch 管理机可加 `--offline` 一并准备配套软件。安装目标以 64 位 UEFI 启动，并将本轮新建或重建的 GPT ESP 挂载到 `/boot`。进入 Arch LiveCD 后先运行 `bash install-lab.sh plan` 检查方案，再运行脚本、绑定目标设备并确认擦除范围。安装器会在首次启动前应用主机配置，完成后提示移除介质并重启。 [LiveCD 安装与恢复](https://xingjianxu.github.io/dotm/install.html)

LiveCD 脚本和 `dotm installer image build` 生成的裸盘镜像都会将构建所用的配置工作区安装到 `/etc/dotm`。装机后用 `dotm config` 核对路径和来源。可用 `-C` 或 `DOTM_WORKSPACE` 指定工作区。未显式指定时，dotm 依次检查当前目录及上级、有效的用户 `repo` 和系统工作区。系统设置和私钥保存在 `/etc/dotm/.current/`。系统环境快照保存在 `/var/lib/dotm/environment.json`。Git 工作区在根 `.gitignore` 添加 `/.current/`。 [装机后的工作区](https://xingjianxu.github.io/dotm/install.html#installed-workspace)

## 按主机声明需求

新建工作区的主机以 `dsl 2` 开头。当前提供 Arch Linux 后端。主机和 feature 描述需求，dotm 在构建时离线选择实现。以反向代理为例。

```ruby
dsl 2
web do
  site "api.example.org" do
    reverse_proxy "127.0.0.1:3000"
  end
end
```

Arch 后端将站点交给 `network/caddy`。具体软件选项用 `use_module` 设置。在 `dotm build --json` 中查看 `resolution` 了解选择结果。无标记主机保留原有行为。新版 `default_user` 不授予免密 sudo，迁移前请核对授权。[顶层 DSL 与迁移](https://xingjianxu.github.io/dotm/top-level-dsl.html)

## 快速开始

在尚未预设或绑定 dotm 主机名的机器上，用已加入 `dotm` 组的账号运行下列命令。 [准备本机特权服务](https://xingjianxu.github.io/dotm/usage.html#privileged-socket)示例以当前 hostname 为配置名，在当前用户的家目录写入一个测试文件。

```bash
workspace=$(mktemp -d "$HOME/dotm-quickstart.XXXXXX")
cd "$workspace"
dotm init
cat > "hosts/$(uname -n).rb" <<EOF_RUBY
dsl 2
default_user "$(id -un)"
file "~/dotm-demo.conf", content: "managed by dotm\n", mode: 0o600
EOF_RUBY
```

```bash
dotm plan
dotm apply
cat "$HOME/dotm-demo.conf"
```

`plan` 显示将新增的文件。首次 `apply` 在通过预检后绑定本机的逻辑主机名。最后一条命令应输出 `managed by dotm`。部署到远程主机时使用 `dotm plan -H lab` 和 `dotm apply -H lab`，将 `lab` 换成你的逻辑主机名。用逗号分隔多个名称，或用 `--all` 选择工作区中的全部主机。 [SSH 与多主机示例](https://xingjianxu.github.io/dotm/examples.html)

终端中的 `plan` 和 `apply` 按主机分组，标出新增、更新、接管和风险。用 `--verbose` 展开详情，用 `--color never` 关闭颜色。`dotm apply --confirm` 先展示本轮预览，确认后复用已预览的配置包。脚本可给 `plan`、`apply`、`build` 和 `ports` 加上 `--json`，从同一个 JSON 对象读取各主机结果。 [命令行参考](https://xingjianxu.github.io/dotm/cli.html#report-output)

## 导入现有配置

已经部署过的文件如果在实机上改过，先用 `dotm sync diff` 核对，再用 `dotm sync pull --dry-run '~/.config/nvim'` 预演。确认后去掉 `--dry-run` 写回工作区。远程主机加 `--host lab`。请在 `apply` 覆盖文件之前[回收要保留的修改](https://xingjianxu.github.io/dotm/import.html#pull)。

在配置工作区用 `dotm import <本机路径> <目标.rb>` 导入本机文件、目录或符号链接。路径里的冒号是普通字符，`lab:config` 指当前目录下的同名文件。第二个参数指定写入声明的 Ruby 文件。用 `--dry-run` 先核对配套文件与声明片段，用 `--json` 读取结构化报告。遇到读取权限不足时，dotm 通过本机的 `dotm.socket` 读取来源。把示例中的 `hosts/lab.rb` 换成你的主机入口。

```bash
dotm import "$HOME/.config/git/config" hosts/lab.rb --user "$(id -un)"
dotm import /etc/example/app.conf hosts/lab.rb
```

整目录也可以一次导入。例如，`dotm import "$HOME/.config/nvim" hosts/lab.rb --user "$(id -un)"` 会生成一条带 `source:` 的 `directory` 声明。加上 `--exclude .git --exclude '*.swp'` 可跳过 Git 元数据和交换文件，规则会写入声明的 `exclude:`。将 Ruby 声明和配套目录一起提交到 Git。导入用空 `.keep` 保留空目录，用 Ruby 声明保存特殊权限。已有旧目录元数据时，按[迁移说明](docs/spec/import.md#迁移旧目录元数据)转换后再部署。

检查生成的 Ruby 声明和配套文件后，用 `dotm plan --host lab` 预览该配置在远程主机上的变更。 [导入配置](https://xingjianxu.github.io/dotm/import.html)

## 管理敏感配置

在配置仓库运行 `dotm secret key init` 生成仓库密钥，或用 `dotm secret key import <路径>` 导入已有私钥。私钥默认写入 `/etc/dotm/.current/age.txt`。普通用户可以用 `--identity <私钥路径>` 指定仓库外的可写位置。用 `dotm secret encrypt <密文路径.age>` 加密内容，通过 `secret("密文路径.age")` 从声明文件所在目录引用。用 `@/` 可从工作区根目录引用。部署时将同一私钥安装到目标机的 `/etc/dotm/.current/age.txt`。[敏感配置](https://xingjianxu.github.io/dotm/secrets.html)

## 文档与反馈

- 有问题或功能建议，可以[提交 Issue](https://github.com/xingjianxu/dotm/issues)。参与开发请从[设计索引](design.md)和[项目指南](AGENTS.md)开始。
- 影响安装、部署、命令、配置声明或示例的改动，请在同一个 PR 更新 `docs/site/` 中受影响的用户文档。 [用户文档维护](AGENTS.md#维护用户文档)
