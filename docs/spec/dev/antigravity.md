# Antigravity CLI 安装

## 定位与作用域

`dev/antigravity` 在 Arch 主机上安装 Google Antigravity CLI。固有作用域为 `scope :system`，同一主机的多处调用合并为一个实例。Google 登录和 CLI 设置由目标用户通过 `agy` 管理。 [module 参数裁决规则](../declarations.md#modules)

```ruby
use_module "dev/antigravity"
```

## 参数与逃生舱

<!-- #region params -->

| 参数 | 类型 | 默认值 | 说明 |
| --- | --- | --- | --- |
| `package:` | `String \| nil` | `"antigravity-cli"` | 默认安装同名 AUR 包。已有 `agy` 时可传入 `nil` 跳过包声明。 |

软件包白名单接受 `"antigravity-cli"` 和 `nil`。模块仅声明软件包，`extra_config:` 不适用。

<!-- #endregion params -->

## 受管资源与生效机制

### 受管资源

<!-- #region resources -->

| 资源 | 属主与权限 | 触发条件 | 说明 |
| --- | --- | --- | --- |
| AUR 包 `antigravity-cli` | — | 使用默认包且目标机缺少该包 | 由 paru 安装，pacman 记录。提供 `/usr/bin/agy`。 |

<!-- #endregion resources -->

### 校验与生效

<!-- #region validation -->

- 发起端校验软件包白名单，构建可复用。
- 首次安装沿用 dotm 的 AUR 预检。目标机需具备 paru、Git、sudo、base-devel 和可执行构建及安装的非 root 账号。可通过目标端 `aur_user` 或主机 `default_user` 指定构建账号。
- 模块的唯一资源由包管理器安装，配置文件的落盘前校验不适用。应用后运行 `agy --version` 核对安装结果。首次启动 `agy` 时，用户按 Google 原生流程登录。

<!-- #endregion validation -->

## 安全边界、备份与撤回

<!-- #region withdrawal -->

安装和撤回均按软件包生命周期处理。CLI 设置和登录由 agy 管理，备份由用户按需处理。

1. 将 `package:` 改为 `nil`，撤回该模块的软件包请求。
2. 移除整条模块声明并预览应用。已安装的软件包留在目标机，由管理员按需卸载。
3. 需要恢复 dotm 的安装声明时，重新启用模块并使用默认包。
4. 保留软件包时，以目标用户运行 `agy --version` 核对。需要退出 Google 账号时，在 `agy` 中执行 `/logout`。

<!-- #endregion withdrawal -->

[AUR 包定义](https://aur.archlinux.org/packages/antigravity-cli) · [Google 登录文档](https://antigravity.google/docs/install/?tab=cli)
