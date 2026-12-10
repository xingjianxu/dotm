# 常见问题与故障排查

本页按常见故障类别整理排查步骤。如果你想了解自动备份（`.bak`）、移除配置后的删除候选或中途失败恢复机制，请查看 [核心机制与安全保护](./how-it-works.md)。

---

## 工作区与主机名匹配

### 找不到配置工作区或主机入口

- **确认执行目录**：在包含 `hosts/` 或 `hosts.rb` 的配置仓库（或其子目录）下运行 `dotm`；如果希望在任意目录都能直接运行，先执行 `dotm config set repo /你的仓库绝对路径`。
- **核对当前生效配置**：运行 `dotm config`，查看 `repo` 和 `host` 的实际取值及来源。
- **检查重复入口**：同一个名称不能同时存在单文件写法和目录写法（例如 `hosts/lab.rb` 与 `hosts/lab/host.rb`），只保留其中一份即可。

### 本机系统主机名和想要的配置名不一致

- **尚未执行过 `apply`（未绑定）**：运行 `sudo dotm config set host <配置名>` 指定名称后再部署。
- **已经绑定过其他主机名**：如果报错提示预设名称或本次目标与已有绑定冲突，先用 `dotm config` 确认这台机器在 `/var/lib/dotm/state.db` 中绑定的逻辑名称，再检查 `/etc/dotm/config.toml` 的 `host` 设置或 `--host` 参数是否写错。

---

## SSH 连接与权限

### 运行命令时意外走了 SSH，或连到了别的机器

- **记住一条规则**：只要命令里带了 `--host <名称>`，dotm 一定会走 SSH，即使名称与本机相同。想操作本机请省略 `--host`。
- **排查 SSH 解析**：先单独执行 `ssh <名称> dotm --version` 验证连通性；如果连到了意料之外的 IP，检查仓库根目录的 `hosts.rb` 是否为该别名配置了覆盖 IP。

### 提示“预览不完整”（退出码 `3`）或权限不足

- **本机 `plan`**：`dotm plan` 默认不会自动提权。检查报错列出的受阻资源，涉及 `/etc/`、其他用户目录或主机私钥时加上 `--sudo` 重新预览（`dotm plan --sudo`）。
- **本机 `apply`**：如果不想在仅修改自己家目录文件时每次都输密码，可以把当前用户加入 `dotm` 组（`sudo usermod -aG dotm "$(id -un)"`，重新登录后生效）。
- **远程 SSH 操作**：远程提权必须显式加 `--sudo`，并且目标机通过 `sudo -n`（非交互模式）执行。如果提示需要密码，请检查目标机 `/etc/sudoers` 中该部署账号针对 `/usr/bin/dotm` 的免密授权。

---

## Ruby 构建与配置包

### 提示找不到 Ruby、ERB 或版本过低

在管理机运行下面命令检查（dotm 要求系统 Ruby ≥ 3.2 且带有 `erb`）：

```bash
ruby --disable-gems -rerb -e 'puts RUBY_VERSION'
```

在 Arch Linux 上缺少时，安装 `sudo pacman -S --needed ruby ruby-erb`。

### 提示找不到模板或配套文件

- 标准入口（`hosts/<名称>.rb`、`hosts/<名称>/host.rb`、`features/<名称>.rb`、`features/<名称>/feature.rb`、`modules/<名称>.rb`、`modules/<名称>/module.rb`）里的 `source:` 和 `template(...)`，都相对于同名目录（`hosts/<名称>/`、`features/<名称>/` 或 `modules/<名称>/`）。
- 通过 `include_file` 加载的拆分 `.rb` 文件里，`source:` 与 `template(...)` 统一相对于**该拆分文件所在目录**解析。

### `login_env` 报错提示只能在主机作用域调用

`login_env` 只能在**主机入口顶层**调用，不能写在 `for_user` 块、feature 或 module 中（可以在 `default_user` 之前或之后调用，不受书写顺序影响）。

### 提示 `--bundle` 指定的配置包已过期

说明你在构建该配置包后又修改了工作区中的配置、模板、配套文件或密钥。重新运行 `dotm build`，或者直接省略 `--bundle` 让 `plan` / `apply` 自动按最新工作区重建即可。

---

## 软件包与 AUR 安装

### 官方仓库包安装时出现 404 或冲突

为了防止 Arch Linux 部分升级风险，dotm 绝不会自动执行 `pacman -Sy` 或全系统升级。当本地同步库过旧导致镜像返回 404 时，请先在目标机手动执行一次：

```bash
sudo pacman -Syu
```

完成后再重新运行 `dotm apply`。

### AUR 软件包无法安装

在目标机逐项核对：
1. 已安装 `paru` 和 `base-devel`。
2. 存在可用的非 `root` 构建账号：运行 `dotm config` 检查 `aur_user`（未设置时会回退到主机声明的 `default_user`）。
3. 该构建账号具备通过 `paru` 调用非交互 `sudo` 安装软件包的权限。

---

## 敏感配置与 age 密钥

### 构建报退出码 `4`：敏感项授权过期或元数据不匹配

当你增删了 `age_key`、`age_recipient` 或更换了公钥文件后，必须用**仍能解开旧密文的私钥**重新加密受影响的条目：

```bash
dotm secret rekey --host <主机> --system <条目名> -i <旧私钥或管理员私钥路径>
# 用户级条目把 --system 换成 --user <账号>
```

### 目标机提示无法解密

1. 在目标机运行 `dotm config`，核对 `host_age_identity` 和 `user_age_identities.<账号>` 是否指向了正确且存在的私钥文件（未配置时检查默认路径 `/etc/dotm/age/keys.txt` 或 `~/.config/dotm/age/keys.txt`）。
2. 检查目标机私钥文件的公钥是否与仓库 `keys/` 下登记的公钥一致（可在目标机用 `dotm key public` 或 `sudo dotm key public --system` 对照）。
3. 核对目标机私钥文件权限和父目录权限；目标端读取私钥时会拒绝符号链接路径。

---

## 环境变量与 systemd

### 应用了新的环境变量，但当前终端看不到

已打开的 shell、桌面会话和正在运行的服务会继续沿用启动时的旧环境：
- **验证新变量**：新开一个登录会话（如重新 SSH 登录），或在当前终端直接运行 `dotm env exec -- printenv` 检查已部署快照。
- **注意 shell 启动文件覆盖**：dotm 不修改 `.bashrc`、`.zshrc` 或 Fish 配置；如果你的 shell 启动文件或 `/etc/profile` 手动重设了同名变量（尤其是 `PATH`），会覆盖 PAM 阶段注入的值。

### PAM 登录入口被拒绝自动修改

dotm 只会自动接入 Arch Linux 标准布局的白名单 PAM 服务（如 `login`、`sshd`、`sddm`、`gdm-password`、`lightdm`）。如果目标机上该 PAM 文件经过复杂定制或不在白名单内，dotm 会拒绝自动修改并在错误信息中直接给出可手工参考的配置片段。

### 用户级 systemd 服务无法启动

- 确认目标账号已启用用户级管理器；如果该账号没有登录桌面/终端会话，请在主机配置中为其声明 `account "<账号>", linger: true`。
- 当目标用户的 systemd 用户管理器尚未运行（离线）时，`systemd.enable`（或 `enabled: true`）仍会自动完成离线 `enable`，本次 `daemon-reload` 与 `start` 会记为 `skipped_offline`（不会阻断 `apply`）；待用户登录或开启 `linger` 后会自动启动。

---

## 仍然无法解决？

欢迎前往 [GitHub Issues](https://github.com/xingjianxu/dotm/issues) 反馈问题。为了便于快速定位，建议随 issue 附上：
- `dotm --version` 的输出
- 执行的完整命令、退出码和出错主机（必要时附上 `--json` 输出）
- 可复现的最小配置片段

> [!WARNING]
> 提交日志、配置片段和路径信息前，请先脱敏其中的私钥、密码、真实主机 IP 或私密账号信息。
