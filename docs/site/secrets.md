# 敏感配置与密钥管理

dotm 为每个配置仓库使用一对 age 密钥。仓库里保存公钥 `keys/dotm.pub` 和逐项加密的 `.age` 文件。发起端和目标端默认从 `/etc/dotm/.current/age.txt` 读取原生私钥，该文件归 `root:root` 所有，权限为 `0600`。当本机启用了 `dotm.socket` 且当前账号属于 `dotm` 组时，`dotm secret decrypt`、`dotm secret edit`、`dotm secret key export`、`dotm installer script`、`dotm installer image build` 以及本机/远程 `plan`/`apply`/`sync diff`/`sync pull` 会自动通过 `/run/dotm/dotm.sock` 在特权服务内存中完成解密或口令封装，无需 `sudo` 且不暴露私钥文件。发起端也可以用 `--identity` 显式指定其他私钥文件。 [age 加密工具](https://age-encryption.org/)

> [!IMPORTANT]
> 持有该仓库私钥的机器可以解密它能取得的该公钥下的所有密文。把私钥和加密导出保存在配置仓库之外，按需要分发给受信任的目标机。

## 录入并部署一份敏感配置

在配置仓库里生成密钥并写入条目。以下示例用普通账号运行，私钥写入仓库外的个人目录，权限为 `0600`。

```bash
mkdir -p -m 0700 "$HOME/.config/dotm-keys"
dotm secret key init -i "$HOME/.config/dotm-keys/lab.key"
dotm secret edit hosts/demo.token.age -i "$HOME/.config/dotm-keys/lab.key"
dotm secret key public
```

`secret edit` 使用 `$EDITOR` 指定的编辑器，未设置或为空时使用 `vi`。新条目从空白文件开始。再次编辑已有密文时，会打开解密后的内容。保存并成功退出后，dotm 将变动加密写回。无变化时保留原密文，直接退出空白编辑也不会创建新文件。

也可以用 `dotm secret encrypt hosts/demo.token.age` 从标准输入录入原始字节，或加上 `--from-file /path/to/token.txt` 读取文件。要录入整份文件并同时写下 Ruby 声明，使用 [加密导入](./import.md#导入整份敏感文件)。

下面是一份完整的 DSL 2 主机入口 `hosts/lab.rb`。`dsl 2` 只在主机入口的第一条有效语句写一次。已有 DSL 2 入口时，在所需账号的作用域中加入文件声明。

```ruby
dsl 2
default_user "alice"

file "~/dotm-demo.secret",
     content: secret("demo.token.age"),
     mode: 0o600
```

DSL 2 中的 `default_user` 不授予免密 sudo。无版本标记的主机默认向最终的非 `root` 默认账号授予免密 sudo。修改已有入口时沿用当前版本，迁移前单独核对管理员授权。 [顶层 DSL 与迁移](./top-level-dsl.md#migration)

`dotm secret edit` 和 `dotm secret encrypt` 接受仓库内外的本机 `.age` 路径。上述命令从仓库根目录执行。从 `hosts/` 目录运行时，可以写成 `dotm secret edit demo.token.age`。使用 `-C` 或 `DOTM_WORKSPACE` 选择工作区公钥时，相对路径仍以当前目录为基准。换钥只更新仓库内的密文。

Ruby 示例中的 `secret("demo.token.age")` 从 `hosts/lab.rb` 所在目录读取 `hosts/demo.token.age`。也可以写 `secret("@/hosts/demo.token.age")` 从工作区根目录定位。示例将解密后的文件部署到 `alice` 的家目录。

导出私钥时，在终端设置导出口令。通过受保护的通道把加密副本交给目标机管理员。

```bash
dotm secret key export /安全位置/lab-identity.age --identity "$HOME/.config/dotm-keys/lab.key"
```

按组织的私钥部署流程解锁这份副本，在目标机用 `root:root`、`0600` 安装到 `/etc/dotm/.current/age.txt`。例如可用 age 的 `age --decrypt <加密副本>` 解锁，明文只写入权限受限的临时文件和目标私钥文件。部署完成后运行：

```bash
dotm plan --host lab
dotm apply --host lab
```

`plan` 报告路径、属性和内容是否变化。目标端解密成功后，`apply` 将原始字节写入 `alice` 的文件。预览、日志和应用状态隐藏敏感内容。只有普通资源的部署无需读私钥。

## 在模块和 feature 中引用密文 {#secret-paths}

在主机的声明中向内置模块传入 `"./token.age"`，可引用放在该声明文件旁边的密文。工作区自定义单元也按同一规则处理参数。例如，把 `"./token.age"` 从 `hosts/lab/host.rb` 传入 feature，再原样转发给模块中的 `secret(params[:path])`，读取的是 `hosts/lab/token.age`。可用 `@/secrets/token.age` 显式引用工作区的共享密文。[PPPoE 两个相邻密文的示例](./builtin/modules/network/pppoe.md#录入口令和账号) · [Ruby API 路径说明](./ruby-api.md#敏感配置与密钥授权)

相对路径可以包含 `..`，解析结果须留在工作区内。应使用实际的文件和目录，密文路径经过符号链接时构建会报错。

## 在模板中使用敏感项

```ruby
file "~/.config/app/token.env",
     content: concat("TOKEN=", secret("@/hosts/demo.token.age"), "\n"),
     mode: 0o600
```

ERB 模板可用 `<%= secret("token.age") %>` 读取模板同目录的密文，也支持 `@/`。把路径通过 `template("config.erb", token_path: "./token.age")` 传入模板时，用 `<%= secret(token_path) %>` 读取首次传入路径的声明文件旁边的密文。在 JSON 或 TOML 的值位置使用 `format: :json_string` 或 `format: :toml_string`，目标端会转义并加双引号。Ruby 字符串插值和对占位对象调用 `.strip`、`+` 等字符串方法会触发构建错误。[敏感占位符语法](./ruby-api.md#json-string-secret)

## 迁移相对于接收模块的旧路径 {#migrate-module-secret-paths}

旧版可能会从接收路径的自定义模块目录读取密文。例如，`hosts/lab/host.rb` 将 `path: "./token.age"` 传给 `modules/backup/module.rb`，后者调用 `secret(params[:path])`。升级后该写法读取 `hosts/lab/token.age`。如果密文应继续保存在 `modules/backup/token.age`，在主机入口显式指定原位置。

```ruby
# hosts/lab/host.rb
use_module "@/backup", path: "@/modules/backup/token.age"
```

迁移后用 `dotm check -H lab --build` 验证声明及密文引用。

## 升级按名称引用的工作区

旧写法 `secret("demo.token")` 对应原有文件 `secrets/demo.token.age`。文件可以保留原位，将引用和内置模块参数改为 `@/secrets/demo.token.age`。升级发起端及需要读取新包的目标端后，可以删除旧的 `secrets/metadata.json`。

## 迁移旧版私钥

旧版本保存在用户数据目录里的加密私钥可作为显式来源使用。如果它是手头唯一的副本，运行 `secret key import`，用原口令解锁并写出原生私钥。已有仓库公钥时，导入会核对两者是否配对。

```bash
mkdir -p -m 0700 "$HOME/.config/dotm-keys"
dotm secret key import "${XDG_DATA_HOME:-$HOME/.local/share}/dotm/identity.age" \
  --identity "$HOME/.config/dotm-keys/lab.key"
```

可把导入结果用于 `installer script --identity`、`secret edit --identity` 等操作。管理员也可以把匹配的原生私钥部署到发起端的系统路径，启用默认读取方式。

如果旧版在换钥时已提交新公钥和密文，却在切换私钥前中断，导入 `identity.age` 会报公钥不匹配。进入原工作区并运行 `dotm secret key public` 确认当前公钥，然后在同一个用户数据目录中查找 `.identity-<工作区摘要>-<公钥摘要>.pending`。两个摘要分别取轮换时工作区规范绝对路径和 `dotm secret key public` 输出的公钥字符串的 SHA-256，计算时省略末尾换行。找到匹配的文件后，用下列命令导入。保留原文件，以便核验和恢复。

```text
dotm secret key import <与当前公钥匹配的旧暂存文件> --identity <新的私钥路径>
```

导入会用原口令解锁暂存文件，并核对私钥与当前公钥是否配对。

## 管理、换钥与恢复备份

先用 `dotm secret key rotate --dry-run` 校验旧私钥和现有密文，并核对将重新加密的路径。用 `dotm secret key rotate` 更新所选路径的私钥、仓库公钥及所有敏感项的密文。使用个人私钥路径时，传入同一个 `--identity`。完成后把新私钥重新部署到目标机，重新生成配套安装脚本，再回收旧副本。有需要恢复的旧备份时，在换钥前把旧私钥加密导出并单独保存。

如果当前版本的换钥在切换私钥前中断，在同一工作区执行 `dotm secret key export <新的受保护输出路径>`。轮换时若用了 `--identity`，导出时继续指定同一个私钥文件。该操作按已提交的公钥恢复对应私钥，再生成加密导出。目标机应用配置时从固定的 `/etc/dotm/.current/age.txt` 读取私钥。

首次覆盖已有敏感文件时，dotm 在同目录创建加密备份。可在目标机用当前私钥恢复（`dotm` 组账号启用 `dotm.socket` 时免 `sudo`；否则需使用 `sudo`），也可用备份对应的历史导出在离线环境中恢复。指定输出文件时，dotm 以调用方自身权限创建 `0600` 的新文件。

```bash
dotm secret decrypt /var/lib/dotm/originals/0/original-示例/payload -o /受保护位置/config.recovered
dotm secret decrypt config.bak -i /安全位置/old-identity.age -o config.recovered
```

[原件保存规则](./how-it-works.md#file-backups) · [age 敏感配置规范](https://github.com/xingjianxu/dotm/blob/master/docs/spec/secrets.md)
