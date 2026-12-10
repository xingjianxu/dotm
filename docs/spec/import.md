# 导入现有配置

<a id="import"></a>

`dotm import <本机路径> <目标.rb>` 在发起端读取文件、目录或符号链接，并将声明写入工作区内指定的 Ruby 文件。两个位置参数都可使用绝对路径，相对路径从执行命令的当前目录解析。来源中的冒号是普通字符。例如，`lab:config` 指当前目录下的同名文件，`lab:/etc/app.conf` 指当前目录下 `lab:` 子目录中的路径。来源缺失时，导入报告本机读取错误。

已导入的 Ruby 声明及配套文件可继续构建和部署。要将配置部署到远程主机，在导入后运行 `dotm plan --host <名称>` 和 `dotm apply --host <名称>`。

```bash
dotm import '~/.config/nvim/init.lua' features/editor/feature.rb --user alice
dotm import /etc/nginx/nginx.conf hosts/lab.rb --sudo
dotm import /etc/app/config common/app.rb --as etc-app-config
```

- 标准主机入口 `hosts/<名称>.rb` 和 `hosts/<名称>/host.rb` 将配套文件放在 `hosts/<名称>/`。标准 feature 入口 `features/<名称>.rb` 和 `features/<名称>/feature.rb` 将配套文件放在 `features/<名称>/`。标准 module 入口 `modules/<名称>.rb` 和 `modules/<名称>/module.rb` 将配套文件放在 `modules/<名称>/`。
- 自定义 Ruby 文件可以放在工作区内，配套源文件与模板均以声明文件所在目录为基准。目标文件可新建，也可写入尚未引用的文件。用户可通过 `include_file` 从实际入口显式执行拆分文件；同一文件可由多个 feature 复用。编写方式见 [Ruby 声明、模板与资源合并](declarations.md#split-files)。
- `--user <账号>` 在本机查找账号的实际家目录，并将其中的路径归约为 `~/...`。命令中用单引号包住 `~/...`，可让 dotm 按指定账号展开家目录。省略时，本机发起账号家目录内的文件按当前账号归约，其余路径按绝对路径导入。主机入口的用户路径记录相应用户，feature 与 module 的用户路径沿用启用它们的目标用户。
- 读取受保护的来源时，显式指定 `--sudo` 为本机读取进程提权。工作区求值和写入使用发起账号。

| 来源或已有声明 | 导入行为 |
|---|---|
| 首次导入普通文件 | 将配套文件写入对应资源目录，并向指定 Ruby 文件追加普通 DSL 声明。保留部署权限，包括执行位；仓库中的配套文件至少允许发起账号读取。 |
| 已有唯一且可确定的静态 `source:` 声明 | 只更新该声明引用的源文件，保留 Ruby 声明内容和位置。 |
| ERB 或其他 Ruby `content:` 生成的内容 | 跳过写回，报告原声明或模板的位置。普通导入也跳过敏感内容。 |
| 条件、动态路径或多个可能的已有声明 | 无法确定匹配时停止，报告 Ruby 文件和行号。确认或调整声明后可重试。 |
| 符号链接 | 声明链接本身，保留原始目标字符串，包括相对链接。 |
| 整个目录 | 生成一条带 `source:` 的 `directory` 声明。特殊权限用 Ruby 声明，空叶目录用配套树中的空 `.keep` 保留。 |

配套文件默认沿用来源文件名或目录名。目标名称已被其他文件占用时，dotm 报告冲突路径并停止。可用 `--as <相对路径>` 选定另一个配套名称。导入声明使用普通、可编辑的 Ruby。主机、feature 和 module 的入口发现只查找标准入口；`imports.rb` 按普通 Ruby 文件处理，需要显式执行才参与构建。

导入检查当前配置时也识别[内置定义](declarations.md#builtin)的声明，并报告相关逻辑位置。导入目的地始终是指定的工作区 Ruby 文件及其配套资源。可以新建与内置定义同名的本地入口。

### 整目录导入和更新

<!-- #region directory-import-example -->

```bash
dotm import '~/.config/nvim' features/editor.rb --user alice \
  --exclude .git --exclude '*.swp' --exclude lua/local.lua
```

<!-- #endregion directory-import-example -->

默认配套目录为 `features/editor/nvim/`。使用 `--as` 可指定配套名。将 Ruby 声明和配套树一起提交到 Git。空叶目录（包括整棵空树）自动加入零字节 `.keep`。构建保留目录并跳过占位文件。

每个 `--exclude <模式>` 跳过匹配的条目。模式相对于本次导入的目录，语法与 [`directory exclude:`](declarations.md#directory-excludes) 相同。给通配符加引号，由 dotm 匹配。命中目录时跳过整棵子树，并在输出列出跳过的入口。此选项只用于目录导入，文件、链接和 `--secret` 导入使用时返回用法错误。

首次导入把规则写入生成的 `exclude:`。再次导入会复用已声明的规则，并把新模式按传入顺序追加，只追加尚未出现的模式。导入树内的子目录时，追加项只作用于该子目录。例如，用 `--exclude '*.tmp'` 导入 `nvim/lua` 时，在 `nvim` 声明中追加 `lua/**/*.tmp`。直接导入被排除的子项时报告跳过。若已有 `exclude:` 由 Ruby 动态计算，导入需要唯一的求值结果。追加规则时须先在 Ruby 中修改动态表达式，dotm 报告声明文件和行号。

已有配套副本留在仓库中，规则命中后停止同步和递归打包。独立 `file`、`directory` 与 `symlink` 声明继续生效，包括先前导入时生成的权限声明。删除最后一条声明后，目标机按[撤回规则](target.md#withdrawal)处置受管文件。

来源根目录权限偏离 `0755` 时，导入在递归声明上填写 `mode:`。子目录和普通文件权限偏离[递归部署默认值](declarations.md#递归部署目录)时，按相对路径追加只含 `mode:` 的 `directory` 或 `file` 声明。例如私有文件的 `0600`、脚本的 `0751` 和目录的 `0700` 在 Git 克隆后均能复现。

重复导入时，更新内容、收录新增项并逐项报告仍留在仓库中的来源缺项。已有显式权限优先，来源不同时显示两边的权限。静态独立源沿用原配套文件，模板、生成文件和敏感配置跳过。遇到独立声明与递归副本冲突时，列出路径和声明来源，在写入前停止。配套树、占位文件及 Ruby 声明在同一个工作区导入锁内发布，写入失败时回滚。

主动撤回某个受管文件或链接时，从配套树移除对应项，并移除该路径专用的 Ruby 声明。下一次部署按[撤回规则](target.md#withdrawal)处理。

### 迁移旧目录元数据

升级后，显式 `metadata:` 或配套目录旁的同名 `.dotm-tree.json` 会阻止构建和导入，并提示迁移。先从旧 JSON 读取权限和空目录，再调整 Ruby 声明及配套树。

1. 把 `directories` 里的空路径权限写为递归声明的 `mode:`，其他非默认目录权限写为独立的 `directory`。给空叶目录加入零字节 `.keep`。
2. 把 `files` 中偏离默认值的权限写为独立的 `file`。JSON 的模式以十进制保存，例如 `448` 写为 `0o700`，`384` 写为 `0o600`。
3. 对照 `excluded` 检查模板、敏感内容和独立静态源的声明。若配套树中存在会重复部署的副本，先移出配套树。符号链接通过配套树中的链接保存。
4. 移除声明中的 `metadata:` 和对应的旧文件。执行 `dotm plan` 核对受管路径和权限，随后提交 Ruby 与配套树。

## 整份敏感文件

```bash
dotm import /srv/home/alice/.config/client.key hosts/lab/auth.rb --sudo --user alice --secret client.key
```

`--secret <条目名>` 导入单个普通文件，与 `--as` 互斥。目标须属于可从路径确定的主机，即主机入口或 `hosts/<名称>/` 内的 Ruby 文件。显式 `--user` 决定敏感项的用户归属和家目录归约；省略时，本机当前账号家目录下归属该账号，其余路径归属主机。

本机读取进程使用目标主机配置的 age 公钥直接加密文件。工作区在该主机的 `secrets/` 下保存 `.age` 和对应的授权元数据，并在指定 Ruby 文件写入 `content: secret(...)` 声明，保留源权限。

重复导入同一声明和条目时更新密文与元数据，并保留声明。已有手写的整份 `secret(...)` 声明可同名更新。若该名称已有密文或授权记录，导入须匹配指定 Ruby 文件中已有的声明，以免覆盖其他拆分文件使用的条目。若条目已服务于其他文件或含片段的模板，或者目标已有不同的声明，则报告冲突来源。
