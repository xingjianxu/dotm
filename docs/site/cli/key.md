# dotm key

初始化、查看、导入、加密导出和轮换当前配置工作区的 age 密钥。

## 用法

```text
dotm key init [--identity <PATH>]
dotm key public
dotm key import <PATH> [--identity <PATH>]
dotm key export <PATH> [--identity <PATH>]
dotm key rotate [--identity <PATH>]
```

私钥文件默认位于 `/etc/dotm/.current/age.txt`。需要口令的操作会从终端交互读取。

## 子命令

### `init` {#init}

为当前工作区生成一对新的 age 密钥，将公钥写入 `keys/dotm.pub`，将私钥写入目标路径。

| 选项 | 说明 |
| --- | --- |
| `--identity <PATH>` | 私钥写入目标路径，默认为 `/etc/dotm/.current/age.txt`。 |

### `public` {#public}

输出并校验当前工作区的公钥（`keys/dotm.pub`）。无额外参数或选项。

### `import` {#import}

从 `<PATH>` 导入单个工作区 age 私钥，校验后写入目标私钥路径。

| 名称 | 类型 | 说明 |
| --- | --- | --- |
| `<PATH>` | 必填参数 | 待导入的私钥文件路径（或口令加密导出文件）。 |
| `--identity <PATH>` | 选项 | 私钥写入目标路径，默认为 `/etc/dotm/.current/age.txt`。 |

### `export` {#export}

将当前工作区私钥以口令加密的形式导出到 `<PATH>`，用于离线备份或迁移。

| 名称 | 类型 | 说明 |
| --- | --- | --- |
| `<PATH>` | 必填参数 | 加密导出文件的目标路径。 |
| `--identity <PATH>` | 选项 | 私钥来源路径，默认为 `/etc/dotm/.current/age.txt`。 |

### `rotate` {#rotate}

轮换工作区 age 密钥，并使用新公钥重新加密当前仓库内的所有敏感项。

| 选项 | 说明 |
| --- | --- |
| `--identity <PATH>` | 旧私钥来源及轮换目标路径，默认为 `/etc/dotm/.current/age.txt`。 |

## 使用示例

```bash
# 初始化工作区密钥
dotm key init

# 查看已验证的工作区公钥
dotm key public

# 口令加密导出备份与在新机器导入
dotm key export ./dotm-key-backup.age
dotm key import ./dotm-key-backup.age

# 轮换密钥并重加密全部敏感项
dotm key rotate
```

## 相关页面

- [命令行参考](../cli.md)
- [敏感配置与密钥管理](../secrets.md)
- [dotm age](./age.md)
