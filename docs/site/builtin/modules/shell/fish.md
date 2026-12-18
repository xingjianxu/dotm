# `shell/fish` {#builtin-shell-fish}

为目标用户安装 Fish，在多台主机上复用常用变量、快捷命令、函数和命令补全。应用后从现有终端运行 `fish` 即可使用。

<BuiltinMeta
  kind="Module"
  scope="user"
  call='use_module "shell/fish", ...'
  path="builtin/modules/shell/fish/module.rb"
  pkg="fish"
  pkg-source="official"
  validate="fish --no-config --no-execute %s"
  targets="conf.d/50-dotm.fish · functions/ · completions/ · 登录 shell"
/>

> [!NOTE]
> 用 `use_module "shell/fish"` 启用内置模块。工作区同名模块用 `use_module "@/shell/fish"` 引用。

## 快速示例

::: code-group

```ruby [hosts/workstation.rb]
default_user "alice"

use_module "shell/fish",
           env: { EDITOR: "nvim" },
           aliases: { ll: "ls -lh" },
           abbreviations: { gst: "git status" },
           greeting: "",
           functions: { hello: 'echo "Hello, $argv[1]"' },
           completions: { hello: "complete -c hello -f -a 'Ada Alan'" }
```

```fish [生成的 conf.d/50-dotm.fish]
# Managed by dotm (builtin/shell/fish)
set -gx EDITOR 'nvim'
if status is-interactive
    set -g fish_greeting ''
    function ll --wraps 'ls -lh' --description 'alias ll ls -lh'
        ls -lh $argv
    end
    builtin abbr --add -- '..' 'cd ..'
    builtin abbr --add -- '...' 'cd ../..'
    builtin abbr --add -- 'gst' 'git status'
    builtin abbr --add -- 'md' 'mkdir -p'
    builtin abbr --add -- 'se' 'sudoedit'
end
```

```console [应用后以 alice 验证]
$ fish -c 'echo $EDITOR; hello Ada'
nvim
Hello, Ada
$ fish -c 'complete -C "hello A"'
Ada
Alan
```

:::

打开新的 Fish 交互终端，输入 `gst` 再按空格，命令行会展开为 `git status`。输入 `ll` 并回车会执行 `ls -lh`。

## 参数参考

<!--@include: ../../../../spec/shell/fish.md#params-->

## 受管资源与生效机制

### 受管资源

<!--@include: ../../../../spec/shell/fish.md#resources-->

### 校验与生效

<!--@include: ../../../../spec/shell/fish.md#validation-->

[Fish 启动顺序](https://fishshell.com/docs/current/language.html#configuration-files) · [Fish 命令补全](https://fishshell.com/docs/current/completions.html)

## 常见场景与协作

### 复用现有的函数和补全文件

把完整脚本放在调用方的配套目录。下面的 feature 可以被多台主机复用，函数和补全在目标用户目录里各自占一个文件。

::: code-group

```ruby [features/development.rb]
use_module "shell/fish",
           functions: { repo_root: { script: resource_text("repo_root.fish") } },
           completions: { deploy: resource_text("deploy.fish") }
```

```fish [features/development/repo_root.fish]
function repo_root
    git rev-parse --show-toplevel
end
```

```fish [features/development/deploy.fish]
complete -c deploy -f -a 'staging production'
```

:::

### 在一台主机撤回继承的缩写

若共享 feature 配置了 `abbreviations: { gst: "git status", gc: "git commit" }`，可在某台主机为同一用户只声明 `use_module "shell/fish", abbreviations: { gc: nil }`。部署后重新打开 Fish，`gst` 仍可用。

### 让 Shell feature 启用 Fish 插件

通过 `fish:` 转发模块参数，为该用户启用括号配对和 systemd 快捷命令。

```ruby
use_feature "builtin/shell", fish: { plugins: { autopair: true, systemd: true } }
```

若插件设置由共享 feature 提供，可在某台主机用 `use_module "shell/fish", plugins: { systemd: false }` 单独关闭 systemd 插件。

### 使用自定义 XDG 配置目录

如果目标用户在启动 Fish 前已将 `XDG_CONFIG_HOME` 设为 `~/.xdg/config`，在声明中传入 `config_dir: "~/.xdg/config/fish"`。可以在该用户的终端运行 `fish -c 'echo $__fish_config_dir'` 确认 Fish 实际读取的目录。

## 安全边界、迁移与撤回

> [!WARNING]
> 接管前检查 `conf.d/50-dotm.fish` 及同名函数和补全文件。补全脚本可以在按 Tab 时执行代码，迁移时也应核对其中调用的命令。切换登录 shell 前保留当前终端，应用后从新会话单独验证。

直接调用 `shell/fish` 的旧配置中，将 `login_shell: :fish` 改为 `as_login_shell: true`，将 `login_shell: nil` 改为 `as_login_shell: false`。`builtin/shell` 继续使用顶层 `login_shell:`。

### 备份、撤回与恢复

<!--@include: ../../../../spec/shell/fish.md#withdrawal-->

## 相关页面

- [内置配置单元总览](../../index.md)
- [Shell feature](../../features/shell.md)
- [Ruby DSL 的文件、目录与配套资源](../../../ruby-api.md#文件目录符号链接与-erb-模板)
- [配置组合示例](../../../examples.md)
- [Fish 模块权威规范](https://github.com/xingjianxu/dotm/blob/master/docs/spec/shell/fish.md)
