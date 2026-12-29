# 导入现有配置

用 `dotm import` 把运行命令这台机器上的文件、目录或符号链接收进配置仓库，再选择要部署的主机。

```bash
dotm import <本机路径> <目标.rb> [--dry-run] [--json] [其他选项]
```

第一个参数指定本机来源。相对路径从当前目录解析，例如 `lab:config` 指当前目录下的同名文件，冒号是文件名的一部分。第二个参数指定写入声明的 Ruby 文件，可使用相对于当前目录的路径或绝对路径，文件须在配置工作区内。导入阶段只写配置工作区。检查生成的声明和配套文件后，用 `dotm plan` 预览，执行 `dotm apply` 时目标端才会接管文件。

## 预演导入 {#preview}

先用 `--dry-run` 检查来源、路径冲突以及将写入的配套文件和 Ruby 声明，预演保留工作区文件。需要保存报告时加 `--json`，读取 `written_files` 和 `declaration`。

```bash
dotm import /etc/example/app.conf hosts/lab.rb --dry-run --json
```

核对结果后去掉 `--dry-run` 才会发布。 [dotm import 命令参考](./cli/import.md#preview)

<a id="pull"></a>

## 把实机修改同步回仓库

直接改过受管文件后，先运行 `dotm sync`，它默认比较实机与工作区。**在保留手工改动之前不要运行 `apply`**，它会按工作区声明覆盖实机文件。首次使用反向同步时，如果旧版部署没有留下比较基线，请先备份需要保留的实机内容，再用原有的 `import` 或手动合并更新源文件。

例如，已经部署过带 `source:` 的 Neovim 目录，在本机修改了 `init.lua` 后，可以只回收这一个文件。

```bash
dotm sync diff '~/.config/nvim/init.lua'
dotm sync pull --dry-run '~/.config/nvim/init.lua'
dotm sync pull '~/.config/nvim/init.lua'
git status --short
git diff
dotm plan
```

普通文本里 `-` 是工作区原文，`+` 是实机内容。看到 `target` 表示只有实机改过，`workspace` 表示只有仓库改过，`conflict` 表示双方改动不同。遇到冲突先人工合并。看到 `converged` 表示双方已经一致，下一次成功的 `apply` 会更新比较基线。`sync pull` 只回写工作区，提交和部署仍由各自的命令执行。

远程主机同样从管理机的配置仓库操作。以下例子假设 `lab` 已部署过这个文件，且 SSH 登录账号可以访问 `lab` 上的 `dotm.socket`。

```bash
dotm sync diff --host lab /etc/example/app.conf
dotm sync pull --host lab --dry-run /etc/example/app.conf
dotm sync pull --host lab /etc/example/app.conf
dotm plan --host lab
```

| 遇到的情况 | 处理方法 |
| --- | --- |
| 新增了目录内的普通文件 | 预演整个目录，核对新增项和排除规则。新文件可能含私密数据，先排除这种文件并单独加密管理。 |
| 实机删了文件 | 核对后用 `--delete` 确认从递归源目录删除。独立声明需手动修改。 |
| 多个主机或路径共用同一个源 | 核对报告中的其他使用位置，确认都应变化再加 `--allow-shared`。 |
| 整份敏感文件 | 用 `--secret` 显式授权加密回收。拼接或经转义的敏感项需要单独编辑。 |
| ERB、Ruby 或内置模块生成的配置 | 根据报告修改模板或声明。[`dev/git`](./builtin/modules/dev/git.md) 可回收直接声明的用户名和邮箱。 |
| 状态为 `unknown` | 核对部署历史、文件类型和读取权限。保留实机副本，人工核对来源后再处理。 |

不给路径时，一项冲突就会挡住本次所有回写。可以指定路径单独处理其他文件。引号里的 `~` 按声明中的目标账号匹配。如果多位用户都有相同的相对路径，请用目标端绝对路径选定一位用户。

## 导入本机文件

假设你想把当前用户的 Git 配置收进 `modules/git/module.rb`：

```bash
dotm import "$HOME/.config/git/config" modules/git/module.rb --user "$(id -un)"
```

这条命令会：
1. 把文件内容复制到配套目录 `modules/git/` 下，并保留部署权限（含可执行位）。
2. 在 `modules/git/module.rb` 中追加一条 `file` 声明。
3. 因为传入了 `--user`（或省略时该路径本身就在当前账号的家目录下），路径会自动简化成 `~/.config/git/config`，方便跨用户复用。

系统配置同样使用本机路径。

```bash
dotm import /etc/nginx/nginx.conf modules/nginx.rb
```

当前账号无法读取来源时，`import` 会通过本机的 `dotm.socket` 读取。Ruby 声明和配套文件仍由当前账号写入工作区。 [启用本机特权服务](./usage.md#privileged-socket)

## 部署到远程主机

例如，要让 `lab` 使用管理机上的 `/etc/example/app.conf`，将本机文件导入该主机的入口，检查声明和配套文件，然后通过 SSH 预览并应用。

```bash
dotm import /etc/example/app.conf hosts/lab.rb
dotm plan --host lab
dotm apply --host lab
```

以前使用 SSH 来源生成的 Ruby 声明和配套文件可以继续部署。若要重新采集另一台机器的配置，可以在那台机器上准备配置工作区，用本机路径运行 `dotm import`，再提交更新。

## 导入整棵目录

把整个配置目录一次性纳入管理：

<!--@include: ../spec/import.md#directory-import-example-->

执行后，dotm 会完成以下工作：
1. 将收录的条目复制到配套路径 `features/editor/nvim/`（可用 `--as <名称>` 自定义目录名），包含隐藏文件、子目录和符号链接（保留原始链接目标）。
2. 在 `features/editor.rb` 中生成一条带 `source:` 和 `exclude:` 的递归 `directory` 声明。
3. **保留空目录**：由于 Git 不追踪空目录，dotm 会自动在空叶目录中创建一个 0 字节的 `.keep` 文件；将来部署时会创建对应目录并自动跳过 `.keep`。
4. **保留特殊权限**：如果根目录权限不是 `0755`，会在递归声明上写入 `mode:`；如果树内个别文件或子目录偏离默认权限（如 `0600` 私密文件或 `0700` 目录），会自动追加只含 `mode:` 的独立 `file` / `directory` 声明，确保经 Git 克隆后权限依然准确还原。

每个 `--exclude` 接收一个模式，可重复指定。上例跳过任意层级的 `.git` 和 `*.swp`，以及相对于导入根的 `lua/local.lua`。命中目录会跳过整棵子树。给带通配符的模式加引号，由 dotm 匹配。 [Ruby API 的排除规则](./ruby-api.md#directory-excludes)

请将 Ruby 声明文件和配套目录一起提交到 Git。

### 再次导入（增量更新目录）

当你在机器上改了 `~/.config/nvim` 里的文件，想把改动同步回仓库时，再次运行同一条 `dotm import` 命令即可：
- 已存在的文件会更新为最新内容，新增的文件和子目录会自动收录。
- 如果机器上删掉了某个文件，dotm **不会**贸然从仓库删除，而是列出缺项让你决定（若确认要撤回，从配套目录删掉对应文件并移除它的专属 Ruby 声明即可）。
- 如果某项在 Ruby 中有显式权限声明而磁盘上的权限不同，会保留 Ruby 声明并提示两边差异。

再次导入会沿用 Ruby 中的规则，新的 `--exclude` 会追加到已有列表中。比如，单独导入 `nvim/lua` 时指定 `--exclude '*.tmp'`，会在原声明中追加 `lua/**/*.tmp`，其他子目录照常收录。被新规则命中的旧副本会留在仓库中，后续停止同步和递归部署。要取消排除，编辑 Ruby 声明。若规则由 Ruby 表达式计算，请直接编辑表达式来追加规则。

冲突处理、导入锁与写入失败时的回滚见[整目录导入规范](https://github.com/xingjianxu/dotm/blob/master/docs/spec/import.md#整目录导入和更新)。

## 配套文件放在哪？如何拆成独立 `.rb` 文件？

dotm 根据你指定的 `<目标.rb>` 自动决定配套文件的存放目录：

| `<目标.rb>` 的类型 | 配套文件存放目录 |
| --- | --- |
| `hosts/<名称>.rb` 或 `hosts/<名称>/host.rb` | `hosts/<名称>/` |
| `features/<名称>.rb` 或 `features/<名称>/feature.rb` | `features/<名称>/` |
| `modules/<名称>.rb` 或 `modules/<名称>/module.rb` | `modules/<名称>/` |
| 工作区内任意自定义 `.rb`（如 `common/keymaps.rb`） | 该 `.rb` 文件所在目录（如 `common/`） |

向本机尚未启用的 feature 导入时，dotm 会按本机主机入口的 DSL 版本检查已有声明。没有本机入口或版本标记时按旧版检查。版本标记只写在[主机入口](./top-level-dsl.md)，导入不会自动迁移版本。

如果你想把一组导入配置单独拆出来，让多个 feature 共享，可以先导入一个独立文件。

```bash
dotm import ~/.config/editor/keys.conf common/keymaps.rb
```

然后记住在需要使用它的主机或 feature 入口中通过 `include_file` 加载它（否则独立 `.rb` 文件不会自动参与构建）：

```ruby
# features/editor/feature.rb
include_file "common/keymaps.rb"
```

## 导入整份敏感文件

如果待导入的文件包含密码、私钥或令牌，**不要用普通导入**（否则明文会进入仓库），而是加上 `--secret <密文路径>`：

```bash
dotm import /etc/example/private.conf hosts/lab.rb --secret hosts/lab.credentials.age
```

- `--secret` 导入单个普通文件，与 `--as`、`--exclude` 互斥。
- 目标 Ruby 文件和 `--user` 沿用普通导入的资源定位规则。
- 本机读取进程用工作区公钥 `keys/dotm.pub` 加密文件。
- 密文写到指定的工作区相对 `.age` 路径。示例会在 `hosts/lab.rb` 中添加 `content: secret("lab.credentials.age")`，相对于该文件解析。
- 想刷新已有的敏感条目时，再次把导入目标指向包含原声明的同一个 Ruby 文件即可。

关于工作区密钥与解密，请阅读 [敏感配置与密钥管理](./secrets.md)。

## 重复导入、重名与跳过规则

导入检查冲突时会显示当前生效的内置声明及其位置。可用指定的工作区 Ruby 文件和配套资源创建本地同名定义。例如导入目标为 `modules/team/editor.rb` 时，配套资源放在 `modules/team/editor/`，以 `use_module "@/team/editor"` 引用。参见 [内置配置单元总览](./builtin/index.md) 与 [Ruby API 的内置定义解析规则](./ruby-api.md#引用内置定义builtin)。

- **更新已有静态文件**：如果目标 Ruby 文件里已经存在唯一且明确的静态 `source:` 声明，再次导入只会覆盖配套文件的内容，不会重复追加 Ruby 代码。
- **配套文件名冲突**：默认沿用来源文件名（或目录名）。如果配套目录里已经有一个同名文件被别的声明占用，dotm 会停止并提示冲突，此时用 `--as <相对路径>` 换个名字即可：
  ```bash
  dotm import /etc/app/config common/app.rb --as etc-app-config
  ```
- **自动跳过的情况**：由 `template(...)`（ERB）或其他 Ruby 代码动态生成的 `content:`、以及敏感文件（未加 `--secret` 时），普通导入会自动跳过并报告原声明位置。
- **无法确定匹配**：如果存在条件分支、动态路径或多个可能匹配的声明，dotm 会报错并列出文件路径和行号，避免写错位置。

## 排除后仍出现受管文件

例如先导入权限为 `0600` 的 `private.tmp`，再用 `--exclude '*.tmp'` 导入同一目录。`Skipped` 表示已停止递归同步。若同时显示 `Still declared`，请按提示的文件名和行号检查单独的权限声明。只想停止同步内容时可以保留它。想彻底停止管理时，核对并移除该路径的独立声明，再运行 `dotm plan` 查看撤回候选。

如果目标文件已消失，单独的权限声明无法创建文件。请根据需要恢复内容来源或移除该声明。
