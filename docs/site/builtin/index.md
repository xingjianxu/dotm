# 内置配置单元

dotm 随可执行文件内置了一组常用配置单元（`builtin`），你可以像调用自己仓库里的 `module` 或 `feature` 一样直接启用它们，无需在每个配置仓库中重复编写相同模板。

## 目录与现有内置单元

内置配置单元按类型分为 **内置 Module**（`builtin/modules/<名称>`）与 **内置 Feature**（`builtin/features/<名称>`）。目前正式发布包含以下内置配置单元：

### 内置 Module

| 单元 | 作用域 | 简介 |
| --- | --- | --- |
| [`builtin/ssh`](./modules/ssh.md) | `scope :user` | 管理目标用户的 `openssh` 软件包、`~/.ssh/config`（出站默认身份与主机别名）、基于 `age` 的私钥部署，以及 `~/.ssh/authorized_keys` 入站授权公钥。 |
| [`builtin/sshd`](./modules/sshd.md) | `scope :system` | 管理整机 `openssh` 软件包、独立的 `/etc/ssh/sshd_config`、多端口监听、公钥或 CA 用户证书认证、`sshd.service` 自启以及配置校验后自动重载。 |

> [!NOTE]
> 后续新增的内置 Module 或内置 Feature 都会在本目录按 `builtin/modules/<名称>` 与 `builtin/features/<名称>` 单独维护对应文档页。

---

## 调用方式与查找优先级

启用内置配置单元有两种写法：

```ruby
# 1. 显式使用 builtin/ 前缀（始终选择随 dotm 发布的内置定义）
use_module "builtin/ssh", identity_file: "~/.ssh/id_ed25519"
use_module "builtin/sshd", ports: [22, 2222]

# 2. 短名回退（优先查找工作区本地定义，不存在时自动回退到内置定义）
use_module "ssh", identity_file: "~/.ssh/id_ed25519"
use_module "sshd", ports: [22, 2222]
```

具体查找与合并规则如下：

1. **本地优先**：调用 `use_module "<名称>"` 时，dotm 会先检查工作区中的 `modules/<名称>.rb` 和 `modules/<名称>/module.rb`（`use_feature` 对应检查 `features/`）。两个标准入口都不存在时，才查找内置定义。
2. **显式锁定内置定义**：调用 `use_module "builtin/<名称>"` 或 `use_feature "builtin/<名称>"` 会跳过工作区查找，直接选择内置定义。`builtin/` 后必须恰有一个有效名称。
3. **同一实例合并**：对于内置 Module，短名（如 `"ssh"`，在本地无同名模块时）与显式名（`"builtin/ssh"`）会合并到同一个模块实例，按“模块 + 主机 + 目标用户”汇总参数并只执行一次。
4. **稳定的诊断位置**：只有实际引用到的内置单元才会参与求值。构建报错、预览输出、`dotm import` 冲突检查和包清单中都会显示稳定的逻辑路径（例如 `builtin/modules/ssh/module.rb:1`）。

---

## 作用域与参数合并

- **固有作用域（`scope`）**：
  - 声明了 `scope :user` 的内置单元（如 [`builtin/ssh`](./modules/ssh.md)）必须在存在目标用户的上下文中调用（例如已设置 `default_user` 或位于 `for_user` 块内）；在系统上下文调用会在构建阶段报错。
  - 声明了 `scope :system` 的内置单元（如 [`builtin/sshd`](./modules/sshd.md)）会自动在系统作用域求值并合并到该主机的唯一系统实例，在已设置 `default_user` 的主机中可直接调用而无需外层包裹 `for_system`（若直接写在显式 `for_user` 块内，仍按系统作用域生效并输出 `warning:`）。
- **参数合并与裁决**：多个 `feature` 可以同时调用同一个内置 Module，互补参数会自动合并，支持 `merge: :by_key` 的映射参数会按第一层键合并；存在分歧时可在主机入口 `hosts/<host>.rb` 中再次调用该内置 Module 裁决。

---

## 在本地封装或覆盖内置单元

如果你希望为内置模块统一预置团队默认参数，或附带额外声明，可以在工作区创建同名本地模块，然后在其中转发调用 `builtin/<名称>`：

```ruby
# modules/ssh.rb
scope :user

param :hosts, merge: :by_key, default: {}
param :authorized_keys

use_module "builtin/ssh",
           identity_file: "~/.ssh/id_ed25519",
           hosts: params[:hosts],
           authorized_keys: params[:authorized_keys]
```

之后主机和各个 feature 只需写 `use_module "ssh", ...`，即可使用本地封装；需要绕过本地封装直接调用原始内置版本时，仍可显式写 `use_module "builtin/ssh", ...`。

---

## 相关页面

- [Ruby DSL 编写指南：引用内置定义](../ruby-api.md#引用内置定义builtin)
- [常见场景与示例：配置 OpenSSH 客户端和服务端](../examples.md#openssh-modules)
- [导入现有配置：重复导入与内置声明冲突](../import.md#重复导入重名与跳过规则)
- [设计规范：内置 module 与 feature](https://github.com/xingjianxu/dotm/blob/master/docs/spec/declarations.md#builtin)
