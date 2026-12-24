# 系统命令行工具

## 定位与作用域

`system/shell` 使用 `scope :system` 为 Arch 主机安装共享工具。多个调用按主机合并为一个模块实例。

```ruby
use_module "system/shell"
```

## 参数与逃生舱

<!-- #region params -->

| 参数 | 类型 | 默认值 | 说明 |
| --- | --- | --- | --- |
| `package:` | `String \| Array<String> \| nil` | `%w[bind btop inetutils iperf3 nmap usbutils wget]` | 选择默认列表中的单包或非空子集。去重并排序。传 `nil` 跳过。 |
| `extra_config:` | `nil` | `nil` | 模块只声明软件包。 |

<!-- #endregion params -->

## 受管资源与生效机制

### 受管资源

<!-- #region resources -->

| 资源 | 属主与权限 | 触发条件 | 说明 |
| --- | --- | --- | --- |
| Arch 官方软件包 | 由 pacman 管理 | `package:` 选中 | `bind` 提供 `nslookup`，`inetutils` 提供 `telnet`，`usbutils` 提供 `lsusb`。其余命令与包同名。 |

<!-- #endregion resources -->

### 校验与生效

<!-- #region validation -->

- 构建时校验包名和列表形状，结果可复用。
- 应用时安装缺少的软件包。模块只声明软件包，无受管文件、服务或动作。

<!-- #endregion validation -->

## 安全边界、备份与撤回

<!-- #region withdrawal -->

模块没有受管文件，因此没有备份需要恢复。

1. 从 `package:` 移除所选包可停止声明单项。
2. 移除模块调用或传 `package: nil` 可停止整组声明。已安装的软件包保留。
3. 若要手动卸载，先核对依赖和其他声明，再用 pacman 处理。

<!-- #endregion withdrawal -->
