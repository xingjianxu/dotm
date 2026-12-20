# `dev/js` {#builtin-dev-js}

通过 pacman 为整台 Arch 主机安装 JavaScript 和 TypeScript 开发工具。所有账号共用系统命令，无需指定目标用户。

<BuiltinMeta
  kind="Module"
  scope="system"
  call='use_module "dev/js"'
  path="builtin/modules/dev/js/module.rb"
  pkg="nodejs、npm、typescript、typescript-language-server、node-gyp、gcc、make、python、biome、pnpm，可选 bun"
  pkg-source="official"
  targets="系统开发工具（/usr/bin）"
/>

> [!NOTE]
> 用 `use_module "dev/js"` 启用内置模块。工作区同名模块用 `use_module "@/dev/js"` 引用。

## 快速示例

::: code-group

```ruby [默认安装]
# hosts/workstation.rb
use_module "dev/js"
```

```ruby [使用 Node.js 24 LTS 并加装 Bun]
# hosts/workstation.rb
use_module "dev/js", package: "nodejs-lts-krypton", bun: true
```

```ruby [只请求 Node.js、npm 和 TypeScript]
# hosts/workstation.rb
use_module "dev/js", native_build: false, language_server: false, biome: false, pnpm: false
```

:::

在已绑定的本机工作区预览并应用，随后核对默认安装的命令。

```bash
dotm plan --sudo
dotm apply --sudo
pacman -Qo /usr/bin/tsc /usr/bin/pnpm /usr/bin/node-gyp
tsc --version
pnpm --version
```

## 参数参考

<!--@include: ../../../../spec/dev/js.md#params-->

## 受管资源与生效机制

### 受管资源

<!--@include: ../../../../spec/dev/js.md#resources-->

### 校验与生效

<!--@include: ../../../../spec/dev/js.md#validation-->

[预览和应用](../../../usage.md) · [软件包声明](../../../ruby-api.md#packages-与-aur-packages)

## 常见场景与协作

### 在一台主机上调整共用工具

```ruby
# features/frontend.rb
use_module "dev/js", bun: true

# hosts/workstation.rb
use_feature "frontend"
use_module "dev/js", pnpm: false
```

这台主机安装 Bun，跳过对 pnpm 的请求。已有整套工具的主机可用 `use_module "dev/js", package: nil` 跳过全部安装。[多个 feature 共用 module](../../../examples.md#shared-git-module)

### 查看自己安装的 npm 包

在项目中执行 `npm root` 查看本地依赖目录，执行 `npm root -g` 查看当前账号的全局包目录。若要确认终端正在使用哪个版本，运行 `command -v tsc`，再用 `pacman -Qo /usr/bin/tsc` 核对系统版本的来源。

## 安全边界、迁移与撤回

> [!WARNING]
> 升级前检查原有的全局安装和各账号的命令搜索顺序。若 pacman 提示文件已存在，请先确认归属并备份需要保留的内容。项目依赖特定版本时，可在项目中固定依赖并通过项目脚本调用。

### 备份、撤回与恢复

<!--@include: ../../../../spec/dev/js.md#withdrawal-->

## 相关页面

[内置配置单元](../../index.md) · [Git 用户配置](./git.md) · [Ruby API](../../../ruby-api.md) · [组合示例](../../../examples.md) · [权威规范](https://github.com/xingjianxu/dotm/blob/master/docs/spec/dev/js.md)

## 实际系统操作与产出文件

该模块（`scope :system`）仅通过 pacman 安装 Node.js 运行时与配套工具包，不创建或修改任何配置文件、目录、符号链接、环境变量、服务或后台动作。

### 实际配置操作

- **软件包管理**：`package:` 非 `nil`（默认 `"nodejs"`，可选 `"nodejs-lts-jod"`、`"nodejs-lts-krypton"`）时，声明安装：
  - 基础包：`package:` 指定包、`"npm"`、`"typescript"`；
  - `language_server: true`（默认）：`"typescript-language-server"`；
  - `native_build: true`（默认）：`"node-gyp"`、`"gcc"`、`"make"`、`"python"`；
  - `biome: true`（默认）：`"biome"`；
  - `pnpm: true`（默认）：`"pnpm"`；
  - `bun: true`（默认 `false`）：`"bun"`。
  传入 `package: nil` 时跳过上述全部包声明（不产生任何操作）。`extra_config` 非空时在构建期直接报错拒绝。
- **文件与目录写入**：无。
- **服务与系统命令 / 动作**：无。
- **校验动作**：无额外落盘前校验或运行期检查。

### 产出文件与目录

该模块本身不会向系统写入任何配置文件或目录，系统变化仅限于 pacman 安装所选官方软件包产生的包内文件。
