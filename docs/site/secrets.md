# 敏感配置与密钥管理

dotm 为每个配置仓库使用一对 [age](https://age-encryption.org/) 密钥。仓库里保存 `keys/dotm.pub`、逐项加密的 `.age` 文件。管理机用口令保护私钥，默认保存在 `~/.local/share/dotm/identity.age`。每台需要部署敏感配置的目标机使用同一私钥，存放在 `/etc/dotm/age/keys.txt`，权限为 `root:root`、`0600`。

> [!IMPORTANT]
> 持有该仓库私钥的机器可以解密它能取得的该公钥下的所有密文。把私钥和加密导出保存在配置仓库之外，按需要分发给受信任的目标机。

## 录入并部署一份敏感配置

在配置仓库里生成密钥并写入条目。初始化需要在终端输入并确认口令。

```bash
dotm key init
dotm secret edit hosts/demo.token.age
dotm key public
```

也可以通过标准输入录入原始字节，或运行 `dotm secret set hosts/demo.token.age --from-file /path/to/token.txt`。要录入整份文件并同时写下 Ruby 声明，使用 [加密导入](./import.md#导入整份敏感文件)。

在 `hosts/lab.rb` 中写入。

```ruby
default_user "alice"

file "~/dotm-demo.secret",
     content: secret("demo.token.age"),
     mode: 0o600
```

CLI 的密文路径相对于工作区根目录。`secret(...)` 的路径相对于调用所在的 Ruby 文件，因此示例读取同目录的 `hosts/demo.token.age`。也可以写 `secret("@/hosts/demo.token.age")` 从工作区根目录定位。示例将解密后的文件部署到 `alice` 的家目录。

用 `dotm key export /安全位置/lab-identity.age` 获得口令加密副本。通过受保护的通道把加密副本交给目标机管理员。按组织的私钥部署流程解锁这份副本，在目标机用 `root:root`、`0600` 安装到 `/etc/dotm/age/keys.txt`。例如可用 age 的 `age --decrypt <加密副本>` 解锁，明文只写入权限受限的临时文件和目标私钥文件。部署完成后运行：

```bash
dotm plan --host lab --sudo
dotm apply --host lab --sudo
```

`plan` 报告路径、属性和内容是否变化。目标端解密成功后，`apply` 将原始字节写入 `alice` 的文件。预览、日志和应用状态隐藏敏感内容。只有普通资源的部署无需读私钥。

## 在模板中使用敏感项

```ruby
file "~/.config/app/token.env",
     content: concat("TOKEN=", secret("@/hosts/demo.token.age"), "\n"),
     mode: 0o600
```

ERB 模板可用 `<%= secret("token.age") %>` 读取模板同目录的密文，也支持 `@/`。在 JSON 或 TOML 的值位置使用 `format: :json_string` 或 `format: :toml_string`，目标端会转义并加双引号。内置模块的敏感项参数使用带 `@/` 的路径，例如 `psk_secret: "@/hosts/demo.token.age"`。Ruby 字符串插值和对占位对象调用 `.strip`、`+` 等字符串方法会触发构建错误。[敏感占位符语法](./ruby-api.md#json-string-secret)

PPPoE 模块通过 `password_secret:` 和 `username_secret:` 引用加密条目。目标端按 PPP 语法写入带引号的值。[PPPoE 凭据示例](./builtin/modules/network/pppoe.md#录入口令和账号)

## 升级按名称引用的工作区

旧写法 `secret("demo.token")` 对应原有文件 `secrets/demo.token.age`。文件可以保留原位，将引用和内置模块参数改为 `@/secrets/demo.token.age`。升级发起端及需要读取新包的目标端后，可以删除旧的 `secrets/metadata.json`。

## 管理、换钥与恢复备份

- 用 `dotm secret list` 查看工作区内的 `.age` 路径。删除前先移除引用，随后运行 `dotm secret remove <密文路径>`。
- 用 `dotm key import <路径>` 将单个原生私钥或加密导出存入管理机。已有仓库公钥时，导入的私钥必须与之配对。
- 用 `dotm key rotate` 同时更新仓库公钥及所有敏感项的密文。完成后把新私钥重新部署到目标机，重新生成配套安装脚本，再回收旧副本。有需要恢复的旧备份时，在换钥前把旧私钥加密导出并单独保存。

首次覆盖已有敏感文件时，dotm 在同目录创建加密备份。可在目标机用当前私钥恢复，也可用备份对应的历史导出在离线环境中恢复。指定输出文件时，dotm 创建权限为 `0600` 的新文件。

```bash
sudo dotm decrypt /etc/example/config.bak -o /受保护位置/config.recovered
dotm decrypt config.bak -i /安全位置/old-identity.age -o config.recovered
```

[原位备份规则](./how-it-works.md#file-backups) · [age 敏感配置规范](https://github.com/xingjianxu/dotm/blob/master/docs/spec/secrets.md)
