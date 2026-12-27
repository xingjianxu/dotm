# 终端工具

## 定位与作用域

`shell/tools` 请求 Arch 官方仓库中的终端工具。固有作用域为 `scope :system`，同一主机的所有引用共享一个实例。该模块提供所选软件包对应的 Fish 集成建议，用户配置仍由 Fish 模块管理。

```ruby
use_module "shell/tools"
```

[Shell 环境 feature](../shell.md) · [合并与主机裁决](../declarations.md#modules)

## 参数与逃生舱

<!-- #region params -->

| 参数 | 类型 | 默认值 | 说明 |
| --- | --- | --- | --- |
| `package:` | `String \| Array<String> \| nil` | `%w[ripgrep fd fzf bat eza zoxide]` | **set**。从默认清单选择一个包或非空列表。去重后按集合比较，显式 `nil` 跳过包声明。 |
| `extra_config:` | `String \| Array<String> \| nil` | `nil` | 仅接受空内容。工具专有配置放在对应的应用模块里。 |

`module_output("shell/tools", :fish_integrations)` 返回一个映射。清单选中 `fzf` 或 `zoxide` 时，对应的 Symbol 键为 `true`。没有选中集成包时返回空表。Shell feature 将它转给 Fish，`integrations:` 的显式键可覆盖这些建议。

<!-- #endregion params -->

## 受管资源与生效机制

### 受管资源

<!-- #region resources -->

| 资源 | 属主与权限 | 触发条件 | 说明 |
| --- | --- | --- | --- |
| 选中的官方软件包 | 由 pacman 管理 | `package:` 非 `nil` | 在目标端按主机补装缺少的软件包。 |

软件包自带的配置文件、可执行文件及服务单元由 pacman 管理。

<!-- #endregion resources -->

### 校验与生效

<!-- #region validation -->

- 构建时检查包名白名单。模块使用固定输入，构建结果可复用。
- 多个调用提供集合时，同层的集合须等价。主机可用一个明确的清单裁决，也可传 `package: nil` 使用目标机已经提供的命令。
- 先预览缺包，再由目标端实际安装。重复应用会跳过已安装的包。模块没有落盘前文件校验或运行时动作。

<!-- #endregion validation -->

## 安全边界、备份与撤回

<!-- #region withdrawal -->

升级时先核对现有命令的归属及路径解析顺序。若安装事务报告同名文件，先确认其来源和是否需要保留。

1. 从 `package:` 的清单移除单个包，预览余下的安装请求。
2. 设置 `package: nil` 或移除模块调用，再预览并应用。已安装的包及其它调用的包请求会保留。
3. 需要恢复声明时重新加入原有清单。模块无受管配置文件或待恢复的原件。
4. 用 `pacman -Q ripgrep fd` 及 `command -v ripgrep` 核对示例所选的包和有效命令。

<!-- #endregion withdrawal -->

[软件包请求和来源](../system-resources.md#packages)
