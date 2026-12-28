# 快速上手

这篇指南带你用几分钟在一台 Arch Linux 机器上完成安装、编写第一份配置，并亲手体验“先预览、再应用”的工作流。

## 第一步：安装 dotm

在已更新的 Arch Linux（`x86_64`）上，使用**普通用户账号**执行以下命令构建并安装 `dotm`：

```bash
sudo pacman -S --needed base-devel git
git clone https://github.com/xingjianxu/dotm.git
cd dotm/packaging/arch
makepkg -si
```

安装完成后，检查版本和 Ruby 环境（需要 Ruby 3.2 或更高版本）：

```bash
dotm --version
ruby --disable-gems -rerb -e 'puts RUBY_VERSION'
```

> [!TIP]
> 如果你平时使用 Fish Shell，安装 Arch 包后重新打开一个 Fish 终端，就可以直接使用 `dotm` 的 Tab 自动补全。

确认运行 `apply` 的账号属于 `dotm` 组，并启用本机的 `dotm.socket`。 [本机特权服务](./usage.md#privileged-socket)

## 第二步：创建配置仓库

dotm 通过一个普通的文件夹（通常用 Git 管理）存放你的所有配置。我们先建一个临时练习目录：

```bash
dotm init --new ~/dotm-demo
cd ~/dotm-demo
dotm check
mkdir -p features/editor
```

脚手架生成以 `dsl 2` 开头的主机入口和 `.gitignore`，练习还会用到以下目录。
- **`features/`**：可复用的功能组合，例如开发工具集。
- **`hosts/`**：每台主机的入口文件，用来决定这台机器要启用哪些 feature 和 module。

具体软件配置放在 module，可以由多个 feature 共用。[两个 feature 共用 Git module](./examples.md#shared-git-module)

### 1. 写一个可复用的 feature

创建一个名为 `editor` 的功能组（feature）。它接收 `theme` 参数，并用 ERB 模板生成配置文件。

创建 `features/editor/feature.rb`：

```ruby
# 定义一个可选参数，默认值是 "light"
param :theme, default: "light"

# 渲染同目录下的 settings.erb，并写入目标用户的家目录
file "~/dotm-editor.conf", content: template("settings.erb"), mode: 0o600
```

创建对应的模板文件 `features/editor/settings.erb`：

```erb
# 由 dotm 自动生成
host=<%= host_id %>
user=<%= target_user %>
theme=<%= params[:theme] %>
```

模板里的 `host_id`、`target_user` 和 `params` 都是 dotm 提供的内置上下文，分别代表当前主机名、目标用户名和传入的参数。

### 2. 写本机的主机配置

先运行 `dotm config` 查看本机使用的配置名。只有在没有预设或既有绑定时，dotm 才使用 `uname -n` 返回的完整主机名。以下示例假设本机尚未设置配置名，练习目录与演示文件也尚不存在。若已有配置，请在独立测试机上练习。

执行下面命令，替换当前主机入口中的注释示例。

```bash
cat > "hosts/$(uname -n).rb" <<EOF
dsl 2

default_user "$(id -un)"
use_feature "editor", theme: "dark"
EOF
```

- `dsl 2` 为此主机启用新版 DSL，目标平台默认为 Arch Linux。
- `default_user` 将后续用户级配置（比如 `~/` 开头的路径）设为当前用户。管理员授权单独声明。
- `use_feature "editor", theme: "dark"` 启用刚才写的 feature，并把主题设为 `dark`。

此时你的目录结构应该是这样的：

```text
~/dotm-demo/
├── .gitignore
├── hosts/
│   └── <你的主机名>.rb
└── features/
    └── editor/
        ├── feature.rb
        └── settings.erb
```

## 第三步：预览并应用变更

确保你当前就在 `~/dotm-demo` 目录里，先用 `dotm plan` 预览将要发生什么：

```bash
dotm plan
```

`dotm plan` 不会应用配置或建立主机绑定。发起端可能在本地生成或更新配置包缓存。请确认预览只新增 `~/dotm-editor.conf` 并将权限设为 `0600`。

> [!NOTE]
> 只想了解变更时，可以在预览后结束练习。首次 `apply` 通过预检后会把主机绑定写入 `/var/lib/dotm/state/state.db`。即使后续操作失败，绑定也会保留。本机应用所需的特权由 `dotm.socket` 提供。

确认无误后应用配置。

```bash
dotm apply
```

应用完成后，查看生成的文件内容：

```bash
cat ~/dotm-editor.conf
```

输出应类似：

```ini
# 由 dotm 自动生成
host=你的主机名
user=你的用户名
theme=dark
```

## 第四步：体验差量更新与幂等性

现在再次运行预览：

```bash
dotm plan
```

系统状态与配置完全一致时，预览会显示 `无变更` 和未变资源的数量。

把 `hosts/<你的主机名>.rb` 里的 `theme: "dark"` 改成 `theme: "light"` 并保存，然后展开差异详情。

```bash
dotm plan --verbose
```

预览会列出待更新的文件、内容差异和声明来源。dotm 直接读取保存后的文件，因此保存后即可预览。

## 清理演示环境（可选）

以下步骤只移除演示文件和练习目录。首次应用建立的主机绑定仍会保留。

1. 删除 `hosts/<你的主机名>.rb` 中的 `use_feature "editor", ...` 一行。
2. 运行 `dotm apply`。dotm 会检测到 `~/dotm-editor.conf` 不再被任何配置声明，并询问你是“保留”、“删除”还是“稍后决定”——选择删除即可。
3. 最后删掉 `~/dotm-demo` 目录。

## 接下来看什么？

- 准备正式使用，或打算用一台机器管理多台 Arch 主机 → 阅读 [安装与部署](./usage.md)
- 想知道 dotm 如何保护已有文件不丢失、怎么处理冲突 → 阅读 [核心机制与安全保护](./how-it-works.md)
- 想用新版声明设置站点、网络或任务 → 阅读 [顶层 DSL 与 Arch 适配](./top-level-dsl.md)
- 想把电脑里现成的 dotfiles 快速迁进仓库 → 阅读 [导入现有配置](./import.md)
- 想看更多完整写法（软件安装、systemd 服务、环境变量等） → 阅读 [常见场景与示例](./examples.md)
