# Arch pacman 与 paru 配置

## 定位与作用域

`package-manager/arch` 为 Arch Linux 主机统一管理 pacman 和 paru 的系统配置。固有作用域为 `scope :system`，同一主机的 feature 与 host 调用汇总为一个实例。目标机提供 pacman，模块默认通过目标机已配置的 Arch Linux CN 仓库补装 paru。

```ruby
use_module "package-manager/arch"
```

参数优先级见[可复用的 module](../declarations.md#modules)。dotm 执行的软件包补装见[软件包管理](../system-resources.md#packages)。

## 参数与逃生舱

<!-- #region params -->
| 参数 | 类型 | 默认值 | 说明 |
| --- | --- | --- | --- |
| `package:` | String 或 nil | `"paru"` | 通过 pacman 补装 `paru`。只接受 `"paru"` 或 `nil`。传入 `nil` 时省略包声明，由目标机另行提供 `/usr/bin/paru` 用于配置校验。 |
| `color:` | Boolean | `true` | 启用 pacman 的 `Color`。 |
| `progress_bar:` | Boolean | `true` | 设为 `false` 时写入 `NoProgressBar`。 |
| `multilib:` | Boolean | `false` | 启用官方 `multilib`，与其他官方仓库共用镜像。 |
| `official_mirrors:` | nil、String 或 Array&lt;String&gt; | TUNA | 为 `core`、`extra` 和已启用的 `multilib` 指定一个 HTTPS 镜像地址或非空数组。按首次出现顺序去重，整个值参与优先级裁决。默认地址为 `https://mirrors.tuna.tsinghua.edu.cn/archlinux/$repo/os/$arch`。`nil` 使用目标机的 `/etc/pacman.d/mirrorlist`。 |
| `pacman_repositories:` | Hash | 启用 `archlinuxcn` | **`by_key`**。名称映射到一个 HTTPS 镜像地址或非空数组，按首次出现顺序去重。默认镜像为 `https://mirrors.tuna.tsinghua.edu.cn/archlinuxcn/$arch`。 |
| `pgp_fetch:` | Boolean | `true` | 让 paru 提示导入 PKGBUILD 声明的未知 PGP 密钥。 |
| `devel:` | Boolean | `true` | 启用开发版本检查。 |
| `provides:` | Boolean | `true` | 解析目标和缺失依赖的 AUR 提供者。 |
| `devel_suffixes:` | String 或 Array&lt;String&gt; | `-git -cvs -svn -bzr -darcs -always -hg -fossil` | 一个后缀或非空列表。后缀以连字符开头，后接 ASCII 字母、数字、连字符或下划线，按首次出现顺序去重。 |
| `search_order:` | Symbol | `:bottom_up` | `:bottom_up` 先显示 AUR 搜索结果，`:top_down` 先显示官方仓库结果。 |
| `paru_repositories:` | Hash | 启用 `evine` | **`by_key`**。名称映射到 HTTPS Git URL。默认地址为 `https://gitee.com/evine/wechat-bin`。 |
| `extra_config:` | nil、String 或 Array&lt;String&gt; | `nil` | 追加到 pacman 配置末尾的 `[options]`。接受空行、整行注释和 `VerbosePkgLists`。 |
| `paru_extra_config:` | nil、String 或 Array&lt;String&gt; | `nil` | 追加到 paru 配置末尾的 `[options]`。接受空行、整行注释、`CleanAfter` 和 `NewsOnUpgrade`。 |

### 仓库合并和地址

- 名称使用 String 或 Symbol，以 ASCII 字母或数字开头，仅含 ASCII 字母、数字、点、连字符和下划线。拒绝保留分段名和大小写变体或 String/Symbol 形式的同名键。pacman 保留 `local`。paru 的仓库名还禁止点号及 `local`、`aur`、`pkg`、`base`。覆盖 feature 的声明时使用同一键类型与拼写。
- 映射中的键可以覆盖内置仓库或追加自有仓库。将对应值置为 `nil` 即可撤回该仓库。官方稳定仓库按 `core`、`extra`、可选 `multilib` 的顺序排列，额外仓库忽略大小写排序，输出保留名称原拼写。
- 地址必须是无凭据、查询、片段、空白或控制字符的 HTTPS URL。pacman 地址的路径允许 `$repo`、`$arch`，由 pacman 展开。paru 地址包含 Git 仓库路径，使用字面值。
- 两种附加配置均接受字符串或单行数组并作为整值参与优先级裁决。拒绝重复指令、分段头、`Include`、受管参数及签名或 PKGBUILD 审查覆盖。
<!-- #endregion params -->

## 受管资源与生效机制

### 受管资源

<!-- #region resources -->
| 资源 | 属主与权限 | 触发条件 | 说明 |
| --- | --- | --- | --- |
| `/etc/pacman.conf` | `root:root`、`0644` | 启用模块 | 完整配置。稳定官方仓库使用 `official_mirrors:` 生成的 `Server` 指令，传入 `nil` 时引用 `/etc/pacman.d/mirrorlist`。仓库包使用 `SigLevel = Required DatabaseOptional`。 |
| `/etc/paru.conf` | `root:root`、`0644` | 启用模块 | 完整系统配置。交互运行 paru 时，`PARU_CONF` 和已有用户配置按上游顺序优先。 |
<!-- #endregion resources -->

### 校验与生效

<!-- #region validation -->
- 发起端校验参数并确定性生成文本，构建可复用。目标机须有 `pacman-conf`。设为 `official_mirrors: nil` 时，目标机的镜像列表应提供有效的官方仓库地址。
- 首次应用前，管理员在目标机的现有 pacman 配置中启用 `archlinuxcn`、建立签名信任并同步数据库。dotm 在写入新配置前使用当前配置补装缺失的 `paru`，沿用目标机的签名策略和同步库。已安装的 `paru` 保留。若其他声明需要补装 AUR 包，先完成 `paru` 的安装，再应用这些声明。
- pacman 首次安装 `paru` 时会创建 `/etc/paru.conf`。如果预览时该文件尚不存在，dotm 会在覆盖前停止并保留包自带配置。重新运行 `dotm plan` 核对文件差异和备份路径，再用 `dotm apply` 接管。若上一轮还启用了新的仓库，先随完整系统更新同步它们的数据库。
- Arch LiveCD 的资源准备从官方 pacman 镜像源（默认 TUNA）解析 `packages`。新装系统可在安装结束后先准备 Arch Linux CN，再用常规 `dotm apply` 启用此模块。若安装配置以 `package: nil` 调用模块，验证配置前须在目标根另行提供 `/usr/bin/paru`。
- `apply` 在每份文件写入前离线验证候选。pacman 使用 `pacman-conf --config` 解析并核对仓库顺序、镜像地址及每个仓库的有效包签名策略。paru 用隔离的 HOME 和 XDG 环境，通过 `PARU_CONF` 解析候选后查询版本。解析诊断或非零退出均阻止对应文件替换与备份。
- 配置在下一次相应程序启动时生效。通过模块新增的其他仓库，可在配置应用后由管理员建立签名信任并随完整系统更新同步数据库，再声明需要从这些仓库补装的软件。
<!-- #endregion validation -->

## 安全边界、备份与撤回

<!-- #region withdrawal -->
1. **撤回镜像或仓库**。将 `official_mirrors:` 设为 `nil`，预览并应用，即可读取目标机的镜像列表。移除主机级覆盖后重新继承 feature 的声明。所有调用均省略该参数时使用 TUNA。撤回额外仓库时，在相应映射为该键传入 `nil`。设为 `package: nil` 可取消包声明，已安装的软件包会保留。密钥及同步库缓存继续由管理员维护。
2. **撤回模块**。移除所有调用，预览两份文件的撤回候选，交互选择保留以结束管理并维持包管理器可用。
3. **恢复接管前配置**。首次替换未受管的普通文件时，从应用结果取得实际 `.bak` 路径。备份权限收紧为原属主可访问，应在接管前记录原属主、属组和模式，恢复原件时一并设回。迁移前核对原有 `Include`、镜像列表和系统选项。如果现有配置是符号链接，先独立记录链接目标并保存原件，以便恢复链接。
4. **实机核验**。恢复后运行 `pacman-conf --repo-list` 和 `paru --version`，确认官方仓库和原有配置能解析。启用新仓库前核对其包签名、信任链及镜像可达性。采用无签名包的源需先提供可验证的签名和可信密钥。
<!-- #endregion withdrawal -->
