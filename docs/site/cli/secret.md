# dotm secret

加密工作区敏感配置、解密 `.age` 文件或加密备份、交互式创建和编辑本机密文，或管理工作区密钥。

## 用法

```text
dotm secret encrypt <PATH> [--from-file <PATH>]
dotm secret decrypt <INPUT> [-i|--identity <PATH>] [-o|--output <PATH>]
dotm secret edit <PATH> [-i|--identity <PATH>]
dotm secret key init [-i|--identity <PATH>]
dotm secret key public [--json]
dotm secret key import <PATH> [-i|--identity <PATH>]
dotm secret key export <PATH> [-i|--identity <PATH>]
dotm secret key rotate [-i|--identity <PATH>] [--dry-run]
```

`encrypt` 和 `edit` 使用所选工作区的公钥。`-C` 和 `DOTM_WORKSPACE` 选择工作区，相对密文路径仍以当前目录为基准。仓库外的密文需要保留对应的私钥以备换钥后解密。

## 子命令

### `encrypt` {#encrypt}

读取标准输入或 `--from-file` 指定的明文文件，使用工作区公钥（`keys/dotm.pub`）创建或更新本机 `.age` 密文。

#### 参数与选项

| 名称 | 类型 | 说明 |
| --- | --- | --- |
| `<PATH>` | 必填参数 | 本机 `.age` 密文路径。相对路径以当前目录为基准，支持绝对路径和仓库外路径。 |
| `--from-file <PATH>` | 选项 | 从指定明文文件读取内容，省略时从标准输入读取。路径不能以 `-` 开头。 |

### `decrypt` {#decrypt}

解密单个 `.age` 文件或加密的 `.bak` 备份文件。可在配置工作区之外运行。默认将原始字节写入标准输出。

#### 参数与选项

| 名称 | 类型 | 说明 |
| --- | --- | --- |
| `<INPUT>` | 必填参数 | 待解密的输入文件路径。 |
| `-i, --identity <PATH>` | 选项 | 指定 age 私钥文件或口令加密导出文件。省略时默认使用系统私钥 `/etc/dotm/.current/age.txt`。 |
| `-o, --output <PATH>` | 选项 | 将解密内容写入权限为 `0600` 的新文件，而不是标准输出。目标路径已存在时返回错误。 |

### `edit` {#edit}

使用 `$EDITOR` 打开已有密文解密后的内容或空白文件（`$EDITOR` 未设置或为空时使用 `vi`）。编辑器成功退出后，仅当内容发生变化时才重新加密写回。

#### 参数与选项

| 名称 | 类型 | 说明 |
| --- | --- | --- |
| `<PATH>` | 必填参数 | 本机 `.age` 密文路径。相对路径以当前目录为基准，支持绝对路径和仓库外路径。 |
| `-i, --identity <PATH>` | 选项 | 指定 age 私钥文件或口令加密导出文件。省略时默认使用 `/etc/dotm/.current/age.txt`。 |

### `key` {#key}

私钥默认位于 `/etc/dotm/.current/age.txt`。需要口令时从控制终端读取。

#### `key init` {#key-init}

为当前工作区生成一对新的 age 密钥，将公钥写入 `keys/dotm.pub`，将私钥写入目标路径。

| 选项 | 说明 |
| --- | --- |
| `-i, --identity <PATH>` | 私钥写入目标路径，默认为 `/etc/dotm/.current/age.txt`。 |

#### `key public` {#key-public}

输出并校验当前工作区的公钥（`keys/dotm.pub`）。文本模式只打印一行公钥。使用 `--json` 可读取含 `schema_version: 1`、`command: "secret_key_public"`、`exit_code` 和 `recipient` 的对象。

#### `key import` {#key-import}

从 `<PATH>` 导入单个工作区 age 私钥，校验后写入目标私钥路径。

| 名称 | 类型 | 说明 |
| --- | --- | --- |
| `<PATH>` | 必填参数 | 待导入的私钥文件路径（或口令加密导出文件）。 |
| `-i, --identity <PATH>` | 选项 | 私钥写入目标路径，默认为 `/etc/dotm/.current/age.txt`。 |

#### `key export` {#key-export}

将当前工作区私钥以口令加密的形式导出到 `<PATH>`，用于离线备份或迁移。

| 名称 | 类型 | 说明 |
| --- | --- | --- |
| `<PATH>` | 必填参数 | 加密导出文件的目标路径。 |
| `-i, --identity <PATH>` | 选项 | 私钥来源路径，默认为 `/etc/dotm/.current/age.txt`。 |

#### `key rotate` {#key-rotate}

轮换工作区 age 密钥，并使用新公钥重新加密当前仓库内的所有敏感项。

| 选项 | 说明 |
| --- | --- |
| `-i, --identity <PATH>` | 旧私钥来源及轮换目标路径，默认为 `/etc/dotm/.current/age.txt`。 |
| `--dry-run` | 校验旧私钥与工作区密文，列出将重新加密的相对路径。保持密钥和密文不变。 |

## 输出与退出码

- `encrypt` 和 `edit` 在内容成功写入时返回 `0`。`decrypt` 默认将原始明文输出到标准输出。
- 参数缺失或路径格式不合法时返回 `2`（且不泄露传入的敏感内容）。
- 文件缺失、权限不足、目标 `-o` 文件已存在或解密失败时返回非零退出码。详见[退出码与 `--json` 输出](../cli.md#退出码与-json-输出)。

## 使用示例

```bash
# 从文件加密到工作区密文
dotm secret encrypt secrets/caddy.env.age --from-file ./caddy.env

# 从标准输入加密
printf '%s' 'TOKEN=example' | dotm secret encrypt secrets/api.env.age

# 解密到标准输出或新建的 0600 文件
dotm secret decrypt secrets/api.env.age
dotm secret decrypt /var/backups/secret.bak -i ~/.config/age/key.txt -o ./secret.txt

# 交互式创建或编辑密文
dotm secret edit secrets/api.env.age

# 查看工作区公钥并预演换钥
dotm secret key public --json
dotm secret key rotate -i "$HOME/.config/dotm-keys/lab.key" --dry-run
```

## 相关页面

- [命令行参考](../cli.md)
- [敏感配置与密钥管理](../secrets.md)
