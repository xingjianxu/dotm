# 敏感配置与密钥管理

dotm 使用 [age](https://age-encryption.org/) 加密单个敏感值（如 API Token、数据库密码）或整份私密配置文件。你可以放心地把配置仓库托管到 Git，而不用担心明文泄露。

## 工作原理

先理解几个核心原则，后面的命令就非常直观了：

1. **仓库里只有公钥和密文**：每条敏感配置单独保存为一个 `.age` 文件，配套一份 `hosts/<主机>/secrets/metadata.json` 记录每份密文上次加密时用的公钥集合与密文校验和。
2. **私钥留在需要解密的机器上**：管理机加密只需要公钥；部署时，由**目标主机**读取本地私钥现场解密并写入最终文件。
3. **预览绝不泄露明文**：运行 `dotm plan` 时，对敏感文件只显示路径、权限差异以及“内容是否有变化”，明文不会进入终端输出、日志或 SQLite 状态库。
4. **授权变更自动提醒**：如果你增删了公钥接收方，构建阶段会比对 `metadata.json` 并提示哪些条目需要运行 `dotm secret rekey` 重新加密（退出码 `4`）。

### 三种密钥角色

dotm 支持三种互补的密钥，按你的安全需求选用即可：

| 密钥角色 | 在主机入口怎么声明 | 仓库里的默认公钥路径 | 适合什么场景 |
| --- | --- | --- | --- |
| **主机密钥** | `age_key` | `hosts/<主机>/keys/host.pub` | 系统级敏感配置，或不想给每个用户单独管理私钥时的默认方案。 |
| **用户独立密钥** | `age_key user: "alice"` | `hosts/<主机>/keys/users/alice.pub` | 希望某个用户的敏感配置**只有她自己的私钥能解开**（声明后主机私钥不再自动成为接收方）。 |
| **管理员接收方** | `age_recipient ...` | `keys/admins/<管理员>.pub` | 给特定条目额外加一把管理员公钥，方便管理员在自己电脑上随时 `edit`、`rekey` 或解密备份。 |

### 密文在仓库中的位置

| 敏感项归属 | 引用方式 | 仓库中的密文路径 |
| --- | --- | --- |
| 主机级条目 | 无目标用户时的 `secret("demo.token")`，或在用户上下文中显式写 `secret("demo.token", scope: :system)` | `hosts/<主机>/secrets/host/demo.token.age` |
| 用户级条目 | 目标用户为 `alice` 时的 `secret("demo.token")` | `hosts/<主机>/secrets/users/alice/demo.token.age` |

> [!NOTE]
> **条目的归属**和**加密用的公钥**是两件独立的事：即使 `alice` 没有单独声明 `age_key user: "alice"`，她的 `secret("demo.token")` 依然存放在 `secrets/users/alice/demo.token.age`，只是借用主机公钥来加密。

---

## 快速上手：管理第一份敏感配置

下面以远程主机 `lab`（SSH 别名 `lab`，已有用户 `alice`）为例，走一遍完整的 4 步流程。如果是本机自管，把 `ssh -n lab 'sudo -n /usr/bin/dotm ...'` 换成直接在本机运行 `sudo dotm ...` 即可。

### 第 1 步：生成主机私钥，并把公钥放进仓库

在目标机初始化主机私钥（如果已有私钥，直接执行第二条导出公钥即可）：

```bash
# 在目标机生成主机私钥（默认路径 /etc/dotm/age/keys.txt）
ssh -n lab 'sudo -n /usr/bin/dotm key init --system'

# 在管理机仓库中保存该主机的公钥
mkdir -p hosts/lab/keys
ssh -n lab 'sudo -n /usr/bin/dotm key public --system' > hosts/lab/keys/host.pub
```

### 第 2 步：在主机配置中声明公钥并引用敏感项

在 `hosts/lab.rb`（或 `hosts/lab/host.rb`）中加入：

```ruby
default_user "alice"

# 声明启用 hosts/lab/keys/host.pub
age_key

# 引用主机级敏感条目 demo.token，写入 alice 家目录
file "~/dotm-demo.secret",
     content: secret("demo.token", scope: :system),
     mode: 0o600
```

### 第 3 步：写入并加密敏感值

在管理机运行 `dotm secret set`（支持标准输入，或用 `--from-file <路径>` 读取本地文件）：

```bash
printf '%s\n' 'example-value' | dotm secret set --host lab --system demo.token
```

如果你想直接用编辑器编写文本型敏感配置，也可以用 `dotm secret edit`：

```bash
dotm secret edit --host lab --system demo.token
```

此时仓库会自动生成 `hosts/lab/secrets/host/demo.token.age` 和 `hosts/lab/secrets/metadata.json`。

### 第 4 步：预览并部署

```bash
dotm plan --host lab --sudo
dotm apply --host lab --sudo
```

应用完成后，在 `lab` 上以 `alice` 登录查看 `~/dotm-demo.secret`，内容应为 `example-value`，权限为 `0600`。

> [!TIP]
> 如果管理机上已经有一份要给 `lab` 使用的私密配置，可以直接加密导入。
> ```bash
> dotm import /etc/example/private.conf hosts/lab.rb --sudo --secret app.credentials
> ```
> 详见 [导入整份敏感文件](./import.md#导入整份敏感文件)。

---

## 进阶用法：用户密钥、管理员授权与模板拼接

### 1. 为用户分配独立密钥和管理员接收方

在主机入口中声明（这两个授权方法只能写在主机入口里）：

```ruby
# hosts/lab.rb
age_key                                                       # hosts/lab/keys/host.pub
age_key user: "alice"                                         # hosts/lab/keys/users/alice.pub
age_recipient "backup.token", user: "alice", admin: "ops"     # keys/admins/ops.pub
```

说明：
- 可以用 `key:` 直接传公钥字符串，或用 `path:` 指定仓库内的自定义公钥路径（例如 `age_key path: "keys/lab.pub"`、`age_key user: "alice", key: "age1..."`）；`age_recipient` 同样可用 `key:` 或 `path:` 覆盖默认管理员公钥路径，省略 `user:` 表示给主机级条目授权。
- 创建用户级敏感项时，把 `--system` 换成 `--user <账号>`：
  ```bash
  dotm secret set --host lab --user alice backup.token < token.txt
  ```
- 同一份密文的接收方集合中，经典 X25519 公钥不能与原生后量子公钥混用。

### 2. 在 ERB 模板和普通 Ruby 中嵌入敏感值

`secret(...)` 在管理机构建时返回的是一个**不透明占位对象**，真正的明文要到目标机才会被填入。部署 Git HTTPS token 可用 [`dev/git` 的凭据声明](./builtin/modules/dev/git.md#按站点部署-https-凭据)，模块会在目标端完成 URL 编码。因此请遵守以下规则：

```ruby
# 正确：整份敏感文件
file "~/.config/app/credentials", content: secret("app.credentials"), mode: 0o600

# 正确：用 concat(...) 把普通文本和敏感值拼在一起
file "~/.config/app/token.env",
     content: concat("TOKEN=", secret("backup.token"), "\n"),
     mode: 0o600

# 正确：在 ERB 模板中直接用 <%= ... %> 输出
# config.erb 内容：
#   endpoint = <%= params[:endpoint] %>
#   token = <%= secret("backup.token") %>
#   shared = <%= secret("shared.token", scope: :system) %>
```

在 TOML 或 JSON 的值位置使用 `format: :toml_string` 或 `format: :json_string`。目标端会转义解密结果并加上双引号，占位符直接放在值的位置。 [敏感占位符语法](./ruby-api.md#json-string-secret)

NetworkManager 的 Wi-Fi 口令通过 `psk_secret:` 引用主机级敏感项。模块在目标端校验并转义口令，再写入权限为 `0600` 的连接文件。[录入 Wi-Fi 密钥](./builtin/modules/network/networkmanager.md#wifi-secret)

> [!WARNING]
> **不要**对 `secret(...)` 使用 Ruby 字符串插值（`"token=#{secret('x')}"`）或调用 `.strip`、`+` 等字符串方法——构建阶段会立即报错拦截，避免敏感占位符被破坏。

---

## 日常管理：编辑、密钥轮换与解密备份

### 本地密钥管理（`dotm key`）

这组命令不需要配置仓库和 Ruby，在任何装有 `dotm` 的机器上都能单独运行：

```bash
dotm key init                          # 生成当前用户的私钥并打印公钥（文件已存在时不会覆盖）
dotm key edit                          # 在 0600 临时文件中用默认编辑器修改当前用户的私钥
dotm key public                        # 从私钥导出公钥（每行一个）

# 加上 --system 操作本机主机私钥；或用 -i 指定任意私钥文件（两者互斥）
sudo dotm key edit --system
VISUAL=nvim dotm key edit -i ~/.config/dotm/age/ops.txt
```

编辑器按 `$VISUAL` → `$EDITOR` → `vi` 顺序选择（支持带参数，如 `VISUAL='code --wait'`）。退出时会校验私钥格式，不会留下 `.bak` 文件或日志。

### 轮换密钥或增删接收方（`dotm secret rekey`）

当你更换了主机/用户公钥，或者新增/移除了管理员接收方后，需要用**仍能解开旧密文的私钥**重新加密：

1. **先保留旧私钥**，不要立刻删除。
2. 更新仓库里的公钥文件和主机入口的授权声明。
3. 在持有旧私钥（或旧管理员私钥）的机器上执行：
   ```bash
   # 重新加密主机级条目（用户级条目把 --system 换成 --user <账号>）
   dotm secret rekey --host lab --system demo.token -i /path/to/old-or-admin.key
   ```
4. 部署并用新私钥验证目标机可以正常解密后，再决定是否清理旧私钥（注意：如果磁盘上还有历史加密 `.bak` 备份需要恢复，可能仍需保留旧私钥）。

### 解密 `.age` 文件或加密的 `.bak` 备份（`dotm decrypt`）

当 dotm 首次覆盖一台机器上已有的敏感文件时，会自动在原目录生成加密备份（如 `dotm-demo.secret.bak`）。用 `backup: :hidden` 可以让备份名称以点开头，并隐藏预览和应用结果中的旧文件内容。若旧文件含凭据且 dotm 没有该文件的适用 age 授权，请先单独加密备份并迁移旧文件。dotm 会以受限权限原样保存未加密的普通备份。[原位备份规则](./how-it-works.md#file-backups)

你可以在任意持有对应私钥的机器上用 `dotm decrypt` 解密，无需仓库或 Ruby。

```bash
# 默认将原始明文输出到标准输出
dotm decrypt backup.token.age

# 用指定私钥把加密备份恢复成新文件（若目标文件已存在会报错，不会覆盖）
dotm decrypt dotm-demo.secret.bak -i /path/to/identity.txt -o dotm-demo.recovered
```

---

## 自定义私钥存放路径

如果你在机器上已经有一把现成的 age 私钥，不想把它移到 dotm 的默认目录，可以通过 `dotm config set` 指定绝对文件路径：

```bash
# 目标机管理员设置：主机部署私钥 & 某用户的部署私钥（写入 /etc/dotm/config.toml）
sudo dotm config set host_age_identity /etc/age/host.key
sudo dotm config set user_age_identities.alice /srv/home/alice/.keys/deploy.key

# 普通用户设置：自己在本机运行 dotm 命令时优先使用的私钥（写入 ~/.config/dotm/config.toml）
dotm config set age_identity "$HOME/.keys/interactive.key"
```

如果配置的路径不再需要，用 `dotm config unset <键>` 清除即可恢复默认查找路径（例如 `sudo dotm config unset user_age_identities.alice`）。

### 各命令如何查找私钥？

| 使用场景 | 查找顺序（找到配置即采用） |
| --- | --- |
| **本机 `key init / edit / public`** | 1. 显式 `-i` → 2. 个人配置 `age_identity` → 3. 机器配置 `user_age_identities.<当前用户>` → 4. `$XDG_CONFIG_HOME/dotm/age/keys.txt`（默认 `~/.config/dotm/age/keys.txt`） |
| **本机 `key ... --system`** | 1. 机器配置 `host_age_identity` → 2. `/etc/dotm/age/keys.txt` |
| **本机 `decrypt` 与 `secret edit / rekey`** | 显式 `-i` 时**只用**传入文件；省略 `-i` 时，按上述规则依次尝试当前用户私钥和可读的主机私钥。 |
| **目标端 `plan` / `apply` 部署** | 只读取目标机的 `/etc/dotm/config.toml`：<br>• **主机项**：`host_age_identity` → `/etc/dotm/age/keys.txt`<br>• **用户项**：先试 `user_age_identities.<目标用户>`（默认目标用户真实家目录的 `~/.config/dotm/age/keys.txt`），解不开时再试主机私钥（兼容使用主机公钥加密的用户项）。 |

---

更详尽的密钥与授权规范见 [age 敏感配置规范](https://github.com/xingjianxu/dotm/blob/master/docs/spec/secrets.md)。
