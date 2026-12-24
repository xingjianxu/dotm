# `system/users` 内置模块

## 定位与作用域

`system/users` 集中管理 Arch 主机的本地账号。它通过 `account` 创建缺少的账号，并管理系统账号的创建方式、UID、主组、家目录、GECOS 注释、附加组、登录 shell、systemd linger、Linux `crypt(3)` 密码哈希、密码锁定状态、免密 sudo 与 SSH 密钥。固有作用域为 `scope :system`，同一主机的调用合并为一个实例。

```ruby
use_module "system/users", users: { "alice" => { comment: "Alice" } }
```

接口例外说明：类似 NixOS `hashedPassword`，`password_hash:` 直接接受 Linux `crypt(3)` 密码哈希字符串而非 age 密文，不再提供 `password_hash_secret:` 参数。底层行为见 [账号、linger 与登录 shell](../system-resources.md#accounts)。包内声明见 [配置包格式](../bundle.md#bundle)。

## 参数与逃生舱

<!-- #region params -->
| 参数 | 类型 | 默认值 | 说明 |
| --- | --- | --- | --- |
| `users:` | `Hash` | `{}` | **by_key**。按区分大小写的用户名合并，键可用 String 或 Symbol，同名两种写法不能并用。主机以原键整体替换继承条目，传 `nil` 撤回。按用户名升序展开。 |

`package:` 不适用，模块依赖 Arch 基线的 `shadow` 和 `systemd`。启用免密时，`account` 会统一声明 `sudo` 软件包。`extra_config:` 不适用，模块通过系统工具更新本地账号数据库。

### users 条目字段

用户名和组名以小写字母或下划线开头，其后可含小写字母、数字、下划线和连字符，末尾可带 `$`。未知字段会在构建时被拒绝。除 `shell:` 的撤回语义外，字段传 `nil` 与省略等价。

| 参数 | 类型 | 默认值 | 说明 |
| --- | --- | --- | --- |
| `comment:` | `String` | 保留现值 | UTF-8 GECOS 注释。接受空字符串，禁止冒号和控制字符。 |
| `system:` | `Boolean` | `false` | 创建时选用系统账号规则。已有账号继续复用。 |
| `uid:` | `Integer` | 系统分配或保留现值 | 范围为 `1..4_294_967_294`，目标 UID 须未被其他账号占用。 |
| `primary_group:` | `String \| Integer` | 系统选择或保留现值 | 已存在的组名或 GID。数字范围为 `1..4_294_967_294`。 |
| `home:` | `String` | 系统选择或保留现值 | 规范绝对路径。允许 `/`，禁止空路径段、`.`、`..`、冒号、空白和控制字符。 |
| `create_home:` | `Boolean` | 普通账号 `true`，系统账号 `false` | 创建账号时是否建立家目录。 |
| `move_home:` | `Boolean` | `false` | 须搭配 `home:`。为 `true` 且修改已有账号的家目录时迁移内容，目标路径须尚未存在。 |
| `groups:` | `String \| Array<String>` | 省略 | 单个附加组或去重排序的组清单。仅 `:exact` 接受空清单。 |
| `groups_mode:` | `Symbol` | `:append` | `:append` 按声明增删，`:exact` 接管明确声明的附加组集合。 |
| `remove_groups:` | `String \| Array<String>` | 省略 | `:append` 下要移除的一个或多个附加组。禁止与 `groups:` 重叠。 |
| `shell:` | `String \| Symbol \| nil` | 省略 | 可执行的绝对路径、`:nologin` 或显式 `nil`。省略时不发出 shell 声明。 |
| `shell_on_withdrawal:` | `String` | 省略 | 撤回登录 shell 管理时使用的绝对路径。仅当 `shell:` 为路径时可用。 |
| `linger:` | `Boolean` | 保留现值 | 开启或关闭该账号的 systemd linger。 |
| `password_hash:` | `String` | 保留现值 | Linux `crypt(3)` 密码哈希字符串（如 `$y$...`、`$6$...`），不含尾部换行。 |
| `locked:` | `Boolean` | 省略 | `true` 锁定密码认证，`false` 解锁。只设置密码哈希时启用该密码。 |
| `nopasswd:` | `Boolean` | 省略 | 传给 `account`。`true` 允许该账号免密 sudo 执行任意命令，`false` 取消账号声明授予的免密。 |
| `identity_secret:` | `String` | 省略 | SSH 私钥的 age 密文路径，支持相对于来源声明文件的路径和工作区根路径 `@/`。 |
| `identity_file:` | `String` | `~/.ssh/id_rsa` | 私钥的目标路径，须随 `identity_secret:` 提供并位于 `~/.ssh/` 直接下级。 |
| `authorized_keys:` | `String \| Array<String>` | 省略 | 入站公钥。接受单条公钥、非空数组或用于清空授权的 `[]`。 |
| `authorized_keys_files:` | `String \| Array<String>` | 省略 | 工作区根目录下的单个公钥文件路径或非空数组，与 `authorized_keys:` 互斥。 |

### 附加组、登录 Shell 与密码规则

- `:append` 保留未声明的附加组，加入 `groups:` 并移除 `remove_groups:`。`:exact` 在提供 `groups:` 时收敛到该集合，`groups: []` 清空附加组。`:exact` 禁止搭配 `remove_groups:`。两种模式均排除主组。
- 指定绝对路径时使用 `login_shell` 管理。显式 `shell: nil` 发出 `login_shell(nil)`，保留当前 shell 并清除原有撤回登记。服务账号可用 `shell: :nologin` 设为 `/usr/bin/nologin`，此时禁止同时声明有效的登录 shell。若由 `shell/fish` 负责切换，省略 `system/users` 条目中的 `shell:`。
- 在发起端用 `mkpasswd -m yescrypt` 或 `openssl passwd -6` 生成不含尾部换行的 `crypt(3)` 哈希：

  ```sh
  mkpasswd -m yescrypt
  ```

  将输出的哈希用单引号直接填入账号条目的 `password_hash:`（避免 Ruby 双引号插值或解析 `$` 字符）。有密码哈希声明时，默认启用该密码，可用 `locked: true` 保持锁定。仅声明 `locked: false` 时，账号必须已有可用的密码哈希。公开配置仓库中直接提交密码哈希存在离线字典破解风险，请按仓库访问控制妥善保管。
- `root` 禁止设置 `uid:`、`primary_group:`、`home:`、`system:`、`create_home:`、`move_home:` 及 `groups_mode: :exact`。
<!-- #endregion params -->

## 受管资源与生效机制

### 受管资源

<!-- #region resources -->
| 资源 | 属主与权限 | 触发条件 | 说明 |
| --- | --- | --- | --- |
| `/etc/passwd` 的本地账号条目 | 由 `shadow` 维护，变更需管理员权限 | 有效的用户条目 | 创建缺少的账号，校正显式声明的 UID、主组、家目录、注释与 `:nologin`。 |
| `/etc/group` 的附加组成员关系 | 由 `shadow` 维护，变更需管理员权限 | 声明附加组或移除项 | `usermod` 按当前成员关系计算并写入目标集合。 |
| `/etc/shadow` 的密码字段 | 由 `shadow` 维护，读取和写入受系统权限限制 | `password_hash:` 或 `locked:` | 通过 `chpasswd -e` 和 `usermod` 同步密码哈希及锁定状态。 |
| systemd linger | 由 logind 维护，按目标机授权 | `linger:` | 通过 `loginctl` 启用或停用。 |
| 登录 shell 与撤回登记 | 由 `shadow` 更新 shell，撤回登记仅允许管理员写入 | `shell:` 为绝对路径或显式 `nil` | 按 `login_shell` 规则切换、解除管理或恢复。登记保存在 `/var/lib/dotm/login-shells.db`。 |
| `~/.ssh`、`~/.ssh/authorized_keys`、`identity_file:` 指定路径 | 目标账号，目录 `0700`、文件 `0600` | 声明相应密钥 | 由账号 DSL 生成。私钥解密后落盘。 |
| `/etc/sudoers.d/50-dotm-account-sudo` | `root:root`，`0440` | 主机存在账号免密授权 | 由 `account` 统一生成，发布前通过 `visudo -cf`。 |
<!-- #endregion resources -->

### 校验与生效

<!-- #region validation -->
- 构建时检查用户名、字段类型、取值范围、`crypt(3)` 密码哈希格式及声明冲突。授权公钥文件参与构建指纹。缺少发起端 `ssh-keygen` 时回退到 Ruby 校验并停用本次构建缓存。
- 除 `linger` 之外的账号实机属性或密码载荷要求清单 v2 的 `account_attributes` 能力。绝对路径或显式 `nil` 的 shell 声明要求 `login_shell` 能力。账号免密授权使用 `account_sudoers` 能力。
- 目标端只读比对本地 `/etc/passwd`、`/etc/group` 和所需的 `/etc/shadow` 条目，核对账号的 UID、主 GID、家目录和 shell 与 NSS 一致，并检查 UID 占用及本地组。已有账号的密码或锁定变更需要读取 `/etc/shadow`。非 root 缺少读取 `/etc/shadow` 的权限时，报告提权需求。有待装软件包时，缺失组延至装包后复核。
- 应用在主机锁内先安装软件包并复核组，再用 `useradd` 创建账号、用 `usermod` 同步属性及附加组。在目标端复核 crypt 哈希格式后，通过标准输入将哈希交给 `chpasswd -e`，随后按需用 `usermod` 锁定或解锁。密码哈希不进入命令行参数、输出、日志或 SQLite。
- 执行后回读账号库核验。创建账号或改变 UID、主组、家目录时，同轮重新解析依赖资源。随后校正 linger，再应用文件、systemd 与变更动作。受管登录 shell 在这些步骤完成后切换，目标路径须可执行且列在 `/etc/shells` 中。
<!-- #endregion validation -->

## 安全边界、备份与撤回

<!-- #region withdrawal -->
账号和密码变更通过系统工具原地更新账号数据库，dotm 不生成文件 `.bak`。应用前记录计划变更的 UID、组、家目录和登录 shell，并确认可用的控制台或备用 sudo 通道。

1. 撤回单项时移除字段。撤回继承的用户条目时，用原用户键传 `nil`。需要保留当前 shell 并清除撤回登记时，显式传 `shell: nil`。
2. 撤回密钥字段后，按预览确认文件删除候选。首次覆盖私钥时生成加密备份。撤回整个模块时，移除相关调用并预览。本地账号、数据与现有属性保留。撤回的免密规则由 `account` 汇总并在应用时更新。受管 `login_shell` 的最后一条声明撤回且账号身份和路径仍相符时，按登记的 `shell_on_withdrawal:` 恢复。
3. 需要手工恢复时，用 `usermod` 恢复记录的账号属性和组，迁移过的家目录按实际数据位置恢复。用 `passwd` 重新设置密码或调整锁定，用 `loginctl enable-linger` 或 `loginctl disable-linger` 恢复 linger。
4. 用 `getent passwd <账号>`、`id <账号>`、`sudo passwd -S <账号>` 和 `loginctl show-user <账号> -p Linger` 核对。关闭现有管理会话之前，从新会话验证登录和 sudo 权限。
<!-- #endregion withdrawal -->
