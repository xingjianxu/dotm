# `system/base` {#builtin-system-base}

`system/base` 管理 Arch 主机的主机名、时区、locale、虚拟控制台、本地名称表和内核设置，并按需安装系统监控与管理工具。新版主机的内核设置交给 [system/sysctl 模块](sysctl.md)。

<BuiltinMeta
  kind="Module"
  scope="system"
  call='use_module "system/base", ...'
  path="builtin/modules/system/base/module.rb"
  pkg="bind、btop、inetutils、iperf3、lm_sensors、nmap、smartmontools、usbutils、wget"
  pkg-source="official"
  validate="时区数据、locale、键盘布局、字体和目标内核模块"
  targets="/etc/hostname · /etc/sysctl.d/60-dotm-system.conf · /etc/localtime · /etc/locale.conf · /etc/locale.gen · /etc/vconsole.conf · /etc/hosts · /etc/modules-load.d/60-dotm-system.conf"
/>


## 快速示例

::: code-group

```ruby [hosts/lab.rb]
use_module "system/base",
  hostname: "arch-lab",
  sysctl: { "vm.swappiness" => 10, "net.ipv4.ip_forward" => true },
  timezone: "Asia/Shanghai"
```

```ini [/etc/sysctl.d/60-dotm-system.conf]
# Managed by dotm (builtin/system/base)
net.ipv4.ip_forward = 1
net.ipv4.conf.all.send_redirects = 0
vm.swappiness = 10
```

```ruby [hosts/workstation.rb]
use_module "system/base",
  locale: { lang: "en_US.UTF-8", lc_time: "zh_CN.UTF-8" },
  locale_gen: ["en_US.UTF-8", "zh_CN.UTF-8"],
  vconsole: { keymap: "us", font: "eurlatgr" },
  hosts: { "192.0.2.10" => { name: "repo.lab", aliases: "repo" } },
  kernel_modules: "i2c-dev"
```

:::

## 参数参考

<!--@include: ../../../../spec/system/base.md#params-->

## 受管资源与生效机制

### 受管资源

<!--@include: ../../../../spec/system/base.md#resources-->

### 校验与生效

<!--@include: ../../../../spec/system/base.md#validation-->

[安装动作与重试](../../../ruby-api.md#action)

可以先用 `dotm plan` 检查文件差异、备份和待执行动作，再用 `dotm apply` 部署。[预览与应用](../../../usage.md)

## 常见场景与协作

### 只安装温度和磁盘健康工具

```ruby
use_module "system/base", package: %w[lm_sensors smartmontools]
```

应用后用 `sensors` 查看可用的传感器读数，用 `smartctl --scan` 列出待检查的设备。目标机另行提供所需工具时，可传 `package: nil`。

### 为单台机器覆盖共享参数或关闭默认 sysctl

未标记的主机默认启用 `net.ipv4.ip_forward` 并关闭 `net.ipv4.conf.all.send_redirects`。若某台工作站需要关闭默认转发或完全撤回这两项默认值，在主机里显式覆盖或传 `nil`：

```ruby
use_module "system/base", sysctl: {
  "net.ipv4.ip_forward" => false,
  "net.ipv4.conf.all.send_redirects" => nil
}
```

在 feature 中提供内核调优默认值时，主机同样可用 `use_module "system/base", sysctl: { "vm.swappiness" => 10 }` 覆盖，或对同一个键传 `nil` 撤回继承项。

### 保留逻辑主机名

工作区中可以继续使用 `hosts/lab.rb`，并把系统主机名设为 `arch-lab`。首次应用前若依赖按系统主机名自动选择，可先用 `dotm config set host lab` 指定配置入口。

### 设置语言与本地名称

只需选择系统默认语言时，可声明 `locale: { lang: "en_US.UTF-8" }` 并使用目标机现有 locale。若要在多台机器复现同一生成清单，同时声明 `locale_gen:`。在预览中检查 `/etc/locale.gen` 和 `/etc/hosts` 的前后内容，将其他配置仍依赖的生成项或名称保留在声明中。

## 安全边界、迁移与撤回

> [!WARNING]
> 调整网络相关参数之前，核对目标机已有的 sysctl.d 配置与控制台访问方式。

### 备份、撤回与恢复

<!--@include: ../../../../spec/system/base.md#withdrawal-->

## 相关页面

- [内置配置单元](../../index.md)
- [内核参数模块](sysctl.md)
- [Ruby DSL 参考](../../../ruby-api.md)
- [使用示例](../../../examples.md)
- [权威规范](https://github.com/xingjianxu/dotm/blob/master/docs/spec/system/base.md)
