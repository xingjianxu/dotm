# dotm init

克隆远程配置仓库到本地（默认为 `/etc/dotm`），并完成目录权限、本地设置及可选私钥导入初始化。

## 用法

```text
dotm init <URL> [PATH] [--host <NAME>] [--aur-user <USER>]
          [--identity <PATH>] [--color auto|always|never]
```

## 功能说明

- 以调用者自身权限执行 `git clone`，保留当前用户的 SSH 密钥、`SSH_AUTH_SOCK` 和 Git 凭据。
- 默认克隆到 `/etc/dotm`；若目标目录已存在除 `.current/` 以外的内容，会拒绝覆盖并返回退出码 `4`。
- 写入 `/etc/dotm` 时保留既有 `/etc/dotm/.current/`（`root:root 0755`），并将仓库内容统一为 `root:dotm`（根目录 `0771`、子目录 `0770`、普通文件 `0660`、可执行文件 `0770`）。`dotm` 组账号启用 `dotm.socket` 后可免 `sudo` 执行。
- 克隆到非默认路径时，自动将绝对路径写入用户级 `config.toml` 的 `repo`。

## 参数与选项

| 名称 | 类型 | 说明 |
| --- | --- | --- |
| `<URL>` | 必填参数 | 远程 Git 配置仓库地址。 |
| `[PATH]` | 可选参数 | 本地目标目录，默认为 `/etc/dotm`。 |
| `--host <NAME>` | 选项 | 预设本机逻辑主机名，写入 `/etc/dotm/.current/config.toml`。 |
| `--aur-user <USER>` | 选项 | 预设本机 AUR 构建账号，写入 `/etc/dotm/.current/config.toml`。 |
| `--identity <PATH>` | 选项 | 在调用者侧读取并解锁 age 私钥，校对仓库内的 `keys/dotm.pub` 后以 `root:root 0600` 写入 `/etc/dotm/.current/age.txt`。若目标私钥已存在则拒绝覆盖。 |
| `--color <MODE>` | 选项 | 控制终端输出颜色（`auto`、`always`、`never`）。 |

## 使用示例

```bash
# 克隆到默认 /etc/dotm 并绑定本机主机名与 AUR 账号
dotm init git@github.com:example/dotm-config.git --host lab --aur-user alice

# 同时导入工作区 age 私钥
dotm init git@github.com:example/dotm-config.git --host lab --identity ~/dotm-age.txt

# 克隆到自定义目录（自动写入用户级 repo 配置）
dotm init git@github.com:example/dotm-config.git ~/dotfiles
```

## 相关页面

- [命令行参考](../cli.md)
- [dotm config](./config.md)
- [dotm secret key](./secret.md#key)
- [安装与部署](../usage.md)
