# age 敏感配置与密钥

<a id="secrets"></a>

单个敏感值与整份敏感文件均使用 age 加密。每项独立保存为 `.age` 文件。`backup.token` 的默认查找如下。

| 引用场景 | 仓库中的密文 |
|---|---|
| 主机级 `secret("backup.token")` | `hosts/<host>/secrets/host/backup.token.age` |
| 用户 Alice 的 `secret("backup.token")` | `hosts/<host>/secrets/users/alice/backup.token.age` |
| 用户配置内显式使用 `secret("backup.token", scope: :system)` | `hosts/<host>/secrets/host/backup.token.age` |

有目标用户时默认查找该用户的值，缺失即在构建时报错，列出主机、目标用户和引用位置。`scope:` 统一接受 `:system` 与 `:user`，省略时随当前上下文推断；只有显式 `scope: :system`（或在无目标用户上下文中）才读取主机共享凭据。敏感项的归属和接收方选择独立：即使 Alice 采用主机公钥，她引用的仍是自己的敏感项。

| 密钥用途 | 省略路径时的约定 |
|---|---|
| 主机公钥 | `hosts/<host>/keys/host.pub` |
| 用户独立公钥 | `hosts/<host>/keys/users/<用户名>.pub` |
| 管理员公钥 | 仓库根目录的 `keys/admins/<管理员名>.pub` |
| 主机私钥 | `host_age_identity` 未设置时，使用 `/etc/dotm/age/keys.txt` |
| 用户私钥（目标端部署时） | 优先使用机器配置中该账号的路径。无映射时使用目标账号真实家目录下的 `~/.config/dotm/age/keys.txt`（避免受发起端或 sudo 进程的环境变量干扰） |
| 用户私钥（本机命令） | 优先使用个人配置和机器配置中该账号的路径，两者均未设置时使用 `$XDG_CONFIG_HOME/dotm/age/keys.txt`，未设置或为空时为 `~/.config/dotm/age/keys.txt` |

授权关系在所选主机入口中声明，公钥可以通过 `key:` 指定值或通过 `path:` 覆盖默认路径，私钥路径在解密端配置。显式声明的公钥缺失即报错。用户未指定独立公钥时使用主机公钥；指定后仅使用该用户的公钥，主机不会自动成为额外接收方。管理员公钥可以逐项显式加入。仅将公钥文件放入仓库不会产生授权。使用主机公钥时须有 `age_key` 声明。

```ruby
# hosts/lab/host.rb 中的授权示意
age_key
age_key user: "alice"
age_recipient "backup.token", user: "alice", admin: "ops"
```

`age_key` 省略 `user:` 时声明主机公钥，传入 `user:` 时声明用户独立公钥；可用 `key:` 传入公钥字符串，或用 `path:` 指定工作区内的相对路径。`age_recipient` 为单条敏感项额外添加管理员接收方，同样可用 `key:` 或 `path:` 覆盖默认公钥路径；省略 `user:` 时，授权针对主机条目。公钥文件仅含一个有效公钥，可含空行和以 `#` 开头的注释。新加密时同一集合内的公钥须与 age 接收方标签兼容，经典 X25519 公钥不能与原生后量子公钥混用。

<a id="recipients"></a>

## 敏感项写入与授权元数据

由于 age 的 X25519 密文头本身不暴露接收方公钥，dotm 在每台主机目录维护一份集中的授权元数据文件 `hosts/<host>/secrets/metadata.json`，按相对于 `secrets/` 的密文路径记录 `recipients` 和 `ciphertext_sha256`。前者为上次加密时使用的排序去重公钥列表，后者为已写入密文的 SHA-256。该文件纳入工作区指纹，提交到配置仓库。

提供三条敏感项管理命令，统一按主机当前声明解析出的授权公钥集合完成加密，并在密文原子写入成功后同步更新 `metadata.json`：

```bash
# 从标准输入或文件创建/覆盖敏感项（适合二进制文件或脚本导入）
dotm secret set --host lab --user alice backup.token < token.txt
dotm secret set --host lab --system db.password --from-file ./db.pass

# 在安全临时目录中调用默认编辑器新建或修改文本敏感项
dotm secret edit --host lab --user alice backup.token

# 授权变更后，使用能解开旧密文的私钥按当前公钥集合重新加密
dotm secret rekey --host lab --user alice backup.token
```

* `secret edit` 复用与 `key edit` 相同的编辑器选择（`$VISUAL`、`$EDITOR`、`vi`）和安全临时文件机制（`0600` 权限、退出即清理、不留 `.bak`、不写日志）。
* `secret edit` 和 `secret rekey` 默认尝试调用账号的本地用户私钥和可读的本机主机私钥，可用 `-i <路径>` 或 `--identity <路径>` 指定仍能解密旧密文的私钥文件。`--system` 与 `--user` 选择仓库中条目的归属。
* 构建阶段（`build`/`plan`/`apply`）对本次引用的每项密文比对 `metadata.json` 中记录的接收方集合与当前配置解析出的接收方集合。若缺少元数据记录、密文摘要不符或接收方集合发生变化，构建以退出码 4 报错并列出受影响条目及需执行的 `dotm secret rekey` 命令。`plan` 和 `apply` 绝不改写仓库中的密文或元数据。

用 `dotm import <本机路径> <目标.rb> --secret <条目>` 可将本机的整份敏感文件纳入配置。本机读取进程按目标主机配置的 age 公钥加密。目标须在可识别的主机入口或主机目录中，密文与授权元数据保存到该主机的 `secrets/`。见[整份敏感文件导入](import.md#整份敏感文件)。

解密与最终内容填入在目标端完成。主机级片段只尝试主机私钥。用户级片段先尝试目标账号的私钥，再尝试主机私钥，以覆盖采用主机公钥的用户条目。目标端仅从 `/etc/dotm/config.toml` 读取私钥路径设置。目标端读取私钥时逐级核对目录，拒绝符号链接。无法解密时在修改前报告。

`secret(..., format: :raw)` 是默认行为，保留全部解密字节，包括换行和非 UTF-8 数据。`format: :json_string` 在目标端解密后校验 UTF-8，移除末尾连续的 `\r` 和 `\n`，保留其余字符，再按 JSON 字符串规则转义并带双引号拼入文件。无效 UTF-8 会阻止写入，诊断只指出条目、归属与格式错误。预览和错误均隐藏敏感明文。此格式用于渲染，即使单独作为文件内容，`import --secret` 也不会把它视为可直接刷新的整份原始敏感文件声明。JSON 片段要求 [`secret_format` 能力](bundle.md#bundle)。`format: :toml_string` 使用相同的 UTF-8 检查和尾随 CR/LF 处理，按 TOML 1.0 基本字符串规则转义并带双引号拼入文件，要求 [`secret_format_toml_string` 能力](bundle.md#bundle)。`format: :url_userinfo` 同样检查 UTF-8 并处理尾随 CR/LF，拒绝空文本和剩余控制字符，然后保留 RFC 3986 非保留字符 `A-Z a-z 0-9 - . _ ~`，其余 UTF-8 字节写为大写 `%HH`。适用于 URL 的单个用户名或密码组件，要求 [`secret_format_url_userinfo` 能力](bundle.md#bundle)。`format: :nm_psk` 去除尾随 CR/LF，接受 8–63 字节的可打印 ASCII 口令或 64 字节十六进制密钥。它将空格编码为 `\s`，将反斜杠编码为 `\\`，直接填入 NetworkManager keyfile 的 `psk=` 值位置。该格式要求 [`secret_format_nm_psk` 能力](bundle.md#bundle)。以上渲染格式使用相同的脱敏与导入规则。

对整份敏感文件和引用了敏感值的模板，预览只展示目标路径、属性差异和内容是否变化。目标端在发布敏感文件前持久化敏感标记和备份用公钥。完成记录失败、后续改用普通声明时仍隐藏旧文件内容；如该文件未完成接管且确需原位备份，则继续加密。冲突可以指出声明来源，正文、敏感值和敏感明文摘要均不得进入预览、日志或 SQLite 记录。

首次迁移旧配置时，`backup: :hidden` 能在预览和应用结果中隐藏旧内容。若旧文件含凭据且 dotm 没有该文件的适用 age 授权，须先单独加密备份并迁移旧文件。此时 dotm 的普通备份保留原始字节和受限权限。[目标端备份规则](target.md#backups)

<a id="identity-paths"></a>

## 私钥选择

- 本机 `key init/edit/public` 优先使用显式 `-i`。省略时，按调用账号的 `age_identity`、机器配置的 `user_age_identities.<账号>`、原 XDG 用户私钥路径依次选择。账号名取有效 UID 对应的系统账号。未设置或清空 `XDG_CONFIG_HOME` 时，默认用户私钥位于该账号真实家目录。
- 本机 `key init/edit/public --system` 使用机器配置的 `host_age_identity`，缺省时使用 `/etc/dotm/age/keys.txt`。省略 `-i` 的 `decrypt` 及解密旧密文的 `secret edit/rekey` 按上述规则选出用户、主机私钥并依次尝试。某一身份的配置无法读取时，仍可使用另一身份已选定的路径。
- 目标端的用户私钥取机器配置的 `user_age_identities.<目标账号>`，未配置时取目标账号真实家目录下的 `.config/dotm/age/keys.txt`。目标端的主机私钥与本机 `--system` 使用同一设置。包可在不同目标机器上按各自的机器配置使用。
- 同一身份的路径在配置缺省时向下查找。已选路径缺失、不可读或不匹配时，仅在命令允许多种身份的情况下继续尝试另一身份。显式 `-i` 始终只用指定文件。

<a id="keys"></a>

## 本地密钥管理

`dotm key edit` 打开默认编辑器，让用户直接修改本地 age 私钥文件的内容。三个子命令采用相同的路径规则：无选项时只操作当前账号的用户私钥，`--system` 选择本机的主机私钥，`-i <路径>` 或 `--identity <路径>` 选择指定文件。`--system` 与 `-i` 互斥。命令使用调用账号的文件权限，可在没有配置仓库、Ruby 和状态库的机器上运行。

```bash
dotm key init                          # 生成当前用户的密钥，输出公钥
dotm key edit                          # 用默认编辑器修改当前用户的私钥文件
dotm key edit --system                 # 编辑本机的主机私钥，需要相应文件权限
VISUAL=nvim dotm key edit -i ~/.config/dotm/age/ops.txt  # 编辑指定的管理员私钥
dotm key public                        # 导出当前用户的公钥，每行一个
```

* **生成。** `key init` 生成一对 age 密钥，按需创建密钥目录，以 `0600` 新建私钥文件，并将公钥写到标准输出。目标路径已存在时返回非零，保留原文件。
* **编辑。** 依次选用非空的 `$VISUAL`、`$EDITOR`，均未设置时使用 `vi`。支持带参数的编辑器命令，如 `VISUAL='code --wait'`。dotm 在密钥文件所在目录建立仅调用者可访问的临时目录，将当前内容写入权限为 `0600` 的编辑副本，然后启动编辑器并等待退出。密钥文件尚不存在时用空白副本打开，可直接粘贴已有私钥。
* **保存。** 编辑器正常退出后，dotm 校验每个有效条目，并要求至少有一把可用私钥。文件可以包含多把私钥、空行和注释。有效内容发生变化时才原子写回，保留已有文件的属主和属组，并限制访问权限。编辑器异常退出、内容无效或原文件在编辑期间被其他进程修改时返回非零，保留磁盘上的文件。退出时清理编辑副本，dotm 不为私钥创建 `.bak` 备份，也不把私钥写入日志。
* **导出与换钥。** `key public` 从选定的私钥文件派生公钥，每行输出一个接收方。需要换钥时，先保留旧私钥，将新公钥配置给相应的敏感项，再显式运行 `dotm secret rekey`。用新私钥验证解密成功后，再决定何时移除旧私钥；仍需恢复的历史加密备份可能继续使用旧密钥。

<a id="decrypt"></a>

## 独立文件解密命令

`dotm decrypt <输入文件> [-i <私钥文件>] [-o <输出文件>]` 是顶层本地子命令。它直接按 age 文件格式读取输入，包括仓库里的 `.age` 文件和原位备份的 `.bak`、`.bak.1` 等密文。即使目标机只有 dotm、密文与相应私钥，也可以执行。该命令独立于 Ruby、配置仓库、host 绑定及 SQLite，多次运行不会建立受管记录。

```bash
# 用当前账号的默认私钥解密，明文输出到标准输出
dotm decrypt backup.token.age

# 用指定私钥将加密备份恢复成一个新文件
dotm decrypt client.conf.bak.1 -i ~/.config/dotm/age/keys.txt -o client.conf.restored
```

* **选取私钥。** 省略 `-i` 时，按顺序尝试当前账号的默认用户私钥和当前账号可读的主机私钥，使用本节约定的本地路径。显式指定 `-i` 或 `--identity` 后只用给定私钥文件；缺失、不可读或没有匹配身份时返回非零。管理员可以使用加密该条目时已被列为接收方的管理员私钥。
* **明文输出。** 默认将原始字节写到标准输出，包括二进制内容和原有换行；诊断写标准错误。使用 `-o` 或 `--output` 时，在目标目录中以仅当前用户可读写的权限暂存，完整解密成功后才创建指定的输出文件。输出路径已存在时报告错误并保留它。输入密文始终保留，明文不进入日志或状态库。
* **失败处理。** 普通明文备份、损坏或截断的密文、不能解密的私钥以及输出写入失败均返回非零；使用 `-o` 时失败不会留下部分解密的输出文件。输出到管道的调用方应检查退出状态。
