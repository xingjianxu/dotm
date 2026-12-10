# 快速上手

这篇指南带你用几分钟在一台 Arch Linux 机器上完成安装、编写第一份配置，并亲手体验“先预览、再应用”的工作流。

## 第一步：安装 dotm

在已更新的 Arch Linux（`x86_64`）上，使用**普通用户账号**执行以下命令构建并安装 `dotm`：

```bash
sudo pacman -S --needed base-devel git ruby ruby-erb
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

## 第二步：创建配置仓库

dotm 通过一个普通的文件夹（通常用 Git 管理）存放你的所有配置。我们先建一个临时练习目录：

```bash
mkdir -p ~/dotm-demo/hosts ~/dotm-demo/features/editor
cd ~/dotm-demo
```

目录里只需要两类文件：
- **`features/`**：可复用的功能组合，例如开发工具集。
- **`hosts/`**：每台主机的入口文件，用来决定这台机器要启用哪些 feature 和 module。

也可以通过 module 独立维护 Git 等配置。见 [两个 feature 共用 Git module](./examples.md#shared-git-module)。

### 1. 写一个可复用的 feature

我们创建一个名为 `editor` 的模块，它接受一个 `theme` 参数，并用 ERB 模板生成一个配置文件。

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

没有手动指定配置名时，dotm 默认按当前系统的完整主机名（`uname -n`）查找对应的主机入口文件。

执行下面命令，为当前机器生成主机配置：

```bash
cat > "hosts/$(uname -n).rb" <<EOF
default_user "$(id -un)"
use_feature "editor", theme: "dark"
EOF
```

这里做了两件事：
- `default_user` 告诉 dotm：下面所有用户级配置（比如 `~/` 开头的路径）都默认作用于当前用户。
- `use_feature "editor", theme: "dark"` 启用刚才写的 feature，并把主题设为 `dark`。

此时你的目录结构应该是这样的：

```text
~/dotm-demo/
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

`plan` 是只读操作，不会改动系统上的任何文件。你会看到 dotm 打算新增 `~/dotm-editor.conf` 并把权限设为 `0600`。

确认无误后，执行真正的应用：

```bash
dotm apply
```

> [!NOTE]
> 首次运行 `apply` 时，dotm 需要写入系统状态库（`/var/lib/dotm/state.db`）并把这台机器与当前逻辑主机名绑定起来。如果当前用户不在 `dotm` 系统组中，dotm 会自动调用 `sudo` 请求一次授权。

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

因为系统状态已经和配置完全一致，这次会显示没有任何变更。

接着试着把 `hosts/<你的主机名>.rb` 里的 `theme: "dark"` 改成 `theme: "light"`，然后直接运行：

```bash
dotm plan
```

你会看到 dotm 精准地标出了 `theme` 这一行的内容变化——**dotm 始终以工作区磁盘上的最新文件为准，不需要先 `git commit` 就能预览和测试。**

## 清理演示环境（可选）

如果这只是一个临时体验，你可以这样干净地撤回：

1. 删除 `hosts/<你的主机名>.rb` 中的 `use_feature "editor", ...` 一行。
2. 运行 `dotm apply`。dotm 会检测到 `~/dotm-editor.conf` 不再被任何配置声明，并询问你是“保留”、“删除”还是“稍后决定”——选择删除即可。
3. 最后删掉 `~/dotm-demo` 目录。

## 接下来看什么？

- 准备正式使用，或打算用一台机器管理多台 Arch 主机 → 阅读 [安装与部署](./usage.md)
- 想知道 dotm 如何保护已有文件不丢失、怎么处理冲突 → 阅读 [核心机制与安全保护](./how-it-works.md)
- 想把电脑里现成的 dotfiles 快速迁进仓库 → 阅读 [导入现有配置](./import.md)
- 想看更多完整写法（软件安装、systemd 服务、环境变量等） → 阅读 [常见场景与示例](./examples.md)
