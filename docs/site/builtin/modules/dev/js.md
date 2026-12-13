# `dev/js` {#builtin-dev-js}

为每位用户准备 JavaScript 和 TypeScript 开发环境。默认用 npm 全局安装 TypeScript、语言服务器、Biome、pnpm 和 node-gyp，也可以加装 Bun。

<BuiltinMeta
  kind="Module"
  scope="user"
  call='use_module "dev/js"'
  path="builtin/modules/dev/js/module.rb"
  pkg="nodejs、npm、gcc、make、python"
  pkg-source="official"
  validate="Node.js 离线检查安装清单"
  targets="~/.config/dotm/js-toolchains.json · npm root -g"
/>

> [!NOTE]
> 用 `use_module "dev/js"` 启用内置模块。工作区同名模块用 `use_module "@/dev/js"` 引用。

## 快速示例

::: code-group

```ruby [默认安装]
# hosts/workstation.rb
default_user "alice"
use_module "dev/js"
```

```ruby [使用 Node.js 24 LTS 并加装 Bun]
# hosts/workstation.rb
default_user "alice"
use_module "dev/js", package: "nodejs-lts-krypton", bun: true
```

```ruby [已有 Node.js 和 npm]
# hosts/workstation.rb
default_user "alice"
use_module "dev/js", package: nil, native_build: false
```

:::

模块沿用目标账号执行 `npm install -g` 时的全局目录。请先确认该账号有写入权限。应用后，在项目目录之外以 alice 身份核对工具版本和安装位置。

```bash
node --version
npm prefix -g
npm root -g
npm ls -g --depth=0
"$(npm prefix -g)/bin/tsc" --version
"$(npm prefix -g)/bin/pnpm" --version
```

## 参数参考

<!--@include: ../../../../spec/dev/js.md#params-->

## 受管资源与生效机制

### 受管资源

<!--@include: ../../../../spec/dev/js.md#resources-->

### 校验与生效

<!--@include: ../../../../spec/dev/js.md#validation-->

[预览和应用](../../../usage.md) · [环境变量和登录会话](../../../ruby-api.md#env-与-login-env)

## 常见场景与协作

### 同一台主机上给不同账号安装工具

```ruby
for_user "alice" do
  use_module "dev/js", bun: true
end

for_user "bob" do
  use_module "dev/js", language_server: false, biome: false
end
```

两个账号共用主机上的 Node.js 版本。若要指定 LTS 包，两个账号应选择同一个包，或让其中一个使用 `package: nil`。

### 确认终端使用的工具

以目标账号运行 `command -v pnpm`，检查它是否指向 `npm prefix -g` 所示目录下的 `bin/pnpm`。若找不到命令，可以在当前 Bash 会话中运行 `export PATH="$(npm prefix -g)/bin:$PATH"`。需要长期生效时，在该账号的 Shell 配置中设置搜索路径。

### 在单台主机调整下载重试策略

```ruby
# features/frontend.rb
use_module "dev/js", extra_config: { "fetch-retries" => 4, "fetch-timeout" => 60000 }

# hosts/workstation.rb
default_user "alice"
use_feature "frontend"
use_module "dev/js", extra_config: { "fetch-retries" => nil }
```

这台主机沿用 60 秒的单次请求超时，重试次数交给 npm 决定。其他引用该 feature 的主机保留原设置。参见[两个 feature 共用 module](../../../examples.md#shared-git-module)。

## 安全边界、迁移与撤回

> [!WARNING]
> 首次应用或升级前检查主机现有的 Node.js 包、全局目录写权限和同名命令。已有全局工具可能被调整到模块指定版本。若项目依赖不同版本，请在项目中固定依赖并通过项目脚本调用。

### 备份、撤回与恢复

<!--@include: ../../../../spec/dev/js.md#withdrawal-->

## 相关页面

[内置配置单元](../../index.md) · [Git 用户配置](./git.md) · [Ruby API](../../../ruby-api.md) · [组合示例](../../../examples.md) · [权威规范](https://github.com/xingjianxu/dotm/blob/master/docs/spec/dev/js.md)
