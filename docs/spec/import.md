# 导入现有配置

<a id="import"></a>

`dotm import <来源> <目标.rb>` 将文件、目录或符号链接纳入配置。导入修改发起端工作区，随后可用 `plan` 预览部署。来源可以是本机路径，也可以是通过 SSH 访问的 `别名:路径`。目标是工作区内的 Ruby 声明文件，相对路径从命令的当前目录解析，也可使用工作区内的绝对路径。

```bash
dotm import ~/.config/nvim/init.lua features/editor/feature.rb --user alice
dotm import lab:/etc/nginx/nginx.conf hosts/lab.rb --sudo
dotm import lab:/etc/app/config common/app.rb --as etc-app-config
```

- 标准主机入口 `hosts/<名称>.rb` 和 `hosts/<名称>/host.rb` 将配套文件放在 `hosts/<名称>/`。标准 feature 入口 `features/<名称>.rb` 和 `features/<名称>/feature.rb` 将配套文件放在 `features/<名称>/`。
- 自定义 Ruby 文件可以放在工作区内，配套源文件以声明文件所在目录为基准。目标文件可新建，也可写入尚未引用的文件。用户负责从实际入口显式执行拆分文件；同一文件可由多个 feature 复用。编写方式见 [Ruby 声明、模板与资源合并](declarations.md#split-files)。
- `--user <账号>` 在来源机查找账号的实际家目录，并将其中的路径归约为 `~/...`。省略时，本机发起账号家目录内的文件按当前账号归约，其余路径按绝对路径导入。主机入口的用户路径记录相应用户，feature 的用户路径沿用启用它的目标用户。可用引号保留远程家目录写法，例如 `'lab:~/.config/app.conf'`。
- `--sudo` 提高来源读取进程的权限。远程读取通过 `/usr/bin/dotm __import-read`，显式提权时通过 `sudo -n -- /usr/bin/dotm __import-read`。工作区求值和写入仍用发起账号。

| 来源或已有声明 | 导入行为 |
|---|---|
| 首次导入普通文件 | 将配套文件写入对应资源目录，并向指定 Ruby 文件追加普通 DSL 声明。保留部署权限，包括执行位；仓库中的配套文件至少允许发起账号读取。 |
| 已有唯一且可确定的静态 `source:` 声明 | 只更新该声明引用的源文件，保留 Ruby 声明内容和位置。 |
| ERB 或其他 Ruby `content:` 生成的内容 | 跳过写回，报告原声明或模板的位置。普通导入也跳过敏感内容。 |
| 条件、动态路径或多个可能的已有声明 | 无法确定匹配时停止，报告 Ruby 文件和行号。确认或调整声明后可重试。 |
| 符号链接 | 声明链接本身，保留原始目标字符串，包括相对链接。 |
| 整个目录 | 生成一条带 `source:` 和 `metadata:` 的 `directory` 声明。保存配套目录中的文件和符号链接，在同级元数据中记录部署权限和空目录。 |

配套文件默认沿用来源文件名或目录名。目标名称已被其他文件占用时，dotm 报告冲突路径并停止。可用 `--as <相对路径>` 选定另一个配套名称。导入声明使用普通、可编辑的 Ruby。主机和 feature 的入口发现只查找标准入口；`imports.rb` 按普通 Ruby 文件处理，需要显式执行才参与构建。

### 整目录导入和更新

```bash
dotm import ~/.config/nvim features/editor.rb --user alice
```

默认配套目录为 `features/editor/nvim/`，元数据为 `features/editor/nvim.dotm-tree.json`。使用 `--as` 可指定配套名。将两者和 Ruby 声明一起提交到 Git。若源树只包含空目录，Git 只需保存声明和元数据。

版本 1 的 JSON 将相对路径映射到部署模式。下面的 `448` 和 `384` 分别是八进制 `0700`、`0600` 的十进制表示。

```json
{
  "version": 1,
  "directories": { "": 448, "empty": 448 },
  "files": { "settings": 384 },
  "links": ["current"],
  "excluded": ["generated.conf"]
}
```

空路径表示根。`directories` 能在构建时补回 Git 未保存的目录，主动撤回一个这样的目录时，应同时移除源目录和相应目录记录。`links` 记录上次导入的链接路径，原始链接目标保存在配套树中。`excluded` 按精确路径生效，排除目录自身时，其子项仍可单独受管。

重复导入时，更新已有项并收录新增项。上次导入过、但本次来源已缺失的路径在工作区保留并逐项提示。主动从配套树移除受管文件或链接后，下一次部署按既有规则提出撤回。已有手写目录声明负责目录自身，其余子项可以递归导入。导入目标中的已有静态文件声明沿用自己的配套源。模板、生成文件和敏感配置保留原声明并排除对应路径。遇到路径冲突或无法确定生效声明时报告位置。配套树、元数据及 Ruby 的发布在同一个工作区导入锁内完成，写入失败时回滚本轮修改。

## 整份敏感文件

```bash
dotm import lab:/srv/home/alice/.config/client.key hosts/lab/auth.rb --sudo --user alice --secret client.key
```

`--secret <条目名>` 导入单个普通文件，与 `--as` 互斥。目标须属于可从路径确定的主机，即主机入口或 `hosts/<名称>/` 内的 Ruby 文件。显式 `--user` 决定敏感项的用户归属和家目录归约；省略时，本机当前账号家目录下归属该账号，其余路径归属主机。

读取文件的进程使用由目标主机配置确定的 age 公钥直接加密，SSH 传回密文。工作区在该主机的 `secrets/` 下保存 `.age` 和对应的授权元数据，并在指定 Ruby 文件写入 `content: secret(...)` 声明，保留源权限。

重复导入同一声明和条目时更新密文与元数据，并保留声明。已有手写的整份 `secret(...)` 声明可同名更新。若该名称已有密文或授权记录，导入须匹配指定 Ruby 文件中已有的声明，以免覆盖其他拆分文件使用的条目。若条目已服务于其他文件或含片段的模板，或者目标已有不同的声明，则报告冲突来源。
