# 主机基础配置与公钥登录

## 定位与作用域

内置 feature `base` 为 Arch 主机配置主机名、时区、语言、主账号、Fish 和 SSH 公钥登录。它声明 `scope :user`，每台主机为一个主账号启用一次。用 `default_user` 或 `for_user` 选定该账号。主机级模块按主机合并，Fish 与 SSH 用户配置按主机和目标用户合并。

在 `hosts/wks-lab.rb` 中调用。示例公钥放在工作区根目录下的 `keys/ssh/xingjian.pub`。

```ruby
default_user "xingjian"

use_feature "builtin/base",
            hostname: "wks-lab",
            authorized_keys_files: "keys/ssh/xingjian.pub"
```

[主机设置](system/base.md) · [账号配置](system/users.md) · [Fish](shell/fish.md) · [SSH 用户配置](network/ssh.md) · [SSH 服务端](network/sshd.md) · [Feature 如何公开模块参数](declarations.md#feature-module-options)

## 参数与逃生舱

<!-- #region params -->

| 参数 | 类型 | 默认值 | 说明 |
| --- | --- | --- | --- |
| `hostname:` | `String` | **必填** | 小写 ASCII DNS 名称，总长最多 64 字节，每段最多 63 字节。 |
| `timezone:` | `String` | `"Asia/Shanghai"` | 目标机的 zoneinfo 名称。 |
| `lang:` | `String` | `"en_US.UTF-8"` | 写入 `/etc/locale.conf` 的 `LANG`。 |
| `locales:` | `String \| Array<String> \| nil` | 生成 `lang:` 指定的单项 | 接管 `/etc/locale.gen` 的完整 UTF-8 生成清单。非空列表去重并排序，显式传 `nil` 撤回生成清单的声明。 |
| `uid:` | `Integer \| nil` | `1000` | 主账号 UID。传 `nil` 由系统分配或保留现值。 |
| `home:` | `String` | `"/home/#{target_user}"` | 主账号家目录。接受规范绝对路径。 |
| `groups:` | `String \| Array<String> \| nil` | `%w[wheel dotm]` | 追加一个或多个本地附加组，保留其他组。传 `nil` 省略附加组声明。 |
| `as_login_shell:` | `Boolean` | `true` | 将主账号的登录 shell 设为 Fish。传 `false` 保留现值并清除已有的撤回登记。 |
| `authorized_keys:` | `String \| Array<String> \| nil` | `nil` | 单个 OpenSSH 公钥字符串或非空数组。 |
| `authorized_keys_files:` | `String \| Array<String> \| nil` | `nil` | 单个公钥路径或非空路径数组，相对于工作区根目录。每个 UTF-8 文件存放一条 OpenSSH 公钥。 |
| `ssh_ports:` | `Integer \| Array<Integer>` | 端口表 `:sshd`，默认 `22` | 单个监听端口或非空数组，每个端口为 `1..65535`，最多八个不同端口。 |
| `ssh_extra_users:` | `String \| Array<String>` | `%w[dotm-deploy]` | 在主账号之后追加允许登录的本地账号名。按首次出现顺序去重，传空数组仅放行主账号。 |

禁止将 `root` 用作主账号。SSH 仅使用公钥认证，生成 `PermitRootLogin no`，主账号和额外放行账号共同形成 `AllowUsers`。额外放行只修改登录名单。额外账号及其公钥由调用方配置。主账号必须提供 `authorized_keys:` 或 `authorized_keys_files:`，两者都有非 `nil` 值时构建报错。

需要用同一个模块配置更多选项时，在主机入口直接调用该模块。多个 feature 为同一个模块给出不同值时，也可在主机入口裁决。用 `system/users` 裁决主账号时，使用相同用户名的 String 键并提供完整账号条目。在主机入口可用 `system/base` 的 `locale:` 设置 `LC_TIME` 或 `LC_MESSAGES`。如果这些设置引用了其他生成型 locale，也要在 feature 的 `locales:` 或主机模块声明的 `locale_gen:` 中列出。

主机改用另一种公钥来源时，可在同一条 `network/ssh` 调用中把继承的参数设为 `nil`，并给另一参数传值。

`package:` 和 `extra_config:` 由相应模块提供。已另行提供 Fish 或 OpenSSH 时，可在主机入口对相应模块传 `package: nil`。OpenSSH 的两个模块各有包声明，跳过该包时两处均须指定。若以主机的 `network/sshd` 裁决 `extra_config:`，该参数会整体替换安全规则，须把仍需保留的 `PermitRootLogin` 和 `AllowUsers` 一同声明。

`locales:` 的显式清单必须包含仍需生成的 `LANG`。使用内建的 `C`、`POSIX` 或 `C.UTF-8` 时，显式列出需要生成的其他 locale，或传 `locales: nil`。已有的 `locale: "de_DE.UTF-8"` 调用改用 `lang: "de_DE.UTF-8"`。

<!-- #endregion params -->

## 受管资源与生效机制

### 受管资源

<!-- #region resources -->

| 资源 | 属主与权限 | 触发条件 | 说明 |
| --- | --- | --- | --- |
| `/etc/hostname`、`/etc/locale.conf`、`/etc/locale.gen` | `root:root`，`0644` | 启用 feature | 主机名、默认语言和 locale 生成清单。 |
| `/etc/localtime` | 链接属主 `root:root` | 启用 feature | 链接指向声明的 zoneinfo 文件。 |
| 主账号与附加组 | 由系统账号工具维护 | 启用 feature | 创建缺少的账号，更新显式声明的属性和组成员关系。 |
| 主账号登录 shell | 由管理员变更 | `as_login_shell: true` 或撤回已登记的切换 | 设为 `/usr/bin/fish`，下次登录时生效。 |
| Fish 的 `conf.d/50-dotm.fish`、`functions/take.fish` | 主账号，`0600` | Fish 模块默认启用快捷项 | 默认写入 `~/.config/fish`。可在主机入口对 `shell/fish` 传 `shortcuts: false` 关闭默认快捷项。 |
| `~/.ssh`、`~/.ssh/authorized_keys` | 主账号，目录 `0700`、文件 `0600` | 启用 feature | 以账号的实际家目录为基准，接管整份公钥文件。 |
| `/etc/ssh/sshd_config`、`sshd.service` | 配置文件 `root:root`，`0644` | 启用 feature | 接管服务端主配置、启用并启动服务。主配置变化时触发校验和重载。 |
| 官方包 `fish`、`openssh` | 由 pacman 管理 | 相应模块的包声明生效 | 按主机补装缺少的软件包。 |

<!-- #endregion resources -->

### 校验与生效

<!-- #region validation -->

- 构建时校验用户名、非空公钥输入及汇总后的模块参数。公钥文件在发起端读取并去除首尾空白，文件内容参与构建指纹。OpenSSH 公钥优先通过发起端的 `ssh-keygen` 校验。该命令缺失时，回退到 Ruby 校验并将本次构建标记为不可复用。
- 应用时由账号模块检查 UID 占用及本地组，先就绪账号和家目录，再落盘用户文件。默认的 `wheel` 和 `dotm` 组须在目标机提供。修改既有家目录路径前，应检查原目录内的数据并另行安排迁移。
- 系统模块在发布前检查时区链接目标和 locale 配置。主机名文件变化时刷新运行时主机名，locale 文件变化时重新生成 glibc locale archive。
- SSH 模块在写入主配置前运行 `sshd -t` 校验暂存文件。校验失败保留原配置且不会为它新增备份。主配置变化后再用 `sshd -t` 校验生效配置并重载服务。
- Fish 模块在发布脚本前运行语法校验。若声明了登录 shell，配置写入后由账号机制检查 shell 路径是否可执行且列在 `/etc/shells` 中，再执行切换。

<!-- #endregion validation -->

## 安全边界、备份与撤回

<!-- #region withdrawal -->

首次替换未受管的普通文件时，dotm 保留实际报告的同目录 `.bak` 或编号备份。接管前记录原有时区链接、账号属性和组，核对 sshd 原配置中的 `Include`、`Match` 和 drop-in。账号修改通过系统工具执行，dotm 不生成账号数据库文件的备份。

1. 移除单个公钥或额外放行账号时更新其列表。主账号须保留至少一个有效公钥。要保留当前登录 shell 并解除回退登记，先应用 `as_login_shell: false`。
2. 撤回整个 feature 时移除调用，预览文件删除候选并核对其他模块调用仍需管理的资源。已有账号、附加组、软件包、服务启用状态及生成的 locale archive 需按需另行处理。若 dotm 实际把主账号切换为 Fish，且账户身份和当前路径均未改变，撤回最后一条 shell 声明时会切回 `/usr/bin/bash`。
3. 结束路径管理后，从实际生成的备份恢复原配置，核对属主与权限。用先前记录恢复时区链接及账号属性。恢复 locale 清单后运行 `locale-gen`，恢复 SSH 服务端配置后运行 `sshd -t` 并重载 `sshd.service`。
4. 保留现有管理员会话或控制台连接。用 `hostnamectl status`、`readlink /etc/localtime`、`locale -a`、`getent passwd` 和 `id` 核对变更。开新 SSH 会话确认主账号与所需部署账号仍可登录后，再关闭原会话。

<!-- #endregion withdrawal -->
