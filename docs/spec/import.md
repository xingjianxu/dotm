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
| 整个目录 | 按目录层级写入配套文件和声明。目录符号链接只作为链接导入。生成内容逐项跳过，结果列出跳过项。 |

配套文件默认沿用来源文件名或目录名。目标名称已被其他文件占用时，dotm 报告冲突路径并停止。可用 `--as <相对路径>` 选定另一个配套名称。导入声明使用普通、可编辑的 Ruby。主机和 feature 的入口发现只查找标准入口；`imports.rb` 按普通 Ruby 文件处理，需要显式执行才参与构建。

## 整份敏感文件

```bash
dotm import lab:/srv/home/alice/.config/client.key hosts/lab/auth.rb --sudo --user alice --secret client.key
```

`--secret <条目名>` 导入单个普通文件，与 `--as` 互斥。目标须属于可从路径确定的主机，即主机入口或 `hosts/<名称>/` 内的 Ruby 文件。显式 `--user` 决定敏感项的用户归属和家目录归约；省略时，本机当前账号家目录下归属该账号，其余路径归属主机。

读取文件的进程使用由目标主机配置确定的 age 公钥直接加密，SSH 传回密文。工作区在该主机的 `secrets/` 下保存 `.age` 和对应的授权元数据，并在指定 Ruby 文件写入 `content: secret(...)` 声明，保留源权限。

重复导入同一声明和条目时更新密文与元数据，并保留声明。已有手写的整份 `secret(...)` 声明可同名更新。若该名称已有密文或授权记录，导入须匹配指定 Ruby 文件中已有的声明，以免覆盖其他拆分文件使用的条目。若条目已服务于其他文件或含片段的模板，或者目标已有不同的声明，则报告冲突来源。
